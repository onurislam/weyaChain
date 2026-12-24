use super::*;
use crate::store::{self, Pruning};
use crate::{NodeState, RpcAccess, handle_http};
use std::sync::atomic::AtomicBool;
use weyachain::Chain;
use weyachain::chain::{ChainParams, CoinMetadata, genesis_block};

const AMOUNT: u64 = 10;
const REWARD: u64 = 50;
const FEE: u64 = 1;

/// What stands between the faucet and its node in a test: it may change or swallow an answer.
type Meddle = dyn Fn(&str, &str, httpc::Response) -> Option<httpc::Response> + Send + Sync;

fn folder(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("weya-faucet-{name}-{}", std::process::id()));
    fs::remove_dir_all(&dir).ok();
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// A node with a store, so that it finds confirmed transfers.
fn node(name: &str) -> (String, Arc<Mutex<NodeState>>) {
    let params = ChainParams {
        block_reward: REWARD,
        min_fee: FEE,
        coinbase_maturity: 2,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 200,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 5,
    };
    let coin = CoinMetadata {
        name: "Faucet Coin".into(),
        symbol: "FCT".into(),
        decimals: 2,
    };
    let genesis = genesis_block(0, vec![], &coin, params).unwrap();
    let version = weyachain::PROTOCOL_VERSION;
    let mut chain = Chain::new_with_coin(name.into(), version, genesis, coin, params).unwrap();
    let path = folder(&format!("node-{name}")).join("chain.json");
    store::open_shared(&path, store::tests::options(Pruning::Archive)).unwrap();
    crate::save_chain(&mut chain, &path).unwrap();
    let state = Arc::new(Mutex::new(NodeState {
        chain,
        pool: Vec::new(),
        journal: None,
        events: Default::default(),
        view: None,
    }));
    let shared = Arc::clone(&state);
    let address = listen(move |stream| {
        let _ = handle_http(stream, Arc::clone(&shared), &path, &RpcAccess::open());
    });
    (address, state)
}

/// Answers every connection with `handle`, each on its own thread.
fn listen(handle: impl Fn(TcpStream) + Send + Sync + 'static) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let handle = Arc::new(handle);
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let (stream, handle) = (stream.unwrap(), Arc::clone(&handle));
            std::thread::spawn(move || handle(stream));
        }
    });
    address
}

/// The node at `node`, but with every answer going through `meddle`.
fn front(node: String, meddle: Box<Meddle>) -> String {
    listen(move |mut stream| {
        let request = http::read_request(&mut stream, http::REQUEST_DEADLINE).unwrap();
        let body = (request.method == "POST").then_some(request.body.as_slice());
        let answer = httpc::request(&node, &request.method, &request.target, body, TIMEOUT);
        let Some(answer) = meddle(&request.method, &request.target, answer.unwrap()) else {
            return;
        };
        let _ = write_response(
            &mut stream,
            answer.status,
            "application/json",
            &answer.body,
            "",
        );
    })
}

fn config(name: &str, rpc: String) -> FaucetConfig {
    FaucetConfig {
        listen: "127.0.0.1:0".parse().unwrap(),
        rpc,
        data: folder(name),
        amount: AMOUNT,
        limits: Limits {
            per_network: 3,
            per_day: 20,
        },
    }
}

fn faucet(name: &str, rpc: String) -> Faucet {
    Faucet::open(config(name, rpc)).unwrap()
}

/// Mines `blocks` blocks to the faucet, or to somebody else.
fn mine(faucet: &Faucet, blocks: usize, to: &str) {
    let config = miner::MinerConfig {
        rpc: faucet.config.rpc.clone(),
        address: to.to_owned(),
        count: None,
        idle: Duration::from_millis(10),
    };
    for _ in 0..blocks {
        let round = miner::mine_round(&config, &|| false).unwrap();
        assert!(matches!(round, miner::Round::Accepted(_)));
    }
}

fn stocked(name: &str) -> (Faucet, Arc<Mutex<NodeState>>) {
    let (rpc, state) = node(name);
    let faucet = faucet(name, rpc);
    mine(&faucet, 4, &faucet.address);
    (faucet, state)
}

fn someone(number: u8) -> String {
    hex::encode([number; 32])
}

/// `from` is the last part of the client's address.
fn ask(faucet: &Faucet, address: &str, from: u8) -> Answer {
    let body = json!({ "address": address }).to_string();
    faucet.pay(body.as_bytes(), IpAddr::from([10, 0, 0, from]))
}

