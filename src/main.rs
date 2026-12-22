use std::collections::HashMap;
use std::env;
#[cfg(unix)]
use std::fs::File;
use std::fs::{self, OpenOptions};
use std::io::{Read, Write};
use weyachain::block::{BlockHeader, current_timestamp, mine_block};
use weyachain::chain::ChainError;
use weyachain::{Address, Chain, Keypair, Transaction, TransferTx};
mod config;
mod dbcmd;
mod gateway;
mod httpc;
mod miner;
mod p2p;
mod store;

use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let mut args = env::args().skip(1);
    let command = args.next().unwrap_or_else(|| {
        let path = env::var("CHAIN_DATA").unwrap_or_else(|_| "/data/chain.json".to_owned());
        if Path::new(&path).exists() {
            "status".to_owned()
        } else {
            "init".to_owned()
        }
    });
    let rest: Vec<String> = args.collect();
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
        "init" => command_init(&rest)?,
        "status" => command_status(&rest)?,
        "mine" => command_mine(&rest)?,
        "transfer" => command_transfer(&rest)?,
        "validate" => command_validate(&rest)?,
        "serve" | "node" => command_serve(&rest)?,
        "db" => dbcmd::run(&rest)?,
        "gateway" => gateway::run(&rest)?,
        "miner" => miner::run(&rest)?,
        other => {
            return Err(format!("unknown command '{other}'; run 'weyachain-node help'").into());
        }
    }
    Ok(())
}

/// Whether `POST /mine` is served (devnet tool; off by default on testnet and mainnet).
static MINE_ENDPOINT: AtomicBool = AtomicBool::new(true);
/// Coinbase address used by `/mine` and `/mining-job` when the request names none.
static DEFAULT_MINER: std::sync::OnceLock<String> = std::sync::OnceLock::new();

fn apply_config(cfg: &config::NodeConfig) {
    MINE_ENDPOINT.store(cfg.enable_mine_endpoint, Ordering::SeqCst);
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
    counting::LIVE.load(Ordering::Relaxed)
}

#[derive(Clone)]
struct NodeState {
    chain: Chain,
    pool: Vec<Transaction>,
    pool_path: Option<PathBuf>,
}

const MAX_HTTP_REQUEST_BYTES: usize = 64 * 1024;
const MAX_PENDING_TRANSACTIONS: usize = 10_000;

fn command_serve(args: &[String]) -> Result<(), Box<dyn std::error::Error>> {
    let cfg = config::load(args)?;
    apply_config(&cfg);
    let path = cfg.chain_data.clone();
    let pool_path = pending_path(&path);
    let mut chain = load_or_initialize_chain(&cfg)?;
    println!(
        "Network {} (chain {}), history mode {}",
        cfg.network.name(),
        chain.chain_id,
        cfg.pruning.name()
    );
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
    let pool = load_pending_pool(&pool_path, &chain)?;
    let state = Arc::new(Mutex::new(NodeState {
        chain,
        pool,
        pool_path: Some(pool_path),
    }));
    let identity = load_or_create_node_key(&node_key_path(&path))?;
    let mut net_config = p2p::NetConfig::new(cfg.p2p_bind);
    net_config.advertise = cfg.p2p_advertise.clone();
    net_config.seeds.extend(cfg.seeds.iter().cloned());
    net_config.max_inbound = cfg.max_inbound.unwrap_or(net_config.max_inbound);
    net_config.max_outbound = cfg.max_outbound.unwrap_or(net_config.max_outbound);
    net_config.max_per_subnet = cfg.max_per_subnet.unwrap_or(net_config.max_per_subnet);
    net_config.addrbook_path = Some(peers_path(&path));
    let net = p2p::Net::start(net_config, identity, Arc::clone(&state), path.clone())?;
    println!(
        "P2P listening on {} (node id {})",
        net.local_addr,
        hex::encode(net.id)
    );
    p2p::install_global(net);
    let address = cfg.rpc_bind;
    if !address.ip().is_loopback() && !cfg.allow_remote_api {
        return Err(
            "refusing non-loopback bind; set ALLOW_REMOTE_API=1 to explicitly allow it".into(),
        );
    }
    let listener = TcpListener::bind(address)?;
    println!("HTTP API listening on http://{address}");
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let state = Arc::clone(&state);
                let path = path.clone();
                std::thread::spawn(move || {
                    let _ = handle_http(stream, state, &path);
                });
            }
            Err(error) => eprintln!("accept failed: {error}"),
        }
    }
    Ok(())
}

