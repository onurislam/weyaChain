use std::collections::HashMap;
use std::env;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use weyachain::block::{BlockHeader, current_timestamp, mine_block};
use weyachain::{Address, Chain, Keypair, NodeKey, Transaction};
mod api;
mod config;
mod dbcmd;
mod events;
mod faucet;
mod gateway;
mod http;
mod httpc;
mod metrics;
mod miner;
mod p2p;
mod places;
mod pool;
mod progress;
mod store;
mod view;

use std::io::IsTerminal;
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

fn main() -> std::process::ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    // A window opened by a double click closes with the program, and the message with it.
    let own_window = args.is_empty()
        && std::io::stdin().is_terminal()
        && std::io::stdout().is_terminal()
        && std::io::stderr().is_terminal();
    let Err(error) = run(args) else {
        return std::process::ExitCode::SUCCESS;
    };
    eprintln!("Error: {error}");
    if own_window {
        println!("Press Enter to close.");
        std::io::stdin().read_line(&mut String::new()).ok();
    }
    std::process::ExitCode::FAILURE
}

/// The command and its arguments. Without a command the node starts, also after a double click.
fn split_command(mut args: Vec<String>) -> (String, Vec<String>) {
    const FLAGS: [&str; 4] = ["--help", "-h", "--version", "-V"];
    match args.first() {
        Some(first) if !first.starts_with('-') || FLAGS.contains(&first.as_str()) => {
            (args.remove(0), args)
        }
        _ => ("node".to_owned(), args),
    }
}

fn run(args: Vec<String>) -> Result<(), Box<dyn std::error::Error>> {
    let (command, rest) = split_command(args);
    if matches!(command.as_str(), "serve" | "node") {
        config::check_options(&rest)?;
    }
    if matches!(
        command.as_str(),
        "init" | "mine" | "transfer" | "serve" | "node"
    ) {
        // Networks bind their database: the options must be set before any store is opened.
        let cfg = config::load(&rest)?;
        apply_config(&cfg);
    }
    match command.as_str() {
        "help" | "--help" | "-h" => print_help(),
        "version" | "--version" | "-V" => println!("weyachain-node {}", env!("CARGO_PKG_VERSION")),
        "init" => command_init(&rest)?,
        "status" => command_status(&rest)?,
        "mine" => command_mine(&rest)?,
        "transfer" => command_transfer(&rest)?,
        "validate" => command_validate(&rest)?,
        "serve" | "node" => command_serve(&rest)?,
        "db" => dbcmd::run(&rest)?,
        "gateway" => gateway::run(&rest)?,
        "miner" => miner::run(&rest)?,
        "faucet" => faucet::run(&rest)?,
        "healthcheck" => command_healthcheck(&rest)?,
        other => {
            return Err(format!("unknown command '{other}'; run 'weyachain-node help'").into());
        }
    }
    Ok(())
}

/// Coinbase address used by `/mine` and `/mining-job` when the request names none.
static DEFAULT_MINER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn apply_config(cfg: &config::NodeConfig) {
    if let Some(address) = &cfg.miner_address {
        let _ = DEFAULT_MINER.set(address.clone());
    }
    store::configure(store::StoreOptions {
        network: cfg.network.name().to_owned(),
        pruning: cfg.pruning,
    });
}

/// Counts live heap bytes in test builds, for the memory measurement in `store.rs`.
#[cfg(test)]
mod counting {
    use std::alloc::{GlobalAlloc, Layout, System};
    use std::sync::atomic::{AtomicI64, Ordering};

    pub static LIVE: AtomicI64 = AtomicI64::new(0);
    pub struct Counting;

    unsafe impl GlobalAlloc for Counting {
        unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
            LIVE.fetch_add(layout.size() as i64, Ordering::Relaxed);
            unsafe { System.alloc(layout) }
        }
        unsafe fn dealloc(&self, pointer: *mut u8, layout: Layout) {
            LIVE.fetch_sub(layout.size() as i64, Ordering::Relaxed);
            unsafe { System.dealloc(pointer, layout) }
        }
    }
}

#[cfg(test)]
#[global_allocator]
static ALLOCATOR: counting::Counting = counting::Counting;

#[cfg(test)]
fn live_heap_bytes() -> i64 {
    counting::LIVE.load(std::sync::atomic::Ordering::Relaxed)
}

#[derive(Clone)]
struct NodeState {
    chain: Chain,
    pool: Vec<Transaction>,
    /// The pool file; `None` in tests that need no disk.
    journal: Option<pool::Journal>,
    /// Told about every change of `chain`.
    events: events::Hub,
    /// The last snapshot for slow requests.
    view: Option<Arc<view::View>>,
}

/// Confirmations after which clients show a transaction as final. A display hint, not a
/// consensus rule, and a placeholder until the testnet gives measurements (ADR-0009).
const CONFIRMATIONS_REQUIRED: u64 = 10;
/// The node RPC is internal; this only keeps a runaway client from exhausting threads.
const MAX_RPC_CONNECTIONS: usize = 512;

/// Who may use the RPC, and from which web pages.
struct RpcAccess {
    cors: http::Cors,
    operator: OperatorAccess,
    /// Whether `POST /mine` is served (devnet tool; off by default on testnet and mainnet).
    mine_endpoint: bool,
    /// Bounds the memory for submitted blocks.
    large: http::Slots,
    sizes: api::Sizes,
}

fn large_requests() -> http::Slots {
    http::Slots::new(http::MAX_LARGE_BODIES, http::MAX_LARGE_BODIES)
}

/// Access to the operator routes `/mine`, `/peers` and `/metrics`.
enum OperatorAccess {
    Open,
    Token(String),
    Closed,
}

impl RpcAccess {
    fn new(cfg: &config::NodeConfig) -> RpcAccess {
        let devnet = cfg.network == config::Network::Devnet;
        RpcAccess {
            cors: if devnet {
                http::Cors::Any
            } else {
                http::Cors::Off
            },
            operator: match &cfg.operator_token {
                Some(token) => OperatorAccess::Token(token.clone()),
                None if devnet => OperatorAccess::Open,
                // Loopback is no exception: a proxy on the same machine may forward anything.
                None => OperatorAccess::Closed,
            },
            mine_endpoint: cfg.enable_mine_endpoint,
            large: large_requests(),
            sizes: Default::default(),
        }
    }

    /// Why a request for an operator route is refused, if it is.
    fn refusal(&self, authorization: Option<&str>) -> Option<(u16, &'static str)> {
        match &self.operator {
            OperatorAccess::Open => None,
            OperatorAccess::Token(token) if http::token_matches(authorization, token) => None,
            OperatorAccess::Token(_) => Some((401, "operator token required")),
            OperatorAccess::Closed => Some((403, "set OPERATOR_TOKEN to use operator routes")),
        }
    }
}

fn command_serve(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = config::load(args)?;
    apply_config(&cfg);
    let path = cfg.chain_data.clone();
    let mut chain = load_or_initialize_chain(&cfg)?;
    println!(
        "WeyaChain {}, {}",
        env!("CARGO_PKG_VERSION"),
        cfg.network.name()
    );
    println!("Data: {}", path.parent().unwrap_or(&path).display());
    // Optional trusted pins: a JSON file of [{"height": N, "hash": "<64 hex>"}, ...].
    if let Some(checkpoint_file) = cfg.checkpoints_file.as_ref() {
        let checkpoints: Vec<weyachain::chain::Checkpoint> =
            serde_json::from_slice(&fs::read(checkpoint_file)?)?;
        println!(
            "Loaded {} checkpoint(s) from {}",
            checkpoints.len(),
            checkpoint_file.display()
        );
        chain.set_checkpoints(checkpoints)?;
    }
    let (journal, pool) = pool::Journal::open(&pool_file(&path), &chain)?;
    let state = Arc::new(Mutex::new(NodeState {
        chain,
        pool,
        journal: Some(journal),
        events: Default::default(),
        view: None,
    }));
    let address = cfg.rpc_bind;
    if !address.ip().is_loopback() && !cfg.allow_remote_api {
        return Err(
            "refusing non-loopback bind; set ALLOW_REMOTE_API=1 to explicitly allow it".into(),
        );
    }
    let listener = TcpListener::bind(address).map_err(|e| cannot_listen(address, "--bind", &e))?;
    let identity = load_or_create_node_key(&node_key_path(&path))?;
    let mut net_config = p2p::NetConfig::new(cfg.p2p_bind);
    net_config.advertise = cfg.p2p_advertise.clone();
    net_config.seeds.extend(cfg.seeds.iter().cloned());
    net_config.max_inbound = cfg.max_inbound.unwrap_or(net_config.max_inbound);
    net_config.max_outbound = cfg.max_outbound.unwrap_or(net_config.max_outbound);
    net_config.max_per_subnet = cfg.max_per_subnet.unwrap_or(net_config.max_per_subnet);
    net_config.dns_seeds = cfg.dns_seeds.clone();
    net_config.addrbook_path = Some(beside(&path, ".peers.json"));
    net_config.bans_path = Some(beside(&path, ".bans.json"));
    net_config.places = cfg.places_db.clone();
    let net = p2p::Net::start(net_config, identity, Arc::clone(&state), path.clone())
        .map_err(|e| cannot_listen(cfg.p2p_bind, "--p2p-bind", &e))?;
    let whose = if address.ip().is_loopback() {
        ", for this computer only"
    } else {
        ""
    };
    println!("API{whose}: http://{address}");
    if !cfg.p2p_bind.ip().is_loopback() {
        let announced = cfg.p2p_advertise.as_deref();
        let address = announced.map_or_else(|| cfg.p2p_bind.to_string(), str::to_owned);
        println!("Other nodes can connect to {address}");
    }
    println!("Connecting...");
    let (port, _) = cfg.network.default_ports();
    progress::start(Arc::clone(&net), port, cfg.p2p_advertise.clone());
    p2p::install_global(net);
    let access = RpcAccess::new(&cfg);
    let slots = http::Slots::new(MAX_RPC_CONNECTIONS, MAX_RPC_CONNECTIONS);
    http::serve(listener, slots, move |stream, _slot| {
        let _ = handle_http(stream, Arc::clone(&state), &path, &access);
    });
    Ok(())
}