fn balance(state: &Mutex<NodeState>, number: u8) -> u64 {
    state.lock().unwrap().chain.balance(&[number; 32])
}

#[test]
fn a_payout_arrives_with_the_next_block() {
    let (faucet, state) = stocked("payout");
    assert_eq!(
        faucet.describe(),
        (200, json!({"amount": AMOUNT, "ready": true}))
    );
    let (status, body) = ask(&faucet, &someone(1), 1);
    assert_eq!((status, &body["amount"]), (200, &json!(AMOUNT)), "{body}");
    {
        let guard = state.lock().unwrap();
        let transfer = guard.pool[0].as_transfer().unwrap();
        assert_eq!(body["hash"], hex::encode(guard.pool[0].hash()));
        assert_eq!((transfer.amount, transfer.fee), (AMOUNT, FEE));
    }
    assert_eq!(balance(&state, 1), 0);
    mine(&faucet, 1, &someone(9));
    assert_eq!(balance(&state, 1), AMOUNT);
}

#[test]
fn every_limit_says_what_it_is_and_how_long_it_lasts() {
    let (faucet, state) = stocked("limits");
    assert_eq!(ask(&faucet, &someone(1), 1).0, 200);
    let again = |faucet: &Faucet| {
        // written in capitals it is still the same address
        let (status, body) = ask(faucet, &someone(1).to_uppercase(), 2);
        assert_eq!(status, 409, "{body}");
        assert_eq!(body["error"], "This address already got test coins.");
        let wait = body["retry_after"].as_u64().unwrap();
        assert!((DAY - 60..=DAY).contains(&wait), "{wait}");
    };
    again(&faucet);
    mine(&faucet, 1, &someone(9));
    again(&faucet);
    for number in 2..=3 {
        assert_eq!(ask(&faucet, &someone(number), 1).0, 200);
    }
    let (status, body) = ask(&faucet, &someone(4), 1);
    assert_eq!(status, 409, "a fourth from one network: {body}");
    assert!(body["retry_after"].as_u64().is_some());
    assert_eq!(ask(&faucet, &someone(4), 4).0, 200);
    assert_eq!(state.lock().unwrap().pool.len(), 3);

    let restarted = Faucet::open(faucet.config.clone()).unwrap();
    assert_eq!(restarted.address, faucet.address);
    again(&restarted);
}

#[test]
fn the_total_of_a_day_ends_the_payouts() {
    let (rpc, _) = node("total");
    let mut config = config("total", rpc);
    config.limits.per_day = 2;
    let faucet = Faucet::open(config).unwrap();
    mine(&faucet, 4, &faucet.address);
    for number in 1..=2 {
        assert_eq!(ask(&faucet, &someone(number), number).0, 200);
    }
    let (status, body) = ask(&faucet, &someone(3), 3);
    assert_eq!(status, 409);
    assert!(body["retry_after"].as_u64().is_some(), "{body}");
    let (_, description) = faucet.describe();
    assert_eq!(description["ready"], false);
    assert_eq!(description["reason"], body["error"]);
}

#[test]
fn an_address_with_coins_gets_none() {
    let (faucet, state) = stocked("rich");
    mine(&faucet, 1, &someone(1));
    assert_eq!(ask(&faucet, &someone(1), 1).0, 200, "still immature");
    mine(&faucet, 3, &someone(2));
    assert!(balance(&state, 2) >= AMOUNT);
    let (status, body) = ask(&faucet, &someone(2), 2);
    assert_eq!((status, body.get("retry_after")), (409, None), "{body}");
}

#[test]
fn an_empty_faucet_and_a_wrong_address_are_refused() {
    let (rpc, _) = node("empty");
    let faucet = faucet("empty", rpc);
    let (status, body) = ask(&faucet, &someone(1), 1);
    assert_eq!(status, 503);
    assert!(
        body["error"].as_str().unwrap().contains("filling up"),
        "{body}"
    );
    assert_eq!(faucet.describe().1["ready"], false);
    for wrong in ["", "ab", &"zz".repeat(32), &"ab".repeat(33)] {
        assert_eq!(ask(&faucet, wrong, 1).0, 400, "{wrong}");
    }
    let client = IpAddr::from([10, 0, 0, 1]);
    for wrong in ["", "[]", "{\"address\":7}"] {
        assert_eq!(faucet.pay(wrong.as_bytes(), client).0, 400, "{wrong}");
    }
}

