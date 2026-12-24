//! The standalone miner: talks to a node (or a gateway with mining routes enabled) over RPC,
//! fetches a block template, searches for a nonce and submits the block. It holds no chain
//! data; the node validates everything it sends.

use crate::httpc;
use std::time::Duration;
use weyachain::Transaction;
use weyachain::block::{BlockHeader, MiningError, mine_block_with};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const TIMEOUT: Duration = Duration::from_secs(10);
/// How many nonce attempts between checks whether the node moved on to a newer tip.
const STALE_CHECK_EVERY: u64 = 1 << 20;
const GIVE_UP_CHECK_EVERY: u64 = 1 << 12;

#[derive(Clone, Debug)]
pub struct MinerConfig {
    pub rpc: String,
    pub address: String,
    /// Stop after this many accepted blocks; `None` mines until stopped.
    pub count: Option<u64>,
    pub idle: Duration,
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == format!("--{name}"))
        .map(|pair| pair[1].as_str())
}

pub fn config_from(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> R<MinerConfig> {
    let pick = |flag: &str, name: &str| {
        arg(args, flag)
            .map(str::to_owned)
            .or_else(|| env(name).filter(|v| !v.is_empty()))
    };
    let address = pick("address", "MINER_ADDRESS")
        .ok_or("miner needs --address or MINER_ADDRESS (64 hex characters)")?;
    if address.len() != 64 || hex::decode(&address).is_err() {
        return Err("miner address must be 64 hex characters".into());
    }
    let count = match arg(args, "count") {
        Some(v) => Some(v.parse::<u64>().map_err(|_| "--count must be a number")?),
        None => None,
    };
    Ok(MinerConfig {
        rpc: match pick("rpc", "NODE_RPC") {
            Some(address) => address,
            None => crate::config::local_api(env)?,
        },
        address,
        count,
        idle: Duration::from_millis(
            pick("idle-ms", "MINER_IDLE_MS")
                .and_then(|v| v.parse().ok())
                .unwrap_or(1000),
        ),
    })
}

#[derive(serde::Deserialize)]
struct Job {
    header: BlockHeader,
    transactions: Vec<Transaction>,
}

fn get_json(rpc: &str, target: &str) -> R<serde_json::Value> {
    let response = httpc::request(rpc, "GET", target, None, TIMEOUT)?;
    if response.status != 200 {
        return Err(format!(
            "{target}: node answered {}: {}",
            response.status,
            String::from_utf8_lossy(&response.body)
        )
        .into());
    }
    Ok(serde_json::from_slice(&response.body)?)
}

/// Outcome of one mining round.
#[derive(Debug, PartialEq, Eq)]
pub enum Round {
    /// The node accepted the block (at this height).
    Accepted(u64),
    /// The tip moved while searching, the caller gave up, or the node rejected the block as stale.
    Stale,
}

/// Fetches one template, mines it and submits it. `give_up` ends the search early.
pub fn mine_round(config: &MinerConfig, give_up: &dyn Fn() -> bool) -> R<Round> {
    let job: Job = serde_json::from_value(get_json(
        &config.rpc,
        &format!("/mining-job?address={}", config.address),
    )?)?;
    let parent = hex::encode(job.header.prev_hash);
    let mut header = job.header;
    let mut attempts = 0u64;
    let mut stopped = false;
    let mined = mine_block_with(&mut header, job.transactions, || {
        if attempts.is_multiple_of(GIVE_UP_CHECK_EVERY) && give_up() {
            stopped = true;
        }
        attempts += 1;
        if attempts.is_multiple_of(STALE_CHECK_EVERY)
            && let Ok(status) = get_json(&config.rpc, "/status")
            && status["tip_hash"].as_str() != Some(parent.as_str())
        {
            stopped = true;
        }
        stopped
    });
    let block = match mined {
        Ok(block) => block,
        Err(MiningError::Cancelled) => return Ok(Round::Stale),
        Err(error) => return Err(error.into()),
    };
    let height = block.header.index;
    let response = httpc::request(
        &config.rpc,
        "POST",
        "/blocks",
        Some(&serde_json::to_vec(&block)?),
        TIMEOUT,
    )?;
    match response.status {
        200..=299 => Ok(Round::Accepted(height)),
        400 | 409 => Ok(Round::Stale),
        status => Err(format!(
            "node answered {status}: {}",
            String::from_utf8_lossy(&response.body)
        )
        .into()),
    }
}

/// Mines until `count` blocks were accepted (or forever). Node outages are retried.
pub fn run_loop(config: &MinerConfig, mut on_block: impl FnMut(u64)) -> R<u64> {
    let mut accepted = 0u64;
    while config.count.is_none_or(|count| accepted < count) {
        match mine_round(config, &|| false) {
            Ok(Round::Accepted(height)) => {
                accepted += 1;
                on_block(height);
            }
            Ok(Round::Stale) => {}
            Err(error) => {
                eprintln!("miner: {error}; retrying");
                std::thread::sleep(config.idle);
            }
        }
    }
    Ok(accepted)
}

pub fn run(args: &[String]) -> R<()> {
    let config = config_from(args, &|name| std::env::var(name).ok())?;
    println!("Miner: node {} -> coinbase {}", config.rpc, config.address);
    let accepted = run_loop(&config, |height| {
        println!("Accepted block at height {height}")
    })?;
    println!("Done: {accepted} block(s) accepted");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{NodeState, RpcAccess, handle_http};
    use std::net::TcpListener;
    use std::sync::{Arc, Mutex};
    use weyachain::Chain;
    use weyachain::chain::{ChainParams, CoinMetadata, genesis_block};

    fn node(difficulty: u32) -> (String, Arc<Mutex<NodeState>>) {
        let params = ChainParams {
            block_reward: 50,
            min_fee: 0,
            coinbase_maturity: 2,
            target_block_time: 30,
            retarget_interval: 0,
            max_block_transactions: 100,
            max_block_bytes: 2 * 1024 * 1024,
            max_reorg_depth: 5,
        };
        let coin = CoinMetadata {
            name: "Miner Coin".into(),
            symbol: "MNC".into(),
            decimals: 2,
        };
        let genesis = genesis_block(difficulty, vec![], &coin, params).unwrap();
        let chain = Chain::new_with_coin(
            "miner-test".into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            coin,
            params,
        )
        .unwrap();
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (stream, state) = (stream.unwrap(), Arc::clone(&shared));
                std::thread::spawn(move || {
                    let _ =
                        handle_http(stream, state, std::path::Path::new(""), &RpcAccess::open());
                });
            }
        });
        (addr, state)
    }

    fn config(rpc: String, count: Option<u64>) -> MinerConfig {
        MinerConfig {
            rpc,
            address: "ab".repeat(32),
            count,
            idle: Duration::from_millis(10),
        }
    }

    #[test]
    fn the_miner_extends_the_node_chain_over_rpc() {
        let (addr, state) = node(8);
        let mut heights = Vec::new();
        let accepted = run_loop(&config(addr, Some(3)), |h| heights.push(h)).unwrap();
        assert_eq!(accepted, 3);
        assert_eq!(heights, [1, 2, 3]);
        let guard = state.lock().unwrap();
        assert_eq!(guard.chain.height().unwrap(), 3);
        // the node validated and credited the coinbase to the miner (maturity 2 → block 1 matured)
        let miner: [u8; 32] = [0xab; 32];
        assert_eq!(guard.chain.balance(&miner), 50);
    }

    #[test]
    fn a_block_for_an_outdated_template_is_reported_stale_not_fatal() {
        let (addr, state) = node(0);
        // Take a template on genesis, then let the chain move two blocks ahead. The old template
        // now yields a competing block at height 1 with less total work than the tip, so fork
        // choice must reject it. (A single block ahead would be an equal-work tie, which the
        // smaller tip hash may legitimately win.)
        let job: serde_json::Value =
            get_json(&addr, &format!("/mining-job?address={}", "ab".repeat(32))).unwrap();
        for height in 1..=2 {
            let round = mine_round(&config(addr.clone(), None), &|| false).unwrap();
            assert_eq!(round, Round::Accepted(height));
        }
        let mut header: BlockHeader = serde_json::from_value(job["header"].clone()).unwrap();
        let txs: Vec<Transaction> = serde_json::from_value(job["transactions"].clone()).unwrap();
        let block = mine_block_with(&mut header, txs, || false).unwrap();
        let response = httpc::request(
            &addr,
            "POST",
            "/blocks",
            Some(&serde_json::to_vec(&block).unwrap()),
            TIMEOUT,
        )
        .unwrap();
        // 409 is what `mine_round` maps to `Round::Stale` instead of an error.
        assert_eq!(
            response.status, 409,
            "a block from an outdated template must lose fork choice"
        );
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 2);
    }

    #[test]
    fn a_search_ends_when_the_caller_gives_up() {
        // The first attempt would already find a block.
        let (addr, state) = node(0);
        let config = config(addr, None);
        assert_eq!(mine_round(&config, &|| true).unwrap(), Round::Stale);
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 0);
        assert_eq!(mine_round(&config, &|| false).unwrap(), Round::Accepted(1));
    }

    #[test]
    fn configuration_requires_a_valid_address() {
        let none = |_: &str| None;
        assert!(config_from(&[], &none).is_err());
        assert!(config_from(&["--address".into(), "zz".into()], &none).is_err());
        let good = [
            "--address".to_owned(),
            "cd".repeat(32),
            "--count".into(),
            "2".into(),
            "--rpc".into(),
            "gw:8080".into(),
        ];
        let c = config_from(&good, &none).unwrap();
        assert_eq!((c.count, c.rpc.as_str()), (Some(2), "gw:8080"));
        let env = |n: &str| (n == "MINER_ADDRESS").then(|| "ef".repeat(32));
        assert_eq!(config_from(&[], &env).unwrap().address, "ef".repeat(32));
        assert!(config_from(&["--count".into(), "x".into()], &env).is_err());
    }

    #[test]
    fn an_unreachable_node_is_an_error_for_a_single_round() {
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        assert!(mine_round(&config(addr, Some(1)), &|| false).is_err());
    }
}