/// Why the node cannot use `address`, and the option that changes it.
fn cannot_listen(address: SocketAddr, option: &str, error: &std::io::Error) -> String {
    if error.kind() == std::io::ErrorKind::AddrInUse {
        return format!(
            "port {} is already in use, perhaps by another node. Stop that program, or choose \
             another port with {option} HOST:PORT",
            address.port()
        );
    }
    format!("cannot listen on {address}: {error}. Choose another address with {option} HOST:PORT")
}

fn node_key_path(chain_path: &Path) -> PathBuf {
    let mut name = chain_path.as_os_str().to_owned();
    name.push(".nodekey");
    PathBuf::from(name)
}

/// The file next to the chain with `suffix` added to its name.
fn beside(chain_path: &Path, suffix: &str) -> PathBuf {
    let mut name = chain_path.as_os_str().to_owned();
    name.push(suffix);
    PathBuf::from(name)
}

/// The node's network identity: a random Ed25519 seed kept in the data directory.
fn load_or_create_node_key(path: &Path) -> Result<NodeKey, Box<dyn std::error::Error>> {
    if let Ok(text) = fs::read_to_string(path) {
        let seed = parse_seed(text.trim())?;
        return Ok(NodeKey::from_seed(seed));
    }
    let seed: [u8; 32] = rand::random();
    fs::write(path, hex::encode(seed))?;
    Ok(NodeKey::from_seed(seed))
}

fn handle_http(
    mut stream: TcpStream,
    state: Arc<Mutex<NodeState>>,
    path: &Path,
    access: &RpcAccess,
) -> std::io::Result<()> {
    // Held until the request is finished, because the body stays in memory that long.
    let mut _large = None;
    let read = http::read_head(&mut stream, http::REQUEST_DEADLINE).and_then(|head| {
        if head.is_large(true)? {
            _large = Some(access.large.enter().ok_or(http::ReadError::Busy)?);
        }
        head.read_body(&mut stream)
    });
    let origin = read.as_ref().ok().and_then(|r| r.header("origin"));
    let cors = access.cors.headers(origin);
    let respond = |stream: &mut TcpStream, status: u16, content_type: &str, body: &[u8]| {
        http::write_response(stream, status, content_type, body, &cors)
    };
    let request = match &read {
        Ok(request) => request,
        Err(error) => {
            if let Some((status, message)) = error.response() {
                let body = http::error_body(message);
                respond(&mut stream, status, "application/json", &body)?;
                http::close_unread(stream, http::REFUSAL_PATIENCE);
            }
            return Ok(());
        }
    };
    let method = request.method.as_str();
    let (route, query) = request
        .target
        .split_once('?')
        .unwrap_or((&request.target, ""));
    let body = request.body.as_slice();
    if method != "OPTIONS"
        && matches!(route, "/mine" | "/peers" | "/metrics")
        && let Some((status, message)) = access.refusal(request.header("authorization"))
    {
        return respond(
            &mut stream,
            status,
            "application/json",
            &http::error_body(message),
        );
    }
    if (method, route) == ("GET", "/events") {
        let (subscribed, tip) = {
            let guard = state.lock().unwrap();
            (guard.events.subscribe(), events::Event::tip(&guard.chain))
        };
        let Some((subscription, _)) = subscribed else {
            let body = http::error_body("too many event streams");
            return respond(&mut stream, 503, "application/json", &body);
        };
        return events::stream_events(&mut stream, &subscription, tip, &cors, || None);
    }
    let response = match (method, route) {
        ("GET", "/health") => json_response(200, &serde_json::json!({"ok": true})),
        ("GET", "/status") => {
            let guard = state.lock().unwrap();
            json_response(
                200,
                &serde_json::json!({"chain_id": guard.chain.chain_id, "protocol_version": guard.chain.protocol_version, "height": guard.chain.height().unwrap_or(0), "tip_hash": hex::encode(guard.chain.tip().map(|b| b.header.hash()).unwrap_or([0;32])), "state_root": hex::encode(guard.chain.state_root()), "pending_transactions": guard.pool.len(), "coin": guard.chain.coin, "block_reward": guard.chain.params.block_reward, "min_fee": guard.chain.params.min_fee, "target_block_time": guard.chain.params.target_block_time, "coinbase_maturity": guard.chain.params.coinbase_maturity, "confirmations_required": CONFIRMATIONS_REQUIRED, "sync": p2p::sync_json(guard.chain.height().unwrap_or(0), p2p::sync_target())}),
            )
        }
        ("GET", "/block") => json_answer(api::block(&state, path, query)),
        ("GET", "/blocks") => json_answer(api::blocks(&state, path, &access.sizes, query)),
        ("GET", "/address") => json_answer(api::address(&state, path, query)),
        ("GET", "/network") => json_answer(api::network(&state)),
        ("GET", "/balance") | ("GET", "/nonce") => {
            let values = query_values(query);
            match values.get("address").and_then(|s| parse_address(s).ok()) {
                Some(address) => {
                    let guard = state.lock().unwrap();
                    if route == "/balance" {
                        json_response(
                            200,
                            &serde_json::json!({"address": hex::encode(address), "balance": guard.chain.balance(&address), "immature": guard.chain.immature_balance(&address)}),
                        )
                    } else {
                        let nonce = guard.chain.nonce(&address);
                        // Pending transfers of a sender have no gaps.
                        let own = |tx: &&Transaction| tx.sender() == Some(address);
                        let pending = guard.pool.iter().filter(own).count() as u64;
                        json_response(
                            200,
                            &serde_json::json!({"address": hex::encode(address), "nonce": nonce, "next_nonce": nonce + pending}),
                        )
                    }
                }
                None => json_response(
                    400,
                    &serde_json::json!({"error":"valid 32-byte hex address is required"}),
                ),
            }
        }
        ("GET", "/pending") => {
            let after = query_values(query).get("after").map(|s| parse_address(s));
            let after = match after.transpose() {
                Ok(after) => after,
                Err(_) => {
                    let body = http::error_body("after must be a transaction hash (64 hex)");
                    return respond(&mut stream, 400, "application/json", &body);
                }
            };
            let view = view::View::of(&mut state.lock().unwrap());
            match view.page(after.as_ref()) {
                Some((page, next)) => json_response(
                    200,
                    &serde_json::json!({"transactions": api::transactions_json(page, api::wants_signatures(query, true)), "next": next.map(hex::encode)}),
                ),
                None => json_response(
                    410,
                    &serde_json::json!({"error":"that transaction is no longer pending; start over without after"}),
                ),
            }
        }
        ("GET", "/pool-status") => {
            let guard = state.lock().unwrap();
            json_response(
                200,
                &serde_json::json!({"pending":guard.pool.len(),"chain_id":guard.chain.chain_id,"height":guard.chain.height().unwrap_or(0)}),
            )
        }
        ("GET", "/mining-job") => {
            let Some(miner) = miner_address(query) else {
                return respond(
                    &mut stream,
                    400,
                    "application/json",
                    &serde_json::to_vec(&serde_json::json!({"error":"address query parameter (32-byte hex miner address for the coinbase) is required"})).unwrap(),
                );
            };
            let view = view::View::of(&mut state.lock().unwrap());
            match make_block_template(&view.chain, miner, view.selected().to_vec()) {
                Ok(block) => json_response(
                    200,
                    &serde_json::json!({"header":block.header,"transactions":block.transactions,"chain_id":view.chain.chain_id,"protocol_version":view.chain.protocol_version}),
                ),
                Err(error) => json_response(500, &serde_json::json!({"error":error})),
            }
        }
        ("GET", "/chain-params") => {
            let guard = state.lock().unwrap();
            let genesis = guard.chain.genesis_hash();
            json_response(
                200,
                &serde_json::json!({"chain_id":guard.chain.chain_id,"protocol_version":guard.chain.protocol_version,"genesis_hash":hex::encode(genesis),"difficulty":guard.chain.next_target().map(|t| t.leading_zero_bits()).unwrap_or(0),"target":guard.chain.next_target().map(|t| hex::encode(t.0)).unwrap_or_default(),"target_block_time":guard.chain.params.target_block_time,"retarget_interval":guard.chain.params.retarget_interval}),
            )
        }
        ("POST", "/blocks") => {
            let block: Result<weyachain::Block, _> = serde_json::from_slice(body);
            match block {
                Err(error) => json_response(
                    400,
                    &serde_json::json!({"error":format!("invalid block JSON: {error}")}),
                ),
                Ok(block) => {
                    let mut guard = state.lock().unwrap();
                    let height = guard.chain.height().unwrap_or(0);
                    let sibling = guard
                        .chain
                        .headers
                        .get(block.header.index)
                        .filter(|existing| existing.header.prev_hash == block.header.prev_hash)
                        .map(|existing| existing.hash);
                    if let Some(existing) = sibling
                        && block.header.index < height
                    {
                        // Same parent, so same target and work: it cannot beat a longer chain.
                        json_response(
                            409,
                            &serde_json::json!({"error":"competing block lost fork choice","current_tip":hex::encode(existing)}),
                        )
                    } else if let Some(existing) = sibling {
                        // Undo our tip and try the competing block in its place.
                        let mut candidate =
                            match guard.chain.rewound(block.header.index.saturating_sub(1)) {
                                Ok(candidate) => candidate,
                                Err(error) => {
                                    return respond(
                                        &mut stream,
                                        500,
                                        "application/json",
                                        &serde_json::to_vec(
                                            &serde_json::json!({"error":error.to_string()}),
                                        )
                                        .unwrap(),
                                    );
                                }
                            };
                        if let Err(error) = candidate.add_block(block.clone()) {
                            json_response(400, &serde_json::json!({"error":error.to_string()}))
                        } else if candidate.is_better_than(&guard.chain).unwrap_or(false) {
                            // What only the replaced block contained is pending again.
                            let mut pending = guard.pool.clone();
                            if let Some(replaced) = guard.chain.body(height) {
                                pending.extend(replaced.iter().cloned());
                            }
                            guard.pool = pool::readmit(&candidate, pending, &pool::POOL_LIMITS);
                            let change = events::between(&guard.chain, &candidate);
                            guard.chain = candidate;
                            if let Some(event) = change {
                                guard.events.publish(event);
                            }
                            p2p::announce_block(&block);
                            if let Err(error) = save_chain(&mut guard.chain, path) {
                                return respond(
                                    &mut stream,
                                    500,
                                    "application/json",
                                    &serde_json::to_vec(
                                        &serde_json::json!({"error":error.to_string()}),
                                    )
                                    .unwrap(),
                                );
                            }
                            match save_pool(&mut guard) {
                                Ok(()) => json_response(
                                    200,
                                    &serde_json::json!({"accepted":true,"height":guard.chain.height().unwrap_or(0),"tip_hash":hex::encode(guard.chain.tip().unwrap().header.hash()),"fork_choice":true}),
                                ),
                                Err(error) => json_response(
                                    500,
                                    &serde_json::json!({"error":error.to_string()}),
                                ),
                            }
                        } else {
                            json_response(
                                409,
                                &serde_json::json!({"error":"competing block lost fork choice","current_tip":hex::encode(existing)}),
                            )
                        }
                    } else {
                        match guard.chain.add_block(block.clone()) {
                            Err(error) => {
                                json_response(400, &serde_json::json!({"error":error.to_string()}))
                            }
                            Ok(()) => {
                                p2p::announce_block(&block);
                                publish_tip(&guard);
                                if let Err(error) = save_chain(&mut guard.chain, path) {
                                    return respond(
                                        &mut stream,
                                        500,
                                        "application/json",
                                        &serde_json::to_vec(
                                            &serde_json::json!({"error":error.to_string()}),
                                        )
                                        .unwrap(),
                                    );
                                }
                                match drop_used(&mut guard) {
                                    Ok(()) => json_response(
                                        200,
                                        &serde_json::json!({"accepted":true,"height":guard.chain.height().unwrap_or(0),"tip_hash":hex::encode(guard.chain.tip().unwrap().header.hash())}),
                                    ),
                                    Err(error) => json_response(
                                        500,
                                        &serde_json::json!({"error":error.to_string()}),
                                    ),
                                }
                            }
                        }
                    }
                }
            }
        }
        ("POST", "/transactions") => {
            let tx: Result<Transaction, _> = serde_json::from_slice(body);
            match tx {
                Err(error) => json_response(
                    400,
                    &serde_json::json!({"error":format!("invalid transaction JSON: {error}")}),
                ),
                Ok(tx) => {
                    let mut guard = state.lock().unwrap();
                    let before = guard.pool.clone();
                    let NodeState { chain, pool, .. } = &mut *guard;
                    match pool::admit(chain, pool, tx.clone(), &pool::POOL_LIMITS) {
                        Ok(evicted) => {
                            if let Err(error) = save_accepted(&mut guard, &tx, evicted.as_ref()) {
                                guard.pool = before;
                                json_response(500, &serde_json::json!({"error":error.to_string()}))
                            } else {
                                drop(guard);
                                p2p::announce_tx(&tx);
                                json_response(
                                    202,
                                    &serde_json::json!({"accepted":true,"hash":hex::encode(tx.hash())}),
                                )
                            }
                        }
                        Err(error) => admit_error_response(&error),
                    }
                }
            }
        }
        ("POST", "/mine") if !access.mine_endpoint => {
            json_response(404, &serde_json::json!({"error":"route not found"}))
        }
        ("POST", "/mine") => {
            let Some(miner) = miner_address(query) else {
                return respond(
                    &mut stream,
                    400,
                    "application/json",
                    &serde_json::to_vec(&serde_json::json!({"error":"miner address required: pass ?address=<64 hex> or set MINER_ADDRESS"})).unwrap(),
                );
            };
            let mut guard = state.lock().unwrap();
            let pool = pool::valid_pool_prefix(&guard.chain, &guard.pool);
            match make_block(&guard.chain, miner, pool.clone()) {
                Err(error) => json_response(400, &serde_json::json!({"error":error})),
                Ok(block) => match guard.chain.add_block(block) {
                    Err(error) => {
                        json_response(400, &serde_json::json!({"error":error.to_string()}))
                    }
                    Ok(()) => {
                        if let Ok(tip) = guard.chain.tip() {
                            p2p::announce_block(&tip);
                        }
                        publish_tip(&guard);
                        let confirmed = pool.len();
                        if let Err(error) = save_chain(&mut guard.chain, path) {
                            return respond(
                                &mut stream,
                                500,
                                "application/json",
                                &serde_json::to_vec(
                                    &serde_json::json!({"error":error.to_string()}),
                                )
                                .unwrap(),
                            );
                        }
                        match drop_used(&mut guard) {
                            Ok(()) => json_response(
                                200,
                                &serde_json::json!({"height":guard.chain.height().unwrap_or(0),"tip_hash":hex::encode(guard.chain.tip().unwrap().header.hash()),"confirmed_transactions":confirmed}),
                            ),
                            Err(error) => {
                                json_response(500, &serde_json::json!({"error":error.to_string()}))
                            }
                        }
                    }
                },
            }
        }
        ("GET", "/state-proof") => {
            let values = query_values(query);
            match values.get("address").and_then(|s| parse_address(s).ok()) {
                Some(address) => {
                    let guard = state.lock().unwrap();
                    json_response(200, &state_proof_json(&guard.chain, &address))
                }
                None => json_response(
                    400,
                    &serde_json::json!({"error":"address query parameter must be 64 hex characters"}),
                ),
            }
        }
        ("GET", "/transaction") => json_answer(api::transaction(&state, path, query)),
        ("GET", "/peers") => json_response(200, &p2p::peer_summaries()),
        ("GET", "/metrics") => {
            let (inbound, outbound) = p2p::peer_counts();
            let text = metrics::node(
                &state.lock().unwrap(),
                inbound,
                outbound,
                p2p::sync_target(),
            );
            (200, metrics::CONTENT_TYPE.to_owned(), text.into_bytes())
        }
        ("OPTIONS", _) => (204, "application/json".to_owned(), Vec::new()),
        ("GET", _) | ("POST", _) => {
            json_response(404, &serde_json::json!({"error":"route not found"}))
        }
        _ => json_response(405, &serde_json::json!({"error":"method not allowed"})),
    };
    respond(&mut stream, response.0, &response.1, &response.2)
}