#[test]
fn requests_at_the_same_moment_make_one_payout() {
    let (faucet, state) = stocked("same-moment");
    let answers: Vec<u16> = std::thread::scope(|scope| {
        let ask = |from| {
            let faucet = &faucet;
            scope.spawn(move || ask(faucet, &someone(1), from).0)
        };
        let running: Vec<_> = (0..6).map(ask).collect();
        running.into_iter().map(|t| t.join().unwrap()).collect()
    });
    assert_eq!(answers.iter().filter(|status| **status == 200).count(), 1);
    assert_eq!(state.lock().unwrap().pool.len(), 1);
}

#[test]
fn a_lost_answer_neither_pays_twice_nor_blocks_the_address() {
    let (rpc, state) = node("lost");
    let (deaf, swallow) = (Arc::new(AtomicBool::new(false)), AtomicU64::new(1));
    let node_is_deaf = Arc::clone(&deaf);
    let rpc = front(
        rpc,
        Box::new(move |_, target, answer| {
            let lost = target == "/transactions"
                && node_is_deaf.load(Ordering::Relaxed)
                && swallow.fetch_sub(1, Ordering::Relaxed) == 1;
            (!lost).then_some(answer)
        }),
    );
    let faucet = faucet("lost", rpc);
    mine(&faucet, 4, &faucet.address);
    deaf.store(true, Ordering::Relaxed);
    // The node took it, but the faucet never heard.
    let (status, body) = ask(&faucet, &someone(1), 1);
    assert_eq!(status, 200, "{body}");
    let first = state.lock().unwrap().pool.clone();
    assert_eq!(body["hash"], hex::encode(first[0].hash()));
    assert_eq!(ask(&faucet, &someone(1), 1).0, 409);
    assert_eq!(state.lock().unwrap().pool, first);

    // Now it is gone, as if it had never arrived or the chain had been reset.
    state.lock().unwrap().pool.clear();
    state.lock().unwrap().view = None;
    let (status, body) = ask(&faucet, &someone(1), 1);
    assert_eq!(status, 200, "{body}");
    assert_eq!(state.lock().unwrap().pool.len(), 1);
    mine(&faucet, 1, &someone(9));
    assert_eq!(balance(&state, 1), AMOUNT);
}

#[test]
fn a_refused_payout_does_not_count() {
    let (rpc, _) = node("refused");
    let refuse = Arc::new(AtomicBool::new(true));
    let node_refuses = Arc::clone(&refuse);
    let rpc = front(
        rpc,
        Box::new(move |_, target, mut answer| {
            if target == "/transactions" && node_refuses.load(Ordering::Relaxed) {
                answer.status = 429;
            }
            Some(answer)
        }),
    );
    let faucet = faucet("refused", rpc);
    mine(&faucet, 4, &faucet.address);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 503);
    let file = faucet.config.data.join("payouts.jsonl");
    assert_eq!(fs::read_to_string(file).unwrap(), "");
}

/// A stocked faucet that paid someone(1). While the switch is on, its node knows no
/// transaction, and `tweak` changes what it says besides.
fn forgetful(name: &str, tweak: fn(&str, &mut Value)) -> (Faucet, Arc<AtomicBool>) {
    let (rpc, _) = node(name);
    let on = Arc::new(AtomicBool::new(false));
    let switch = Arc::clone(&on);
    let rpc = front(
        rpc,
        Box::new(move |_, target, mut answer| {
            if switch.load(Ordering::Relaxed) {
                if target.starts_with("/transaction?") {
                    answer.status = 404;
                }
                let mut body: Value = serde_json::from_slice(&answer.body).unwrap();
                tweak(target, &mut body);
                answer.body = body.to_string().into_bytes();
            }
            Some(answer)
        }),
    );
    let faucet = faucet(name, rpc);
    mine(&faucet, 4, &faucet.address);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 200);
    mine(&faucet, 1, &someone(9));
    on.store(true, Ordering::Relaxed);
    (faucet, on)
}