fn node_key_path(chain_path: &Path) -> PathBuf {
    let mut name = chain_path.as_os_str().to_owned();
    name.push(".nodekey");
    PathBuf::from(name)
}

fn peers_path(chain_path: &Path) -> PathBuf {
    let mut name = chain_path.as_os_str().to_owned();
    name.push(".peers.json");
    PathBuf::from(name)
}

/// The node's network identity: a random Ed25519 seed kept in the data directory.
fn load_or_create_node_key(path: &Path) -> Result<Keypair, Box<dyn std::error::Error>> {
    if let Ok(text) = fs::read_to_string(path) {
        let seed = parse_seed(text.trim())?;
        return Ok(Keypair::from_seed(seed));
    }
    let seed: [u8; 32] = rand::random();
    fs::write(path, hex::encode(seed))?;
    Ok(Keypair::from_seed(seed))
}

fn handle_http(
    mut stream: TcpStream,
    state: Arc<Mutex<NodeState>>,
    path: &Path,
) -> std::io::Result<()> {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let mut request = Vec::new();
    let mut chunk = [0u8; 4096];
    let mut expected_length = None;
    let mut headers_parsed = false;
    loop {
        let count = match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => count,
            Err(_) => break,
        };
        request.extend_from_slice(&chunk[..count]);
        if request.len() > MAX_HTTP_REQUEST_BYTES {
            return respond(
                &mut stream,
                413,
                "application/json",
                br#"{"error":"request too large"}"#,
            );
        }
        if !headers_parsed && request.windows(4).any(|window| window == b"\r\n\r\n") {
            headers_parsed = true;
            let header_end = request
                .windows(4)
                .position(|window| window == b"\r\n\r\n")
                .unwrap()
                + 4;
            let headers = String::from_utf8_lossy(&request[..header_end]);
            let content_length = headers
                .lines()
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            expected_length = Some(header_end + content_length);
            if header_end + content_length > MAX_HTTP_REQUEST_BYTES {
                return respond(
                    &mut stream,
                    413,
                    "application/json",
                    br#"{"error":"request too large"}"#,
                );
            }
            if request.len() >= header_end + content_length {
                break;
            }
        }
    }
    let separator = match request.windows(4).position(|window| window == b"\r\n\r\n") {
        Some(pos) => pos,
        None => {
            return respond(
                &mut stream,
                400,
                "application/json",
                br#"{"error":"malformed HTTP request"}"#,
            );
        }
    };
    let header_text = String::from_utf8_lossy(&request[..separator]);
    let mut first = header_text.lines().next().unwrap_or("").split_whitespace();
    let method = first.next().unwrap_or("");
    let target = first.next().unwrap_or("/");
    let (route, query) = target.split_once('?').unwrap_or((target, ""));
    let body_start = separator + 4;
    let body_end = expected_length.unwrap_or(request.len()).min(request.len());
    let body = &request[body_start..body_end];
    let response = match (method, route) {
        ("GET", "/health") => json_response(200, &serde_json::json!({"ok": true})),
        ("GET", "/status") => {
            let guard = state.lock().unwrap();
            json_response(
                200,
                &serde_json::json!({"chain_id": guard.chain.chain_id, "protocol_version": guard.chain.protocol_version, "height": guard.chain.height().unwrap_or(0), "tip_hash": hex::encode(guard.chain.tip().map(|b| b.header.hash()).unwrap_or([0;32])), "state_root": hex::encode(guard.chain.state_root()), "pending_transactions": guard.pool.len(), "coin": guard.chain.coin, "block_reward": guard.chain.params.block_reward, "min_fee": guard.chain.params.min_fee, "target_block_time": guard.chain.params.target_block_time, "coinbase_maturity": guard.chain.params.coinbase_maturity}),
            )
        }
        ("GET", "/block") => {
            let values = query_values(query);
            match values.get("height").and_then(|s| s.parse::<u64>().ok()) {
                Some(height) => {
                    let guard = state.lock().unwrap();
                    if guard.chain.header(height).is_none() {
                        json_response(404, &serde_json::json!({"error":"block not found"}))
                    } else {
                        match stored_block(&guard.chain, path, height) {
                            Ok(Some(block)) => {
                                json_response(200, &serde_json::to_value(&block).unwrap())
                            }
                            Ok(None) => json_response(
                                410,
                                &serde_json::json!({"error":"block body was pruned on this node"}),
                            ),
                            Err(error) => json_response(500, &serde_json::json!({"error":error})),
                        }
                    }
                }
                None => json_response(
                    400,
                    &serde_json::json!({"error":"height query parameter is required"}),
                ),
            }
        }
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
                        json_response(
                            200,
                            &serde_json::json!({"address": hex::encode(address), "nonce": guard.chain.nonce(&address)}),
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
            let guard = state.lock().unwrap();
            json_response(200, &serde_json::to_value(&guard.pool).unwrap())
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
            let guard = state.lock().unwrap();
            let transactions = valid_pool_prefix(&guard);
            match make_block_template(&guard.chain, miner, transactions) {
                Ok(block) => json_response(
                    200,
                    &serde_json::json!({"header":block.header,"transactions":block.transactions,"chain_id":guard.chain.chain_id,"protocol_version":guard.chain.protocol_version}),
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
                            let included: Vec<_> =
                                block.transactions.iter().map(|tx| tx.hash()).collect();
                            guard.pool.retain(|tx| !included.contains(&tx.hash()));
                            guard.chain = candidate;
                            p2p::announce_block(&block);
                            if let Err(error) = persist_pool_if_enabled(&guard) {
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
                            match save_chain(&mut guard.chain, path) {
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
                        let included: Vec<_> =
                            block.transactions.iter().map(|tx| tx.hash()).collect();
                        match guard.chain.validate_block_pow_candidate(&block) {
                            Err(error) => {
                                json_response(400, &serde_json::json!({"error":error.to_string()}))
                            }
                            Ok(()) => {
                                guard
                                    .chain
                                    .add_block(block.clone())
                                    .expect("candidate validated immediately before commit");
                                p2p::announce_block(&block);
                                guard.pool.retain(|tx| !included.contains(&tx.hash()));
                                if let Err(error) = persist_pool_if_enabled(&guard) {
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
                                match save_chain(&mut guard.chain, path) {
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
                    if guard.pool.len() >= MAX_PENDING_TRANSACTIONS {
                        json_response(
                            429,
                            &serde_json::json!({"error":"pending transaction pool is full"}),
                        )
                    } else if guard
                        .pool
                        .iter()
                        .any(|existing| existing.hash() == tx.hash())
                    {
                        json_response(
                            409,
                            &serde_json::json!({"error":"transaction already pending"}),
                        )
                    } else {
                        match validate_pending(&guard, &tx) {
                            Ok(()) => {
                                let hash = hex::encode(tx.hash());
                                let tx_for_gossip = tx.clone();
                                guard.pool.push(tx);
                                if let Err(error) = persist_pool_if_enabled(&guard) {
                                    guard.pool.pop();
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
                                drop(guard);
                                p2p::announce_tx(&tx_for_gossip);
                                json_response(
                                    202,
                                    &serde_json::json!({"accepted":true,"hash":hash}),
                                )
                            }
                            Err(error) => {
                                json_response(400, &serde_json::json!({"error":error.to_string()}))
                            }
                        }
                    }
                }
            }
        }
        ("POST", "/mine") if !MINE_ENDPOINT.load(Ordering::SeqCst) => {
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
            let pool = valid_pool_prefix(&guard);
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
                        let confirmed: Vec<_> = pool.iter().map(Transaction::hash).collect();
                        guard.pool.retain(|tx| !confirmed.contains(&tx.hash()));
                        if let Err(error) = persist_pool_if_enabled(&guard) {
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
                        match save_chain(&mut guard.chain, path) {
                            Ok(()) => json_response(
                                200,
                                &serde_json::json!({"height":guard.chain.height().unwrap_or(0),"tip_hash":hex::encode(guard.chain.tip().unwrap().header.hash()),"confirmed_transactions":pool.len()}),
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
        ("GET", "/peers") => json_response(200, &p2p::peer_summaries()),
        ("OPTIONS", _) => (204, "application/json".to_owned(), Vec::new()),
        ("GET", _) | ("POST", _) => {
            json_response(404, &serde_json::json!({"error":"route not found"}))
        }
        _ => json_response(405, &serde_json::json!({"error":"method not allowed"})),
    };
    respond(&mut stream, response.0, &response.1, &response.2)
}

fn pending_path(chain_path: &Path) -> PathBuf {
    let mut name = chain_path.as_os_str().to_owned();
    name.push(".pending.json");
    PathBuf::from(name)
}

fn load_pending_pool(
    path: &Path,
    chain: &Chain,
) -> Result<Vec<Transaction>, Box<dyn std::error::Error>> {
    if !path.exists() {
        return Ok(Vec::new());
    }
    let transactions: Vec<Transaction> = serde_json::from_slice(&fs::read(path)?)?;
    let mut state = NodeState {
        chain: chain.clone(),
        pool: Vec::new(),
        pool_path: None,
    };
    for tx in transactions.into_iter().take(MAX_PENDING_TRANSACTIONS) {
        if !state.pool.iter().any(|current| current.hash() == tx.hash())
            && validate_pending(&state, &tx).is_ok()
        {
            state.pool.push(tx);
        }
    }
    if state.pool.len() < serde_json::from_slice::<Vec<Transaction>>(&fs::read(path)?)?.len() {
        save_pending_pool(&state.pool, path)?;
    }
    Ok(state.pool)
}

fn save_pending_pool(pool: &[Transaction], path: &Path) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent)?;
    }
    let temp_path = temporary_path(path);
    let result = (|| -> Result<(), Box<dyn std::error::Error>> {
        let mut file = OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&temp_path)?;
        file.write_all(&serde_json::to_vec(pool)?)?;
        file.sync_all()?;
        drop(file);
        replace_file(&temp_path, path)?;
        sync_parent_directory(path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp_path);
    }
    result
}

fn persist_pool_if_enabled(state: &NodeState) -> Result<(), Box<dyn std::error::Error>> {
    if let Some(path) = &state.pool_path {
        save_pending_pool(&state.pool, path)?;
    }
    Ok(())
}

fn validate_pending(state: &NodeState, tx: &Transaction) -> Result<(), ChainError> {
    let Some(tx) = tx.as_transfer() else {
        return Err(ChainError::UnexpectedTransactionKind);
    };
    if !tx.verify_signature() {
        return Err(ChainError::InvalidSignature);
    }
    if tx.chain_id != state.chain.chain_id {
        return Err(ChainError::WrongChainId);
    }
    if tx.protocol_version != state.chain.protocol_version {
        return Err(ChainError::UnsupportedProtocolVersion);
    }
    if tx.fee < state.chain.params.min_fee {
        return Err(ChainError::FeeTooLow);
    }
    if tx.amount == 0 {
        return Err(ChainError::ZeroAmount);
    }
    let sender = tx.from;
    let pending_sender: Vec<_> = state
        .pool
        .iter()
        .filter_map(Transaction::as_transfer)
        .filter(|pending| pending.from == sender)
        .collect();
    let sender_transactions: Vec<&TransferTx> = pending_sender
        .iter()
        .copied()
        .chain(std::iter::once(tx))
        .collect();
    let base_nonce = state.chain.nonce(&sender);
    let mut ordered = sender_transactions;
    ordered.sort_by_key(|pending| pending.nonce);
    for (offset, pending) in ordered.iter().enumerate() {
        if pending.nonce
            != base_nonce
                .checked_add(offset as u64)
                .ok_or(ChainError::ArithmeticOverflow)?
        {
            return Err(ChainError::BadNonce);
        }
    }
    // Pending spending reserves amount + fee of every queued transfer of the sender.
    let already_pending = pending_sender.iter().try_fold(0u64, |sum, pending| {
        sum.checked_add(pending.amount)
            .and_then(|value| value.checked_add(pending.fee))
            .ok_or(ChainError::ArithmeticOverflow)
    })?;
    let committed = state.chain.balance(&sender);
    if already_pending
        .checked_add(tx.amount)
        .and_then(|value| value.checked_add(tx.fee))
        .ok_or(ChainError::ArithmeticOverflow)?
        > committed
    {
        return Err(ChainError::InsufficientFunds);
    }
    let recipient = state.chain.balance(&tx.to);
    let pending_received = state
        .pool
        .iter()
        .filter_map(Transaction::as_transfer)
        .filter(|pending| pending.to == tx.to)
        .try_fold(0u64, |sum, pending| {
            sum.checked_add(pending.amount)
                .ok_or(ChainError::ArithmeticOverflow)
        })?;
    recipient
        .checked_add(pending_received)
        .and_then(|value| value.checked_add(tx.amount))
        .ok_or(ChainError::ArithmeticOverflow)?;
    Ok(())
}

fn valid_pool_prefix(state: &NodeState) -> Vec<Transaction> {
    let mut transactions = Vec::new();
    let mut remaining: Vec<TransferTx> = state
        .pool
        .iter()
        .filter_map(|tx| tx.as_transfer().cloned())
        .collect();
    let mut balances: HashMap<Address, u64> = HashMap::new();
    let mut nonces: HashMap<Address, u64> = HashMap::new();
    loop {
        // Among transfers whose nonce is next for their sender, take the highest fee first
        // (ties keep pool order), so a sender's transfers still go out in nonce order.
        let position = remaining
            .iter()
            .enumerate()
            .filter(|(_, tx)| {
                tx.nonce == *nonces.get(&tx.from).unwrap_or(&state.chain.nonce(&tx.from))
            })
            .max_by_key(|(index, tx)| (tx.fee, std::cmp::Reverse(*index)))
            .map(|(index, _)| index);
        let Some(position) = position else {
            break;
        };
        let tx = remaining.remove(position);
        if !tx.verify_signature()
            || tx.chain_id != state.chain.chain_id
            || tx.protocol_version != state.chain.protocol_version
            || tx.fee < state.chain.params.min_fee
            || tx.amount == 0
        {
            break;
        }
        let sender_balance = *balances
            .entry(tx.from)
            .or_insert_with(|| state.chain.balance(&tx.from));
        let recipient_balance = *balances
            .entry(tx.to)
            .or_insert_with(|| state.chain.balance(&tx.to));
        let Some(sender_after) = tx
            .amount
            .checked_add(tx.fee)
            .and_then(|total| sender_balance.checked_sub(total))
        else {
            break;
        };
        let Some(recipient_after) = recipient_balance.checked_add(tx.amount) else {
            break;
        };
        balances.insert(tx.from, sender_after);
        balances.insert(tx.to, recipient_after);
        nonces.insert(tx.from, tx.nonce.saturating_add(1));
        transactions.push(Transaction::Transfer(tx));
    }
    transactions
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
    // Leave room for the coinbase within max_block_transactions.
    let mut transactions = transactions;
    transactions.truncate(chain.params.max_block_transactions.saturating_sub(1) as usize);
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

fn json_response(status: u16, value: &serde_json::Value) -> (u16, String, Vec<u8>) {
    (
        status,
        "application/json".to_owned(),
        serde_json::to_vec(value).unwrap_or_else(|_| b"{}".to_vec()),
    )
}

fn respond(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
) -> std::io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        409 => "Conflict",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        _ => "Internal Server Error",
    };
    write!(
        stream,
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\n\r\n",
        body.len()
    )?;
    stream.write_all(body)?;
    stream.flush()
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
    store::shared(path)?.save(chain)?;
    chain.release_saved_bodies();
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

fn replace_file(temp_path: &Path, path: &Path) -> std::io::Result<()> {
    if path.exists() {
        let backup_path = path.with_extension(format!(
            "{}-backup",
            path.extension().and_then(|e| e.to_str()).unwrap_or("data")
        ));
        if backup_path.exists() {
            fs::remove_file(&backup_path)?;
        }
        fs::rename(path, &backup_path)?;
        match fs::rename(temp_path, path) {
            Ok(()) => {
                let _ = fs::remove_file(backup_path);
                Ok(())
            }
            Err(error) => {
                let _ = fs::rename(backup_path, path);
                Err(error)
            }
        }
    } else {
        fs::rename(temp_path, path)
    }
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
Commands:\n\
  node | serve   run the node (chain, P2P, RPC)\n\
  gateway        public API gateway in front of a node\n\
  miner          standalone miner that talks to a node over RPC\n\
  init           create the chain from the network genesis\n\
  status         print chain status (works while a node runs)\n\
  validate       replay the whole chain and compare with the stored state\n\
  mine --to HEX  mine one block offline\n\
  transfer --to HEX --amount UNITS --seed 64_HEX [--from HEX]\n\
  db <info|verify|prune|migrate|import-json|backup>   database tools\n\
\n\
Common options: --data PATH, --config FILE, --network devnet|testnet|mainnet,\n\
--bind HOST:PORT (RPC), --p2p-bind HOST:PORT, --pruning archive|full|pruned.\n\
Settings may also come from environment variables or a JSON config file; see docs/DEVNET.md."
    );
}

#[cfg(test)]
mod api_tests {
    use super::*;
    use weyachain::chain::{CoinMetadata, genesis_block as make_genesis};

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
            pool_path: None,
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
        assert!(validate_pending(&state, &next).is_ok());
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
            validate_pending(&state, &overspend),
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
            validate_pending(&state, &skipped_nonce),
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
        save_pending_pool(std::slice::from_ref(&tx), &path).unwrap();
        assert_eq!(load_pending_pool(&path, &chain).unwrap(), vec![tx]);
        let empty_chain = new_chain(
            "pool-persist-empty".into(),
            weyachain::PROTOCOL_VERSION,
            genesis_block(0, vec![]).unwrap(),
        )
        .unwrap();
        assert!(load_pending_pool(&path, &empty_chain).unwrap().is_empty());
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
            pool_path: None,
        };
        assert_eq!(valid_pool_prefix(&state).len(), 1);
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
            pool_path: None,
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
        let order = valid_pool_prefix(&state);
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
            validate_pending(&state, &low),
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
        validate_pending(&state, &first).unwrap();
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
        validate_pending(&state, &fits).unwrap();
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
            validate_pending(&state, &too_much),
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
        let pool = valid_pool_prefix(&state);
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
            pool_path: None,
        });
        let error = p2p::install_candidate(&state, Path::new(""), remote.clone()).unwrap_err();
        assert!(error.contains("exceeds the limit"), "{error}");
        assert_eq!(state.lock().unwrap().chain.height().unwrap(), 2);

        let (local, remote) = deep_fork_pair(2);
        let state = Mutex::new(NodeState {
            chain: local,
            pool: Vec::new(),
            pool_path: None,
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
            pool_path: None,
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

    /// One request against the HTTP handler: status and JSON body.
    fn call(
        state: &Arc<Mutex<NodeState>>,
        path: &Path,
        method: &str,
        target: &str,
    ) -> (u16, serde_json::Value) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let (state, path) = (Arc::clone(state), path.to_owned());
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            let _ = handle_http(stream, state, &path);
        });
        let response =
            httpc::request(&addr, method, target, None, Duration::from_secs(20)).unwrap();
        server.join().unwrap();
        (
            response.status,
            serde_json::from_slice(&response.body).unwrap_or_default(),
        )
    }

    #[test]
    fn old_blocks_are_served_from_disk() {
        use store::tests::{grow, options, prune_chain, temp_db};
        let funded = Keypair::from_seed([38; 32]);
        for (name, pruning, expected) in [
            ("api-old-full", store::Pruning::Full, 200),
            (
                "api-old-pruned",
                store::Pruning::Pruned { keep_blocks: 17 },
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
                pool_path: None,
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
        fn post_mine() -> u16 {
            let listener = TcpListener::bind("127.0.0.1:0").unwrap();
            let addr = listener.local_addr().unwrap().to_string();
            let (_, chain) = deep_fork_pair(0);
            let state = Arc::new(Mutex::new(NodeState {
                chain,
                pool: Vec::new(),
                pool_path: None,
            }));
            std::thread::spawn(move || {
                let (stream, _) = listener.accept().unwrap();
                let _ = handle_http(stream, state, Path::new(""));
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
        apply_config(&disabled);
        let off = post_mine();
        apply_config(&enabled);
        let on = post_mine();
        assert_eq!(off, 404);
        assert_eq!(on, 200);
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
            pool_path: None,
        });
        assert!(!p2p::install_candidate(&state, Path::new(""), local).unwrap());
        let mut other = remote;
        other.chain_id = "someone-else".into();
        assert!(p2p::install_candidate(&state, Path::new(""), other).is_err());
    }
}