fn admit_error_response(error: &pool::AdmitError) -> (u16, String, Vec<u8>) {
    use pool::AdmitError;
    match error {
        AdmitError::Duplicate => json_response(
            409,
            &serde_json::json!({"error":"transaction already pending"}),
        ),
        AdmitError::SenderLimit => json_response(
            429,
            &serde_json::json!({"error":"too many pending transactions from this sender"}),
        ),
        AdmitError::Full { min_fee } => json_response(
            429,
            &serde_json::json!({"error":format!("pending transaction pool is full; a fee of at least {min_fee} is needed"),"min_fee":min_fee}),
        ),
        AdmitError::Invalid(error) => {
            json_response(400, &serde_json::json!({"error":error.to_string()}))
        }
    }
}

/// Tells event streams that a block was added on top.
fn publish_tip(state: &NodeState) {
    if let Some(event) = events::Event::tip(&state.chain) {
        state.events.publish(event);
    }
}

fn pool_file(chain_path: &Path) -> PathBuf {
    let mut name = chain_path.as_os_str().to_owned();
    name.push(".pending.bin");
    PathBuf::from(name)
}

type SaveResult = Result<(), Box<dyn std::error::Error>>;

/// Records an accepted transaction in the pool file.
fn save_accepted(
    state: &mut NodeState,
    added: &Transaction,
    evicted: Option<&Transaction>,
) -> SaveResult {
    match &mut state.journal {
        Some(journal) => journal.append(added, evicted, &state.pool),
        None => Ok(()),
    }
}

/// Writes the pool file anew after a reorg changed the pool.
fn save_pool(state: &mut NodeState) -> SaveResult {
    match &mut state.journal {
        Some(journal) => journal.rewrite(&state.pool),
        None => Ok(()),
    }
}

/// Drops what a new block has used up, and saves the pool if that changed it.
fn drop_used(state: &mut NodeState) -> SaveResult {
    let before = state.pool.len();
    pool::remove_used(&state.chain, &mut state.pool);
    if state.pool.len() == before {
        return Ok(());
    }
    save_pool(state)
}

/// Miner address for the coinbase: `?address=` query parameter, else the `MINER_ADDRESS` env var.
fn miner_address(query: &str) -> Option<Address> {
    let from_query = query_values(query)
        .get("address")
        .and_then(|value| parse_address(value).ok());
    from_query.or_else(|| {
        DEFAULT_MINER
            .get()
            .and_then(|value| parse_address(value).ok())
    })
}

fn make_block(
    chain: &Chain,
    miner: Address,
    transactions: Vec<Transaction>,
) -> Result<weyachain::Block, String> {
    let template = make_block_template(chain, miner, transactions)?;
    mine_block(template.header, template.transactions).map_err(|error| error.to_string())
}