#[test]
fn a_node_without_the_newest_blocks_does_not_make_payouts_undone() {
    let payouts = |faucet: &Faucet| {
        let file = faucet.config.data.join("payouts.jsonl");
        fs::read_to_string(file).unwrap().lines().count()
    };
    // It says that it is downloading the chain.
    let (faucet, on) = forgetful("again-syncing", |target, body| {
        if target == "/status" {
            body["sync"] = json!({"height": 1, "target": 9});
        }
    });
    assert_eq!(ask(&faucet, &someone(1), 1).0, 503);
    assert_eq!(payouts(&faucet), 1);
    on.store(false, Ordering::Relaxed);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 409);

    // It does not know yet that it is behind, but its newest block is older than the payout.
    let (faucet, _) = forgetful("again-old", |target, body| {
        if target.starts_with("/block?") {
            body["header"]["timestamp"] = json!(current_timestamp().unwrap() - 600);
        }
    });
    assert_eq!(ask(&faucet, &someone(1), 1).0, 409);
    assert_eq!(payouts(&faucet), 1);
}

#[test]
fn a_transfer_that_the_node_has_already_counts_as_paid() {
    let (rpc, state) = node("duplicate");
    let rpc = front(
        rpc,
        Box::new(move |_, target, mut answer| {
            if target == "/transactions" {
                answer.status = 409;
            }
            Some(answer)
        }),
    );
    let faucet = faucet("duplicate", rpc);
    mine(&faucet, 4, &faucet.address);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 200);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 409);
    assert_eq!(state.lock().unwrap().pool.len(), 1);
}

/// A node that says `status` about itself.
fn claiming(name: &str, field: &'static str, value: Value) -> Faucet {
    let (rpc, _) = node(name);
    let rpc = front(
        rpc,
        Box::new(move |_, target, mut answer| {
            if target == "/status" {
                let mut status: Value = serde_json::from_slice(&answer.body).unwrap();
                status[field] = value.clone();
                answer.body = status.to_string().into_bytes();
            }
            Some(answer)
        }),
    );
    faucet(name, rpc)
}

#[test]
fn a_node_that_downloads_the_chain_is_left_alone() {
    let faucet = claiming("syncing", "sync", json!({"height": 0, "target": 9}));
    let (status, body) = ask(&faucet, &someone(1), 1);
    assert_eq!(status, 503);
    assert!(
        body["error"].as_str().unwrap().contains("downloading"),
        "{body}"
    );
    let mut mining = Mining {
        full_stock: 1000,
        alone: false,
    };
    assert_eq!(faucet.mine_if_wanted(&mut mining).unwrap(), None);
    assert_eq!(faucet.network().unwrap().height, 0);
}

#[test]
fn there_is_no_faucet_on_the_mainnet() {
    let faucet = claiming("mainnet", "chain_id", json!("weya-mainnet-1"));
    assert_eq!(
        faucet.network().err().unwrap().to_string(),
        "there is no faucet on the mainnet"
    );
    assert_eq!(ask(&faucet, &someone(1), 1).0, 503);
    let genesis: Value = serde_json::from_str(include_str!("../../networks/mainnet.json")).unwrap();
    assert_eq!(genesis["chain_id"], "weya-mainnet-1");
    let config = config("mainnet-run", faucet.config.rpc.clone());
    let data = config.data.display().to_string();
    let args = ["--rpc", &config.rpc, "--data", &data].map(str::to_owned);
    assert_eq!(run(&args).unwrap_err().to_string(), MAINNET);
}

#[test]
fn without_a_node_the_faucet_says_so() {
    let gone = TcpListener::bind("127.0.0.1:0").unwrap();
    let rpc = gone.local_addr().unwrap().to_string();
    drop(gone);
    let faucet = faucet("no-node", rpc);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 503);
    let (status, body) = faucet.describe();
    assert_eq!((status, &body["ready"]), (200, &json!(false)));
}

#[test]
fn it_mines_until_its_stock_is_full() {
    let (rpc, state) = node("mining");
    let faucet = faucet("mining", rpc);
    // 20 payouts of 10 are the rewards of 4 blocks.
    assert_eq!(faucet.config.full_stock(), 4 * REWARD);
    let mut mining = Mining {
        full_stock: faucet.config.full_stock(),
        alone: false,
    };
    // The first block of all is old, so the faucet is alone until it has mined.
    for _ in 0..4 {
        assert_eq!(
            faucet.mine_if_wanted(&mut mining).unwrap(),
            Some("filling up")
        );
    }
    assert_eq!(state.lock().unwrap().chain.height().unwrap(), 4);
    assert_eq!(
        faucet.mine_if_wanted(&mut mining).unwrap(),
        Some("nobody else does")
    );
    mine(&faucet, 1, &someone(9));
    assert_eq!(faucet.mine_if_wanted(&mut mining).unwrap(), None);
    assert_eq!(state.lock().unwrap().chain.height().unwrap(), 6);
    assert_eq!(ask(&faucet, &someone(1), 1).0, 200);
}

#[test]
fn it_takes_over_when_the_others_stop_and_leaves_when_they_return() {
    let mut mining = Mining {
        full_stock: 100,
        alone: false,
    };
    let mut wanted = |own, age, stock| mining.wanted(own, age, stock, 120).is_some();
    assert!(wanted(false, 5, 99), "the stock is low");
    assert!(!wanted(true, 5, 100));
    assert!(!wanted(false, 119, 100));
    assert!(wanted(false, 120, 100), "nobody mines");
    assert!(wanted(true, 1, 100), "it goes on after its own block");
    assert!(wanted(true, 30, 100));
    assert!(!wanted(false, 1, 100), "somebody is back");
    assert!(!wanted(true, 1, 100));
}

#[test]
fn the_key_stays_the_same_and_a_damaged_one_is_not_replaced() {
    let path = folder("key").join("faucet.key");
    let address = load_or_create_key(&path).unwrap().address();
    assert_eq!(load_or_create_key(&path).unwrap().address(), address);
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = fs::metadata(&path).unwrap().permissions().mode();
        assert_eq!(mode & 0o777, 0o600);
    }
    for damaged in ["", "abcd"] {
        fs::write(&path, damaged).unwrap();
        let error = load_or_create_key(&path).err().unwrap().to_string();
        assert!(error.contains("damaged"), "{error}");
        assert_eq!(fs::read_to_string(&path).unwrap(), damaged);
    }
}

#[test]
fn requests_come_in_over_http() {
    let (faucet, _) = stocked("http");
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let address = listener.local_addr().unwrap().to_string();
    let faucet = Arc::new(faucet);
    let served = Arc::clone(&faucet);
    std::thread::spawn(move || serve(listener, served));
    let call = |method, target, body: Option<&str>, from: &str| {
        let headers = format!("X-Forwarded-For: {from}\r\n");
        let body = body.map(str::as_bytes);
        httpc::request_with(&address, method, target, body, &headers, TIMEOUT)
            .unwrap()
            .status
    };
    assert_eq!(call("GET", "/faucet", None, "10.0.0.1"), 200);
    for number in 1..=4 {
        let body = json!({"address": someone(number)}).to_string();
        let expected = if number < 4 { 200 } else { 409 };
        assert_eq!(
            call("POST", "/faucet", Some(&body), "10.0.0.1"),
            expected,
            "payout {number}"
        );
    }
    let body = json!({"address": someone(4)}).to_string();
    assert_eq!(call("POST", "/faucet", Some(&body), "10.0.0.2"), 200);
    for (method, target) in [("GET", "/"), ("GET", "/payouts"), ("DELETE", "/faucet")] {
        assert_eq!(call(method, target, None, "10.0.0.1"), 404);
    }
}

#[test]
fn settings_come_from_options_then_from_the_environment() {
    let home = |name: &str| {
        matches!(name, "HOME" | "LOCALAPPDATA").then(|| std::env::temp_dir().display().to_string())
    };
    let config = config_from(&[], &home).unwrap();
    assert_eq!(config.listen.to_string(), "127.0.0.1:8086");
    assert_eq!(config.rpc, "127.0.0.1:18081");
    assert!(
        config.data.ends_with("testnet/faucet"),
        "{}",
        config.data.display()
    );
    assert_eq!(config.amount, 10_000_000);
    let limits = |config: &FaucetConfig| (config.limits.per_network, config.limits.per_day);
    assert_eq!(limits(&config), (3, 500));
    assert_eq!(config.full_stock(), 5_000_000_000);

    let env = |name: &str| match name {
        "FAUCET_PER_DAY" => Some("7".to_owned()),
        "FAUCET_PER_NETWORK" => Some("8".to_owned()),
        "FAUCET_DATA" => Some("/faucet".to_owned()),
        _ => None,
    };
    let args = |list: &[&str]| list.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    let config = config_from(&args(&["--per-day", "9"]), &env).unwrap();
    assert_eq!(limits(&config), (8, 9));
    for wrong in [
        &["--per-day", "0"][..],
        &["--amount", "ten"],
        &["--listen", "x"],
        &["--perday", "9"],
        &["--amount"],
    ] {
        assert!(config_from(&args(wrong), &env).is_err(), "{wrong:?}");
    }
}