fn make_block_template(
    chain: &Chain,
    miner: Address,
    transactions: Vec<Transaction>,
) -> Result<weyachain::Block, String> {
    let tip = chain.tip().map_err(|e| e.to_string())?;
    let timestamp = current_timestamp().map_err(|e| e.to_string())?.max(
        tip.header
            .timestamp
            .checked_add(1)
            .ok_or("timestamp overflow")?,
    );
    let index = chain
        .height()
        .map_err(|e| e.to_string())?
        .checked_add(1)
        .ok_or("height overflow")?;
    // Leave room for the coinbase.
    let mut room = chain.room_for_transfers();
    let transactions: Vec<_> = transactions
        .into_iter()
        .take(chain.params.max_block_transactions.saturating_sub(1) as usize)
        .take_while(|tx| match room.checked_sub(tx.encoded_len()) {
            Some(left) => {
                room = left;
                true
            }
            None => false,
        })
        .collect();
    let fees = transactions
        .iter()
        .filter_map(Transaction::as_transfer)
        .try_fold(0u64, |sum, tx| sum.checked_add(tx.fee))
        .ok_or("fee overflow")?;
    let mut block_transactions = vec![Transaction::coinbase(
        chain.chain_id.clone(),
        chain.protocol_version,
        index,
        miner,
        chain
            .params
            .block_reward
            .checked_add(fees)
            .ok_or("reward overflow")?,
    )];
    block_transactions.extend(transactions);
    let mut block = weyachain::Block {
        header: BlockHeader {
            index,
            prev_hash: tip.header.hash(),
            merkle_root: [0; 32],
            state_root: [0; 32],
            timestamp,
            target: chain.next_target().map_err(|e| e.to_string())?,
            nonce: 0,
        },
        transactions: block_transactions,
    };
    // The node commits to the resulting account state; miners only search the nonce.
    block.header.state_root = chain.state_root_after(&block).map_err(|e| e.to_string())?;
    Ok(block)
}

/// Account proof against the tip state. The tip header is included so a client can check the
/// proof of work and that the header commits to `state_root`. Amounts are decimal strings.
fn state_proof_json(chain: &Chain, address: &Address) -> serde_json::Value {
    let proof = chain.prove_account(address);
    let account = proof
        .leaf
        .filter(|(key, _)| key == address)
        .map(|(_, value)| weyachain::state::decode_value(&value));
    let tip = chain.tip().expect("a chain always has a genesis block");
    serde_json::json!({
        "address": hex::encode(address),
        "height": tip.header.index,
        "tip_hash": hex::encode(tip.header.hash()),
        "state_root": hex::encode(chain.state_root()),
        "header": tip.header,
        "exists": account.is_some(),
        "balance": account.map_or(0, |(balance, _)| balance).to_string(),
        "nonce": account.map_or(0, |(_, nonce)| nonce).to_string(),
        "proof": {
            "siblings": proof.siblings.iter().map(hex::encode).collect::<Vec<_>>(),
            "leaf": proof.leaf.map(|(key, value)| serde_json::json!({
                "key": hex::encode(key),
                "value": hex::encode(value),
            })),
        },
    })
}

fn query_values(query: &str) -> HashMap<String, String> {
    query
        .split('&')
        .filter_map(|pair| pair.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn json_answer((status, value): api::Answer) -> (u16, String, Vec<u8>) {
    json_response(status, &value)
}

fn json_response(status: u16, value: &serde_json::Value) -> (u16, String, Vec<u8>) {
    (
        status,
        "application/json".to_owned(),
        serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
    )
}

/// `healthcheck host:port/route`: succeeds if the route answers with 200. For container health
/// checks, because the image has no curl.
fn command_healthcheck(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let url = args.first().ok_or("usage: healthcheck host:port/route")?;
    let slash = url.find('/').ok_or("the route is missing")?;
    let timeout = std::time::Duration::from_secs(5);
    let response = httpc::request(&url[..slash], "GET", &url[slash..], None, timeout)?;
    if response.status == 200 {
        Ok(())
    } else {
        Err(format!("{url} answered {}", response.status).into())
    }
}

fn command_init(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = config::load(args)?;
    let path = cfg.chain_data.clone();
    if chain_data_exists(&path) {
        return Err(format!("chain data already exists: {}", path.display()).into());
    }
    let mut chain = config::build_genesis_chain(&cfg)?;
    cfg.pruning.validate(&chain.params)?;
    save_chain(&mut chain, &path)?;
    println!("Initialized {}", path.display());
    print_status(&chain, &path)?;
    Ok(())
}

fn command_status(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let path = data_path(args)?;
    // Read-only: works while a node is running on the same data directory.
    let chain = load_chain_read_only(&path, store::VerifyMode::Normal)?;
    print_status(&chain, &path)
}

fn command_mine(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let values = options(args)?;
    let path = data_path(args)?;
    let miner = parse_address(required(&values, "to")?)?;
    let mut chain = load_chain(&path, store::VerifyMode::Normal)?;
    let block = make_block(&chain, miner, Vec::new())?;
    chain.add_block(block)?;
    save_chain(&mut chain, &path)?;
    println!("Mined and stored block at height {}", chain.height()?);
    print_status(&chain, &path)
}

fn command_transfer(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let values = options(args)?;
    let path = data_path(args)?;
    let mut chain = load_chain(&path, store::VerifyMode::Normal)?;
    let to = parse_address(required(&values, "to")?)?;
    let amount: u64 = required(&values, "amount")?.parse()?;
    let seed = parse_seed(required(&values, "seed")?)?;
    let key = Keypair::from_seed(seed);
    let from = key.address();
    let expected_from = values.get("from").map(|s| parse_address(s)).transpose()?;
    if expected_from.is_some_and(|address| address != from) {
        return Err("--from does not match the address derived from --seed".into());
    }
    let fee: u64 = match values.get("fee") {
        Some(value) => value.parse()?,
        None => chain.params.min_fee,
    };
    let transaction = Transaction::transfer(
        chain.chain_id.clone(),
        chain.protocol_version,
        &key,
        to,
        amount,
        fee,
        chain.nonce(&from),
    );
    let miner = values
        .get("miner")
        .map(|s| parse_address(s))
        .transpose()?
        .unwrap_or(from);
    let block = make_block(&chain, miner, vec![transaction.clone()])?;
    chain.add_block(block)?;
    save_chain(&mut chain, &path)?;
    println!(
        "Transaction {} confirmed in block {}",
        hex::encode(transaction.hash()),
        chain.height()?
    );
    println!("From: {}", hex::encode(from));
    println!("To: {}", hex::encode(to));
    println!("Amount: {amount}");
    print_status(&chain, &path)
}

fn command_validate(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let path = data_path(args)?;
    // Heavy verification: replays every block from genesis and compares with the stored state.
    let chain = load_chain_read_only(&path, store::VerifyMode::Replay)?;
    println!("Valid chain (full replay): {}", path.display());
    print_status(&chain, &path)
}

fn print_status(chain: &Chain, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    println!("Chain ID: {}", chain.chain_id);
    println!("Protocol version: {}", chain.protocol_version);
    println!(
        "Coin: {} ({}, {} decimals)",
        chain.coin.name, chain.coin.symbol, chain.coin.decimals
    );
    println!("Height: {}", chain.height()?);
    println!("Tip hash: {}", hex::encode(chain.tip()?.header.hash()));
    println!(
        "Data directory: {}",
        path.parent().unwrap_or(Path::new(".")).display()
    );
    if env::var("DEV_FAUCET_SEED").as_deref() == Ok("local-test-seed-v1") {
        let faucet = Keypair::from_seed([42; 32]).address();
        println!("Local dev faucet: {}", hex::encode(faucet));
        println!("Local dev faucet balance: {}", chain.balance(&faucet));
    }
    Ok(())
}

/// Chain data exists as a database or as a legacy `chain.json` snapshot.
fn chain_data_exists(path: &Path) -> bool {
    store::exists(path) || path.is_file()
}

/// Loads the chain for a command that may write it (opens the database for writing).
fn load_chain(path: &Path, mode: store::VerifyMode) -> Result<Chain, Box<dyn std::error::Error>> {
    if store::exists(path) {
        return store::shared(path)?.load(mode);
    }
    if path.is_file() {
        return import_legacy_snapshot(path);
    }
    Err(format!("no chain data at {}", path.display()).into())
}

fn load_chain_read_only(
    path: &Path,
    mode: store::VerifyMode,
) -> Result<Chain, Box<dyn std::error::Error>> {
    if store::exists(path) {
        return store::load_read_only(path, mode);
    }
    if path.is_file() {
        // Legacy snapshot: replay-validated in memory, nothing is written.
        return Ok(Chain::from_json(&fs::read_to_string(path)?)?);
    }
    Err(format!("no chain data at {}", path.display()).into())
}

/// One-time import of a pre-database `chain.json`: replay-validate it, store it, keep the
/// file untouched (rename it yourself once the database is confirmed).
fn import_legacy_snapshot(path: &Path) -> Result<Chain, Box<dyn std::error::Error>> {
    let chain = Chain::from_json(&fs::read_to_string(path)?)?;
    store::shared(path)?.save(&chain)?;
    eprintln!(
        "Imported legacy snapshot {} into {}; the snapshot file is no longer used",
        path.display(),
        store::db_path(path).display()
    );
    Ok(chain)
}

/// Loads the node's chain or creates it from the network's genesis; the network rules (pinned
/// genesis hash, chain ID format, history mode against the chain parameters) are enforced.
fn load_or_initialize_chain(cfg: &config::NodeConfig) -> Result<Chain, Box<dyn std::error::Error>> {
    let path = &cfg.chain_data;
    if chain_data_exists(path) {
        let chain = load_chain(path, cfg.startup_verify)?;
        config::check_pinned_genesis(cfg.network, &chain)?;
        cfg.pruning.validate(&chain.params)?;
        Ok(chain)
    } else {
        let mut chain = config::build_genesis_chain(cfg)?;
        cfg.pruning.validate(&chain.params)?;
        save_chain(&mut chain, path)?;
        Ok(chain)
    }
}

/// Persists the chain incrementally (one atomic database transaction), then drops the block
/// bodies that are only needed on disk from now on.
fn save_chain(chain: &mut Chain, path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if path.as_os_str().is_empty() {
        return Ok(());
    }
    let store = store::shared(path)?;
    store.save(chain)?;
    chain.release_saved_bodies();
    for height in chain.missing_window_bodies() {
        let hash = chain.headers.get(height).ok_or("missing header")?.hash;
        if let Some(body) = store.read_body(&hash)? {
            chain.restore_body(height, body);
        }
    }
    Ok(())
}

/// A block of the local chain from memory or, for older ones, from the database. `None` means
/// that this node does not have its transactions (any more).
fn stored_block(
    chain: &Chain,
    path: &Path,
    height: u64,
) -> Result<Option<weyachain::Block>, String> {
    let Some(entry) = chain.headers.get(height) else {
        return Ok(None);
    };
    let transactions = match chain.body(height) {
        Some(body) => Some(body.to_vec()),
        None if path.as_os_str().is_empty() => None,
        None => store::shared(path)
            .and_then(|store| store.read_body(&entry.hash))
            .map_err(|error| error.to_string())?,
    };
    Ok(transactions.map(|transactions| weyachain::Block {
        header: entry.header.clone(),
        transactions,
    }))
}

#[cfg(unix)]
fn sync_parent_directory(path: &Path) -> std::io::Result<()> {
    if let Some(parent) = path.parent() {
        File::open(parent)?.sync_all()?;
    }
    Ok(())
}

#[cfg(not(unix))]
fn sync_parent_directory(_path: &Path) -> std::io::Result<()> {
    Ok(())
}

fn temporary_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push(format!(".tmp-{}", std::process::id()));
    PathBuf::from(name)
}

fn data_path(args: &[String]) -> Result<PathBuf, Box<dyn std::error::Error>> {
    if let Some(path) = option_value(args, "data") {
        return Ok(PathBuf::from(path));
    }
    Ok(config::load(args)?.chain_data)
}

fn options(
    args: &[String],
) -> Result<std::collections::HashMap<String, String>, Box<dyn std::error::Error>> {
    let mut result = std::collections::HashMap::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(name) = arg.strip_prefix("--") {
            let value = iter
                .next()
                .ok_or_else(|| format!("missing value for --{name}"))?;
            result.insert(name.to_owned(), value.clone());
        }
    }
    Ok(result)
}

fn option_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == format!("--{name}"))
        .map(|pair| pair[1].as_str())
}

fn required<'a>(
    values: &'a std::collections::HashMap<String, String>,
    name: &str,
) -> Result<&'a str, Box<dyn std::error::Error>> {
    values
        .get(name)
        .map(String::as_str)
        .ok_or_else(|| format!("missing required option --{name}").into())
}

fn parse_address(value: &str) -> Result<Address, Box<dyn std::error::Error>> {
    let bytes = hex::decode(value)?;
    Ok(bytes
        .try_into()
        .map_err(|_| "address must be 32-byte hex")?)
}

fn parse_seed(value: &str) -> Result<[u8; 32], Box<dyn std::error::Error>> {
    let bytes = hex::decode(value)?;
    Ok(bytes.try_into().map_err(|_| "seed must be 32-byte hex")?)
}

fn print_help() {
    println!(
        "WeyaChain node (weyachain-node)\n\
\n\
Started without anything, it joins the testnet.\n\
\n\
Commands:\n\
  node | serve   run the node (the default)\n\
  gateway        public API gateway in front of a node\n\
  miner          standalone miner that talks to a node over RPC\n\
  faucet         gives test coins to newcomers, behind the gateway\n\
  init           create the chain from the network genesis\n\
  status         print chain status (works while a node runs)\n\
  validate       replay the whole chain and compare with the stored state\n\
  mine --to HEX  mine one block offline\n\
  transfer --to HEX --amount UNITS --seed 64_HEX [--from HEX]\n\
  db <info|verify|prune|migrate|import-json|backup>   database tools\n\
  version        print the version\n\
\n\
Options of the node:\n\
  --seeds HOST:PORT,...   nodes to connect to first\n\
  --public HOST:PORT      let others connect to this node under this address\n\
  --network testnet|mainnet|devnet\n\
  --data PATH             file of the chain; without it, a folder of your user account\n\
  --pruning full|archive|pruned, --keep-blocks N\n\
  --bind HOST:PORT        address of the HTTP API\n\
  --p2p-bind HOST:PORT    address for peer connections\n\
  --verify normal|replay  how to check the stored chain at the start\n\
  --miner-address HEX, --config FILE\n\
\n\
Options of the faucet:\n\
  --listen IP:PORT, --rpc HOST:PORT, --data FOLDER\n\
  --amount UNITS          coins of one payout\n\
  --per-network N         payouts to one network within 24 hours\n\
  --per-day N             payouts to everybody within 24 hours\n\
\n\
Settings may also come from environment variables or a JSON config file; see docs/DEVNET.md."
    );
}

#[cfg(test)]
impl RpcAccess {
    fn open() -> RpcAccess {
        RpcAccess {
            cors: http::Cors::Any,
            operator: OperatorAccess::Open,
            mine_endpoint: true,
            large: large_requests(),
            sizes: Default::default(),
        }
    }
}

#[cfg(test)]
mod start_tests {
    use super::split_command;

    #[test]
    fn without_a_command_the_node_starts() {
        let split = |list: &[&str]| {
            let (command, rest) = split_command(list.iter().map(|s| s.to_string()).collect());
            (command, rest.join(" "))
        };
        let expect = |command: &str, rest: &str| (command.to_owned(), rest.to_owned());
        assert_eq!(split(&[]), expect("node", ""));
        assert_eq!(split(&["--seeds", "a:1"]), expect("node", "--seeds a:1"));
        assert_eq!(
            split(&["node", "--seeds", "a:1"]),
            expect("node", "--seeds a:1")
        );
        assert_eq!(split(&["status"]), expect("status", ""));
        for name in ["--version", "-V", "--help", "-h"] {
            assert_eq!(split(&[name]), expect(name, ""));
        }
    }
}

#[cfg(test)]
mod api_tests {
    use super::*;
    use std::io::{Read, Write};
    use std::time::Duration;
    use weyachain::chain::{ChainError, CoinMetadata, genesis_block as make_genesis};

    fn new_chain(
        chain_id: String,
        protocol_version: u32,
        genesis: weyachain::Block,
    ) -> Result<Chain, ChainError> {
        Chain::new_with_coin(
            chain_id,
            protocol_version,
            genesis,
            test_coin(),
            TEST_PARAMS,
        )
    }

    const TEST_PARAMS: weyachain::chain::ChainParams = weyachain::chain::ChainParams {
        block_reward: 50,
        min_fee: 0,
        coinbase_maturity: 1,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 0,
    };

    fn test_coin() -> CoinMetadata {
        CoinMetadata {
            name: "Node Test Coin".into(),
            symbol: "NTC".into(),
            decimals: 2,
        }
    }

    fn genesis_block(
        difficulty: u32,
        allocations: Vec<(weyachain::Address, u64)>,
    ) -> Result<weyachain::Block, ChainError> {
        make_genesis(difficulty, allocations, &test_coin(), TEST_PARAMS)
    }

    #[test]
    fn pending_pool_validates_sequential_nonces_and_balance_reservations() {
        let alice = Keypair::from_seed([51; 32]);
        let bob = Keypair::from_seed([52; 32]);
        let chain = new_chain(
            "pool-test".into(),
            weyachain::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 20)]).unwrap(),
        )
        .unwrap();
        let first = Transaction::transfer(
            "pool-test",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            12,
            0,
            0,
        );
        let state = NodeState {
            chain: chain.clone(),
            pool: vec![first],
            journal: None,
            events: Default::default(),
            view: None,
        };
        let next = Transaction::transfer(
            "pool-test",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            8,
            0,
            1,
        );
        assert!(pool::validate_pending(&state.chain, &state.pool, &next).is_ok());
        let overspend = Transaction::transfer(
            "pool-test",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            9,
            0,
            1,
        );
        assert!(matches!(
            pool::validate_pending(&state.chain, &state.pool, &overspend),
            Err(ChainError::InsufficientFunds)
        ));
        let skipped_nonce = Transaction::transfer(
            "pool-test",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            1,
            0,
            2,
        );
        assert!(matches!(
            pool::validate_pending(&state.chain, &state.pool, &skipped_nonce),
            Err(ChainError::BadNonce)
        ));
    }

    #[test]
    fn pending_pool_round_trips_and_revalidates_against_chain() {
        let alice = Keypair::from_seed([71; 32]);
        let bob = Keypair::from_seed([72; 32]);
        let chain = new_chain(
            "pool-persist".into(),
            weyachain::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 20)]).unwrap(),
        )
        .unwrap();
        let tx = Transaction::transfer(
            "pool-persist",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            5,
            0,
            0,
        );
        let path = std::env::temp_dir().join(format!(
            "blockchain-pool-{}-{}.json",
            std::process::id(),
            hex::encode(tx.hash())
        ));
        let (mut journal, _) = pool::Journal::open(&path, &chain).unwrap();
        journal.rewrite(std::slice::from_ref(&tx)).unwrap();
        let reopened = |chain: &Chain| pool::Journal::open(&path, chain).unwrap().1;
        assert_eq!(reopened(&chain), vec![tx]);
        let empty_chain = new_chain(
            "pool-persist-empty".into(),
            weyachain::PROTOCOL_VERSION,
            genesis_block(0, vec![]).unwrap(),
        )
        .unwrap();
        assert!(reopened(&empty_chain).is_empty());
        let _ = fs::remove_file(path);
    }

    #[test]
    fn template_only_contains_valid_pending_prefix() {
        let alice = Keypair::from_seed([53; 32]);
        let bob = Keypair::from_seed([54; 32]);
        let chain = new_chain(
            "template-test".into(),
            weyachain::PROTOCOL_VERSION,
            genesis_block(0, vec![(alice.address(), 10)]).unwrap(),
        )
        .unwrap();
        let valid = Transaction::transfer(
            "template-test",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            10,
            0,
            0,
        );
        let invalid = Transaction::transfer(
            "template-test",
            weyachain::PROTOCOL_VERSION,
            &alice,
            bob.address(),
            1,
            0,
            2,
        );
        let state = NodeState {
            chain,
            pool: vec![valid, invalid],
            journal: None,
            events: Default::default(),
            view: None,
        };
        assert_eq!(pool::valid_pool_prefix(&state.chain, &state.pool).len(), 1);
    }

    fn fee_state(funds: &[(Address, u64)], min_fee: u64) -> NodeState {
        let params = weyachain::chain::ChainParams {
            min_fee,
            ..TEST_PARAMS
        };
        let genesis = make_genesis(0, funds.to_vec(), &test_coin(), params).unwrap();
        NodeState {
            chain: Chain::new_with_coin(
                "fee-test".into(),
                weyachain::PROTOCOL_VERSION,
                genesis,
                test_coin(),
                params,
            )
            .unwrap(),
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }
    }

    #[test]
    fn template_orders_by_fee_but_keeps_sender_nonce_order() {
        let a = Keypair::from_seed([71; 32]);
        let b = Keypair::from_seed([72; 32]);
        let dest = [9; 32];
        let mut state = fee_state(&[(a.address(), 100), (b.address(), 100)], 1);
        let a0 = Transaction::transfer("fee-test", weyachain::PROTOCOL_VERSION, &a, dest, 1, 2, 0);
        let a1 = Transaction::transfer("fee-test", weyachain::PROTOCOL_VERSION, &a, dest, 1, 50, 1); // rich fee, but nonce 1
        let b0 = Transaction::transfer("fee-test", weyachain::PROTOCOL_VERSION, &b, dest, 1, 10, 0);
        state.pool = vec![a0.clone(), a1.clone(), b0.clone()];
        let order = pool::valid_pool_prefix(&state.chain, &state.pool);
        // b0 (fee 10) beats a0 (fee 2); a1 unlocks only after a0, then outbids nothing left.
        assert_eq!(order, vec![b0, a0, a1]);
    }

    #[test]
    fn pending_validation_enforces_min_fee_and_reserves_fees() {
        let a = Keypair::from_seed([73; 32]);
        let state = fee_state(&[(a.address(), 25)], 5);
        let low = Transaction::transfer(
            "fee-test",
            weyachain::PROTOCOL_VERSION,
            &a,
            [9; 32],
            1,
            4,
            0,
        );
        assert!(matches!(
            pool::validate_pending(&state.chain, &state.pool, &low),
            Err(ChainError::FeeTooLow)
        ));
        let mut state = state;
        let first = Transaction::transfer(
            "fee-test",
            weyachain::PROTOCOL_VERSION,
            &a,
            [9; 32],
            10,
            5,
            0,
        );
        pool::validate_pending(&state.chain, &state.pool, &first).unwrap();
        state.pool.push(first);
        // 15 already reserved (10 + 5) of 25; 5 + 5 more fits exactly, 6 + 5 does not.
        let fits = Transaction::transfer(
            "fee-test",
            weyachain::PROTOCOL_VERSION,
            &a,
            [9; 32],
            5,
            5,
            1,
        );
        pool::validate_pending(&state.chain, &state.pool, &fits).unwrap();
        let too_much = Transaction::transfer(
            "fee-test",
            weyachain::PROTOCOL_VERSION,
            &a,
            [9; 32],
            6,
            5,
            1,
        );
        assert!(matches!(
            pool::validate_pending(&state.chain, &state.pool, &too_much),
            Err(ChainError::InsufficientFunds)
        ));
    }

    #[test]
    fn mining_template_coinbase_includes_fees() {
        let a = Keypair::from_seed([74; 32]);
        let mut state = fee_state(&[(a.address(), 100)], 1);
        state.pool = vec![Transaction::transfer(
            "fee-test",
            weyachain::PROTOCOL_VERSION,
            &a,
            [9; 32],
            1,
            3,
            0,
        )];
        let pool = pool::valid_pool_prefix(&state.chain, &state.pool);
        let block = make_block_template(&state.chain, [8; 32], pool).unwrap();
        let Transaction::Coinbase(cb) = &block.transactions[0] else {
            panic!()
        };
        assert_eq!(cb.amount, state.chain.params.block_reward + 3);
        state
            .chain
            .validate_block_pow_candidate(&mine_block(block.header, block.transactions).unwrap())
            .unwrap();
    }

    fn deep_fork_pair(max_reorg_depth: u64) -> (Chain, Chain) {
        let params = weyachain::chain::ChainParams {
            max_reorg_depth,
            ..TEST_PARAMS
        };
        let genesis = make_genesis(0, vec![([1; 32], 10)], &test_coin(), params).unwrap();
        let mut local = Chain::new_with_coin(
            "deep".into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            test_coin(),
            params,
        )
        .unwrap();
        let mut remote = local.clone();
        for _ in 0..2 {
            local
                .add_block(make_block(&local, [1; 32], Vec::new()).unwrap())
                .unwrap();
        }
        for _ in 0..3 {
            remote
                .add_block(make_block(&remote, [2; 32], Vec::new()).unwrap())
                .unwrap();
        }
        (local, remote)
    }

    #[test]
    fn install_candidate_refuses_reorgs_deeper_than_the_limit_but_allows_within() {
        let (local, remote) = deep_fork_pair(1);
        let state = Mutex::new(NodeState {
            chain: local,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        });
        let error = p2p::install_candidate(&state, Path::new(""), remote.clone()).unwrap_err();
        assert!(error.contains("exceeds the limit"), "{error}");
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 2);

        let (local, remote) = deep_fork_pair(2);
        let state = Mutex::new(NodeState {
            chain: local,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        });
        assert!(p2p::install_candidate(&state, Path::new(""), remote).unwrap());
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 3);
    }

    #[test]
    fn install_candidate_refuses_a_chain_that_contradicts_a_checkpoint() {
        let (mut local, remote) = deep_fork_pair(0);
        let pin = weyachain::chain::Checkpoint {
            height: 1,
            hash: local.header(1).unwrap().hash(),
        };
        local.set_checkpoints(vec![pin]).unwrap();
        let state = Mutex::new(NodeState {
            chain: local,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        });
        let error = p2p::install_candidate(&state, Path::new(""), remote).unwrap_err();
        assert!(error.contains("checkpoint"), "{error}");
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 2);
    }

    #[test]
    fn legacy_json_snapshot_is_imported_once_into_the_database() {
        let (_, chain) = deep_fork_pair(0);
        let dir = std::env::temp_dir().join(format!("bc-import-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let json_path = dir.join("chain.json");
        std::fs::remove_file(store::db_path(&json_path)).ok();
        std::fs::write(&json_path, chain.to_json().unwrap()).unwrap();
        assert!(chain_data_exists(&json_path));
        let imported = load_chain(&json_path, store::VerifyMode::Normal).unwrap();
        assert_eq!(imported.height().unwrap(), chain.height().unwrap());
        assert!(store::exists(&json_path));
        // from now on the database is authoritative, even if the old file changes
        std::fs::write(&json_path, "not json any more").unwrap();
        let reloaded = load_chain_read_only(&json_path, store::VerifyMode::Replay).unwrap();
        assert_eq!(
            reloaded.tip().unwrap().header.hash(),
            chain.tip().unwrap().header.hash()
        );
    }

    fn devnet_config(dir: &Path, extra: &[(&str, &str)]) -> config::NodeConfig {
        let mut pairs: Vec<(String, String)> = vec![
            ("NETWORK".into(), "devnet".into()),
            (
                "CHAIN_DATA".into(),
                dir.join("chain.json").display().to_string(),
            ),
            ("GENESIS_CONFIG".into(), "genesis.json".into()),
        ];
        pairs.extend(extra.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let env = move |name: &str| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| v.clone())
        };
        config::resolve(None, &env, &[]).unwrap()
    }

    #[test]
    fn a_node_creates_its_chain_from_the_network_genesis_and_reloads_it() {
        let dir = std::env::temp_dir().join(format!("bc-init-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        let cfg = devnet_config(&dir, &[]);
        let created = load_or_initialize_chain(&cfg).unwrap();
        assert_eq!(created.chain_id, "weya-devnet-1");
        let again = load_or_initialize_chain(&cfg).unwrap();
        assert_eq!(again.state_root(), created.state_root());
        // a history mode that cannot work with the chain parameters is refused at startup
        let tight = devnet_config(&dir, &[("PRUNING", "pruned"), ("KEEP_BLOCKS", "1")]);
        assert!(load_or_initialize_chain(&tight).is_err());
    }

    #[test]
    fn a_block_from_the_future_is_refused_without_harm() {
        let (_, chain) = deep_fork_pair(0);
        let height = chain.height().unwrap();
        let mut block = make_block_template(&chain, [1; 32], Vec::new()).unwrap();
        block.header.timestamp += 100_000;
        let block = mine_block(block.header, block.transactions).unwrap();
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let body = serde_json::to_vec(&block).unwrap();
        let path = Path::new("");
        let (status, _) = call_with_body(&state, path, "POST", "/blocks", Some(&body));
        assert_eq!(status, 400);
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), height);
    }

    fn call(
        state: &Arc<Mutex<NodeState>>,
        path: &Path,
        method: &str,
        target: &str,
    ) -> (u16, serde_json::Value) {
        call_with_body(state, path, method, target, None)
    }

    /// One request against the HTTP handler: status (0 without a reply) and JSON body.
    fn call_with_body(
        state: &Arc<Mutex<NodeState>>,
        path: &Path,
        method: &str,
        target: &str,
        body: Option<&[u8]>,
    ) -> (u16, serde_json::Value) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (state, path) = (Arc::clone(state), path.to_owned());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = handle_http(stream, state, &path, &RpcAccess::open());
        });
        let response = httpc::request(&addr, method, target, body, Duration::from_secs(20));
        server.join().unwrap();
        let response = response.unwrap();
        (
            response.status,
            serde_json::from_slice(&response.body).unwrap_or_default(),
        )
    }

    #[test]
    fn a_transaction_reports_its_confirmations() {
        use store::tests::{grow, prune_chain, temp_db};
        let funded = Keypair::from_seed([43; 32]);
        let mut chain = prune_chain("api-confirm", &funded);
        let start = chain.clone();
        let version = weyachain::PROTOCOL_VERSION;
        let tx = Transaction::transfer("api-confirm", version, &funded, [9; 32], 5, 0, 0);
        let hash = hex::encode(tx.hash());
        let target = format!("/transaction?hash={hash}");
        let path = temp_db("api-confirm").with_extension("json");
        save_chain(&mut chain, &path).unwrap();
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: vec![tx.clone()],
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let get = |target: &str| call(&state, &path, "GET", target);
        let content = serde_json::json!(tx);
        let pending =
            serde_json::json!({"hash": hash, "status": "pending", "transaction": content});
        assert_eq!(get(&target), (200, pending.clone()));

        let mut chain = start.clone();
        let block = make_block(&chain, [1; 32], vec![tx]).unwrap();
        let block_hash = hex::encode(block.header.hash());
        let timestamp = block.header.timestamp;
        chain.add_block(block).unwrap();
        for confirmations in 1..=3 {
            if confirmations > 1 {
                grow(&mut chain, &funded, 1);
            }
            save_chain(&mut chain, &path).unwrap();
            {
                let mut guard = state.lock().unwrap();
                guard.chain = chain.clone();
                guard.pool.clear();
            }
            let expected = serde_json::json!({
                "hash": hash, "status": "confirmed", "height": 1,
                "block_hash": block_hash, "confirmations": confirmations,
                "timestamp": timestamp, "transaction": content,
            });
            assert_eq!(get(&target), (200, expected));
        }

        // a heavier branch without the transfer makes it pending again
        let mut other = start;
        for _ in 0..4 {
            let block = make_block(&other, [2; 32], Vec::new()).unwrap();
            other.add_block(block).unwrap();
        }
        assert!(p2p::install_candidate(&state, &path, other).unwrap());
        assert_eq!(get(&target), (200, pending));

        let unknown = "ab".repeat(32);
        assert_eq!(
            get(&format!("/transaction?hash={unknown}")),
            (
                404,
                serde_json::json!({"hash": unknown, "status": "unknown"})
            )
        );
        assert_eq!(get("/transaction?hash=12").0, 400);
        assert_eq!(get("/transaction").0, 400);
        assert_eq!(get("/status").1["confirmations_required"], 10);
    }

    #[test]
    fn old_blocks_are_served_from_disk() {
        use store::tests::{grow, options, prune_chain, temp_db};
        let funded = Keypair::from_seed([38; 32]);
        for (name, pruning, expected) in [
            ("api-old-full", store::Pruning::Full, 200),
            (
                "api-old-pruned",
                store::Pruning::Pruned { keep_blocks: 22 },
                410,
            ),
        ] {
            let mut chain = prune_chain(name, &funded);
            for _ in 0..60 {
                grow(&mut chain, &funded, 1);
            }
            let old = chain.block(10).unwrap();
            let db = temp_db(name);
            let path = db.with_extension("json");
            let store = store::Store::open_with(&db, options(pruning)).unwrap();
            store.save(&chain).unwrap();
            drop(store);
            chain.release_saved_bodies();
            assert!(chain.block(10).is_none());
            let state = Arc::new(Mutex::new(NodeState {
                chain,
                pool: Vec::new(),
                journal: None,
                events: Default::default(),
                view: None,
            }));
            let (status, body) = call(&state, &path, "GET", "/block?height=10");
            assert_eq!(status, expected, "{name}");
            if expected == 200 {
                let served: weyachain::Block = serde_json::from_value(body).unwrap();
                assert_eq!(served.header.hash(), old.header.hash());
                assert_eq!(served.transactions, old.transactions);
            }
            assert_eq!(call(&state, &path, "GET", "/block?height=55").0, 200);
            assert_eq!(call(&state, &path, "GET", "/block?height=61").0, 404);
        }
    }

    #[test]
    fn the_mine_endpoint_follows_the_configuration() {
        fn post_mine(cfg: &config::NodeConfig) -> u16 {
            let access = RpcAccess::new(cfg);
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let (_, chain) = deep_fork_pair(0);
            let state = Arc::new(Mutex::new(NodeState {
                chain,
                pool: Vec::new(),
                journal: None,
                events: Default::default(),
                view: None,
            }));
            std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let _ = handle_http(stream, state, Path::new(""), &access);
            });
            httpc::request(
                &addr,
                "POST",
                &format!("/mine?address={}", "ab".repeat(32)),
                None,
                Duration::from_secs(20),
            )
            .unwrap()
            .status
        }
        let enabled = devnet_config(Path::new("."), &[]);
        let disabled = devnet_config(Path::new("."), &[("ENABLE_MINE_ENDPOINT", "0")]);
        assert!(enabled.enable_mine_endpoint && !disabled.enable_mine_endpoint);
        assert_eq!(post_mine(&disabled), 404);
        assert_eq!(post_mine(&enabled), 200);
    }

    #[test]
    fn state_proof_endpoint_payload_verifies_for_present_and_absent_accounts() {
        use weyachain::state::StateProof;
        let (_, chain) = deep_fork_pair(0);
        let root = chain.tip().unwrap().header.state_root;
        let parse = |value: &serde_json::Value| -> [u8; 32] {
            hex::decode(value.as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap()
        };
        for (address, exists) in [([1u8; 32], true), ([0x55; 32], false)] {
            let json = state_proof_json(&chain, &address);
            assert_eq!(json["exists"], exists);
            assert_eq!(json["state_root"], hex::encode(root));
            assert_eq!(
                json["tip_hash"],
                hex::encode(chain.tip().unwrap().header.hash())
            );
            let header: BlockHeader = serde_json::from_value(json["header"].clone()).unwrap();
            assert_eq!(header.state_root, root);
            let proof = StateProof {
                siblings: json["proof"]["siblings"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(parse)
                    .collect(),
                leaf: (!json["proof"]["leaf"].is_null()).then(|| {
                    let leaf = &json["proof"]["leaf"];
                    (
                        parse(&leaf["key"]),
                        hex::decode(leaf["value"].as_str().unwrap())
                            .unwrap()
                            .try_into()
                            .unwrap(),
                    )
                }),
            };
            let verified = proof.verify(&root, &address).unwrap();
            assert_eq!(verified.is_some(), exists);
            if exists {
                assert_eq!(json["balance"], "10");
            }
        }
    }

    #[test]
    fn install_candidate_ignores_chains_with_less_work_and_other_networks() {
        let (local, remote) = deep_fork_pair(0);
        let state = Mutex::new(NodeState {
            chain: remote.clone(),
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        });
        assert!(!p2p::install_candidate(&state, Path::new(""), local).unwrap());
        let mut other = remote;
        other.chain_id = "someone-else".into();
        assert!(p2p::install_candidate(&state, Path::new(""), other).is_err());
    }

    /// Status of one operator request to a node with this configuration.
    fn peers_status(cfg: &config::NodeConfig, authorization: &str) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let access = RpcAccess::new(cfg);
        let state = Arc::new(Mutex::new(NodeState {
            chain: deep_fork_pair(0).1,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = handle_http(stream, state, Path::new(""), &access);
        });
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(stream, "GET /peers HTTP/1.1\r\n{authorization}\r\n").unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        server.join().unwrap();
        text.split_whitespace().nth(1).unwrap().parse().unwrap()
    }

    #[test]
    fn operator_routes_need_the_token() {
        let token = "k".repeat(32);
        let cfg = devnet_config(Path::new("."), &[("OPERATOR_TOKEN", &token)]);
        assert_eq!(peers_status(&cfg, ""), 401);
        assert_eq!(peers_status(&cfg, "Authorization: Bearer nope\r\n"), 401);
        let right = format!("Authorization: Bearer {token}\r\n");
        assert_eq!(peers_status(&cfg, &right), 200);
        assert_eq!(peers_status(&devnet_config(Path::new("."), &[]), ""), 200);
    }

    #[test]
    fn a_taken_port_is_named_with_the_option_that_changes_it() {
        let taken = TcpListener::bind("127.0.0.1:0").unwrap();
        let address = taken.local_addr().unwrap();
        let error = TcpListener::bind(address).unwrap_err();
        let message = cannot_listen(address, "--p2p-bind", &error);
        let start = format!("port {} is already in use", address.port());
        assert!(message.starts_with(&start), "{message}");
        assert!(message.contains("--p2p-bind HOST:PORT"), "{message}");
    }

    #[test]
    fn testnet_without_token_refuses_operator_routes() {
        let env = |name: &str| (name == "CHAIN_DATA").then(|| "chain.json".to_owned());
        let cfg = config::resolve(None, &env, &[]).unwrap();
        assert_eq!(cfg.network, config::Network::Testnet);
        assert_eq!(peers_status(&cfg, ""), 403);
    }

    #[test]
    fn a_block_larger_than_64_kib_is_accepted() {
        let funded: Vec<_> = (1..=180u8).map(|n| Keypair::from_seed([n; 32])).collect();
        let funds = funded.iter().map(|key| (key.address(), 10)).collect();
        let version = weyachain::PROTOCOL_VERSION;
        let params = weyachain::chain::ChainParams {
            max_block_transactions: 1000,
            ..TEST_PARAMS
        };
        let genesis = weyachain::chain::genesis_block(0, funds, &test_coin(), params).unwrap();
        let chain =
            Chain::new_with_coin("big".into(), version, genesis, test_coin(), params).unwrap();
        let txs = funded
            .iter()
            .map(|key| Transaction::transfer("big", version, key, [200; 32], 1, 0, 0))
            .collect();
        let block = make_block(&chain, [1; 32], txs).unwrap();
        let body = serde_json::to_vec(&block).unwrap();
        assert!(body.len() > http::MAX_BODY_BYTES, "{}", body.len());
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let path = store::tests::temp_db("big-block").with_extension("json");
        let (status, reply) = call_with_body(&state, &path, "POST", "/blocks", Some(&body));
        assert_eq!(status, 200, "{reply}");
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 1);
    }

    #[test]
    fn between_reports_block_reorg_and_nothing() {
        let (short, long) = deep_fork_pair(2);
        let tip = |chain: &Chain| {
            let entry = chain.tip_entry().unwrap();
            (entry.header.index, hex::encode(entry.hash))
        };
        assert_eq!(events::between(&long, &long), None);
        let mut longer = long.clone();
        let block = make_block(&longer, [3; 32], Vec::new()).unwrap();
        longer.add_block(block).unwrap();
        let (height, hash) = tip(&longer);
        assert_eq!(
            events::between(&long, &longer),
            Some(events::Event::Block { height, hash })
        );
        let depth = short.reorg_depth_to(&long);
        assert!(depth > 0, "the pair forks");
        let (height, hash) = tip(&long);
        assert_eq!(
            events::between(&short, &long),
            Some(events::Event::Reorg {
                fork_height: short.height().unwrap() - depth,
                depth,
                height,
                hash
            })
        );
    }

    #[test]
    fn stream_starts_with_current_tip() {
        let (_, chain) = deep_fork_pair(0);
        let tip = hex::encode(chain.tip_entry().unwrap().hash);
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let shared = Arc::clone(&state);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let (stream, state) = (stream.unwrap(), Arc::clone(&shared));
                std::thread::spawn(move || {
                    let _ = handle_http(stream, state, Path::new(""), &RpcAccess::open());
                });
            }
        });
        let mut stream = TcpStream::connect(addr).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(stream, "GET /events HTTP/1.1\r\n\r\n").unwrap();
        let mut lines = std::io::BufRead::lines(std::io::BufReader::new(stream));
        let mut next = || {
            lines
                .by_ref()
                .map(Result::unwrap)
                .find(|l| l.starts_with("data:"))
        };
        assert!(next().unwrap().contains(&tip));
        let mine = format!("/mine?address={}", "ab".repeat(32));
        let mined = httpc::request(
            &addr.to_string(),
            "POST",
            &mine,
            None,
            Duration::from_secs(20),
        );
        assert_eq!(mined.unwrap().status, 200);
        let tip = hex::encode(state.lock().unwrap().chain.tip_entry().unwrap().hash);
        assert!(next().unwrap().contains(&tip), "a mined block is announced");
    }

    #[test]
    fn node_metrics_report_height_peers_and_pool() {
        let (short, long) = deep_fork_pair(0);
        let state = NodeState {
            chain: long.clone(),
            pool: vec![Transaction::transfer(
                "deep",
                weyachain::PROTOCOL_VERSION,
                &Keypair::from_seed([1; 32]),
                [2; 32],
                1,
                0,
                0,
            )],
            journal: None,
            events: Default::default(),
            view: None,
        };
        let text = metrics::node(&state, 2, 5, Some(70));
        let has = |line: &str| assert!(text.lines().any(|l| l == line), "{line}\n{text}");
        let tip = long.tip_entry().unwrap();
        has(&format!("weya_height {}", tip.header.index));
        has(&format!(
            "weya_tip_timestamp_seconds {}",
            tip.header.timestamp
        ));
        has("weya_peers{direction=\"inbound\"} 2");
        has("weya_peers{direction=\"outbound\"} 5");
        has("weya_pool_transactions 1");
        has("weya_reorgs_total 0");
        has("weya_sync_target_height 70");
        state
            .events
            .publish(events::between(&short, &long).unwrap());
        let text = metrics::node(&state, 0, 0, None);
        let depth = short.reorg_depth_to(&long);
        assert!(text.contains("\nweya_reorgs_total 1\n"));
        assert!(text.contains(&format!("\nweya_last_reorg_depth {depth}\n")));
    }

    #[test]
    fn healthcheck_succeeds_only_on_200() {
        let answer = |status: u16| {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap();
            std::thread::spawn(move || {
                let (mut stream, _) = listener.accept().unwrap();
                let _ = http::read_request(&mut stream, http::REQUEST_DEADLINE);
                let _ = http::write_response(&mut stream, status, "text/plain", b"", "");
            });
            command_healthcheck(&[format!("{addr}/health")])
        };
        assert!(answer(200).is_ok());
        assert!(answer(502).unwrap_err().to_string().contains("502"));
        assert!(command_healthcheck(&["127.0.0.1:1".into()]).is_err());
    }

    #[test]
    fn a_running_node_can_undo_as_much_as_a_restarted_one() {
        let params = weyachain::chain::ChainParams {
            max_reorg_depth: 10,
            ..TEST_PARAMS
        };
        let genesis = make_genesis(0, vec![([1; 32], 10)], &test_coin(), params).unwrap();
        let version = weyachain::PROTOCOL_VERSION;
        let mut chain =
            Chain::new_with_coin("window".into(), version, genesis, test_coin(), params).unwrap();
        for _ in 0..50 {
            let block = make_block(&chain, [1; 32], Vec::new()).unwrap();
            chain.add_block(block).unwrap();
        }
        let path = store::tests::temp_db("window").with_extension("json");
        save_chain(&mut chain, &path).unwrap();
        // shorter chains with more work may lower the tip again and again
        for height in [40, 30, 20] {
            chain = chain.rewound(height).unwrap();
            save_chain(&mut chain, &path).unwrap();
        }
        let restarted = load_chain_read_only(&path, store::VerifyMode::Normal).unwrap();
        assert_eq!(chain.bodies_in_memory(), restarted.bodies_in_memory());
        assert!(chain.rewound(10).is_ok());
    }

    #[test]
    fn cached_answers_follow_the_pool_and_the_chain() {
        let alice = Keypair::from_seed([53; 32]);
        let version = weyachain::PROTOCOL_VERSION;
        let genesis = genesis_block(0, vec![(alice.address(), 10)]).unwrap();
        let state = Arc::new(Mutex::new(NodeState {
            chain: new_chain("view".into(), version, genesis).unwrap(),
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let path = Path::new("");
        let job = format!("/mining-job?address={}", "ab".repeat(32));
        let list = "transactions";
        let count = |target: &str, key: &str| {
            let (status, body) = call(&state, path, "GET", target);
            assert_eq!(status, 200);
            body[key].as_array().unwrap().len()
        };
        assert_eq!((count(&job, list), count("/pending", list)), (1, 0));
        let tx = Transaction::transfer("view", version, &alice, [9; 32], 5, 0, 0);
        let status = format!("/transaction?hash={}", hex::encode(tx.hash()));
        assert_eq!(call(&state, path, "GET", &status).0, 404);
        let body = serde_json::to_vec(&tx).unwrap();
        assert_eq!(
            call_with_body(&state, path, "POST", "/transactions", Some(&body)).0,
            202
        );
        assert_eq!((count(&job, list), count("/pending", list)), (2, 1));
        assert_eq!(call(&state, path, "GET", &status).1["status"], "pending");
        let mine = format!("/mine?address={}", "ab".repeat(32));
        assert_eq!(call(&state, path, "POST", &mine).0, 200);
        assert_eq!((count(&job, list), count("/pending", list)), (1, 0));
    }

    #[test]
    fn pending_is_paged_and_the_next_nonce_counts_it() {
        let keys = [61, 62, 63].map(|seed| Keypair::from_seed([seed; 32]));
        let version = weyachain::PROTOCOL_VERSION;
        let funds = keys.iter().map(|key| (key.address(), 1000)).collect();
        let genesis = genesis_block(0, funds).unwrap();
        let mut chain = new_chain("page".into(), version, genesis).unwrap();
        let transfer =
            |key, nonce| Transaction::transfer("page", version, key, [9; 32], 1, 0, nonce);
        let block = make_block(&chain, [1; 32], vec![transfer(&keys[0], 0)]).unwrap();
        chain.add_block(block).unwrap();
        let pool: Vec<_> = (1..=100)
            .map(|nonce| transfer(&keys[0], nonce))
            .chain((0..100).map(|nonce| transfer(&keys[1], nonce)))
            .collect();
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: pool.clone(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let get = |target: &str| call(&state, Path::new(""), "GET", target);
        let mut seen = Vec::new();
        let mut target = "/pending".to_owned();
        for more in [true, false] {
            let (status, page) = get(&target);
            assert_eq!(status, 200);
            let list: Vec<Transaction> =
                serde_json::from_value(page["transactions"].clone()).unwrap();
            assert_eq!(list.len(), 100);
            seen.extend(list);
            assert_eq!(
                page["next"].is_string(),
                more,
                "a full last page has no next"
            );
            target = format!("/pending?after={}", page["next"].as_str().unwrap_or(""));
        }
        assert_eq!(seen, pool);
        assert_eq!(get("/pending?after=xyz").0, 400);
        assert_eq!(get(&format!("/pending?after={}", "ab".repeat(32))).0, 410);

        for (key, nonce, next) in [(0, 1, 101), (1, 0, 100), (2, 0, 0)] {
            let address = hex::encode(keys[key].address());
            let reply = get(&format!("/nonce?address={address}")).1;
            assert_eq!(
                (&reply["nonce"], &reply["next_nonce"]),
                (&nonce.into(), &next.into())
            );
        }
    }
}
