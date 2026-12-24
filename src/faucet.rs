//! The faucet: gives a few test coins to whoever has none. It mines them itself, talks to a node
//! over RPC like the miner and holds no chain data. The gateway is its only client and tells it
//! who asks.

mod ledger;

use crate::http::{self, error_body, write_response};
use crate::{config, httpc, miner, parse_address, parse_seed, temporary_path};
use ledger::{DAY, Ledger, Limits, Payout, network_of};
use serde_json::{Value, json};
use std::fs::{self, OpenOptions};
use std::io::{ErrorKind, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use weyachain::block::current_timestamp;
use weyachain::{Keypair, Transaction};

type R<T> = Result<T, Box<dyn std::error::Error>>;
/// Status and body of a response.
type Answer = (u16, Value);

const TIMEOUT: Duration = Duration::from_secs(5);
/// Pause between two looks at the chain while others mine.
const LOOK_AGAIN: Duration = Duration::from_secs(2);
/// Pause after a search that led to no block.
const BREATHER: Duration = Duration::from_millis(100);
/// Pause after an error.
const RECOVER: Duration = Duration::from_secs(5);
/// Block times without a block after which the faucet mines, whatever its stock is.
const PATIENCE: u64 = 4;
/// The node takes no more waiting transfers from one sender.
const MAX_WAITING: u64 = crate::pool::POOL_LIMITS.per_sender as u64;
const MAX_CONNECTIONS: usize = 128;

#[derive(Clone, Debug)]
pub struct FaucetConfig {
    pub listen: SocketAddr,
    pub rpc: String,
    pub data: PathBuf,
    /// Coins of one payout, in the smallest unit.
    pub amount: u64,
    pub limits: Limits,
}

impl FaucetConfig {
    /// The faucet mines until it has the payouts of one day.
    fn full_stock(&self) -> u64 {
        self.amount.saturating_mul(self.limits.per_day as u64)
    }
}

pub fn config_from(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> R<FaucetConfig> {
    const NAMES: [(&str, &str); 6] = [
        ("listen", "FAUCET_BIND"),
        ("rpc", "NODE_RPC"),
        ("data", "FAUCET_DATA"),
        ("amount", "FAUCET_AMOUNT"),
        ("per-network", "FAUCET_PER_NETWORK"),
        ("per-day", "FAUCET_PER_DAY"),
    ];
    config::check_known(args, &NAMES.map(|(flag, _)| flag))?;
    let pick = |flag: &str| {
        let (_, name) = NAMES.iter().find(|(known, _)| *known == flag)?;
        config::cli_value(args, flag)
            .map(str::to_owned)
            .or_else(|| env(name).filter(|value| !value.is_empty()))
    };
    let number = |flag: &str, default: u64| match pick(flag).map(|value| value.parse::<u64>()) {
        Some(Ok(value)) if value > 0 => Ok(value),
        Some(_) => Err(format!("--{flag} must be a whole number above zero")),
        None => Ok(default),
    };
    Ok(FaucetConfig {
        listen: pick("listen")
            .unwrap_or_else(|| "127.0.0.1:8086".to_owned())
            .parse()
            .map_err(|_| "the address of the faucet must be IP:PORT")?,
        rpc: match pick("rpc") {
            Some(address) => address,
            None => config::local_api(env)?,
        },
        data: match pick("data") {
            Some(folder) => PathBuf::from(folder),
            None => config::network_folder(env)?.join("faucet"),
        },
        amount: number("amount", 10_000_000)?,
        limits: Limits {
            per_network: number("per-network", 3)? as usize,
            per_day: number("per-day", 500)? as usize,
        },
    })
}

/// The faucet's key: made at the first start, never replaced.
fn load_or_create_key(path: &Path) -> R<Keypair> {
    match fs::read_to_string(path) {
        Ok(text) => {
            let seed = parse_seed(text.trim()).map_err(|_| {
                format!(
                    "{} is damaged. Restore it, or remove it to start with a new and empty faucet",
                    path.display()
                )
            })?;
            return Ok(Keypair::from_seed(seed));
        }
        Err(error) if error.kind() == ErrorKind::NotFound => {}
        Err(error) => return Err(format!("{}: {error}", path.display()).into()),
    }
    let seed: [u8; 32] = rand::random();
    let temp_path = temporary_path(path);
    let mut options = OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    std::os::unix::fs::OpenOptionsExt::mode(&mut options, 0o600);
    let mut file = options.open(&temp_path)?;
    file.write_all(hex::encode(seed).as_bytes())?;
    file.sync_all()?;
    drop(file);
    fs::rename(&temp_path, path)?;
    crate::sync_parent_directory(path)?;
    Ok(Keypair::from_seed(seed))
}

/// What the faucet needs to know about the network.
struct Network {
    chain_id: String,
    protocol_version: u32,
    height: u64,
    min_fee: u64,
    block_time: u64,
    /// The node is still downloading the chain.
    syncing: bool,
}

/// The faucet's account, in the smallest unit.
struct Funds {
    balance: u64,
    immature: u64,
    /// Taken by payouts that wait for a block.
    reserved: u64,
    waiting: u64,
    next_nonce: u64,
}

/// The newest block.
struct Tip {
    /// The faucet found it.
    own: bool,
    time: u64,
}

/// Decides when the faucet mines.
struct Mining {
    full_stock: u64,
    /// Nobody else mines, so the faucet keeps the network going.
    alone: bool,
}

impl Mining {
    /// The reason to mine now, if there is one.
    fn wanted(&mut self, own: bool, age: u64, stock: u64, patience: u64) -> Option<&'static str> {
        if !own {
            self.alone = false;
        }
        // It then goes on over its own blocks. Adding one only now and then would pull the
        // difficulty down, and the next miner would find dozens of blocks within seconds.
        self.alone |= age >= patience;
        if stock < self.full_stock {
            Some("filling up")
        } else {
            self.alone.then_some("nobody else does")
        }
    }
}

fn refused(status: u16, reason: &str) -> Answer {
    (status, json!({ "error": reason }))
}

fn no_node(error: Box<dyn std::error::Error>) -> Answer {
    eprintln!("faucet: {error}");
    refused(503, "The faucet cannot reach the network right now.")
}

pub struct Faucet {
    config: FaucetConfig,
    key: Keypair,
    address: String,
    /// Locked for a whole payout, so that there is one at a time.
    ledger: Mutex<Ledger>,
    /// Payouts sent since the start. Mining starts over with a block that contains the new one.
    sent: AtomicU64,
}

impl Faucet {
    pub fn open(config: FaucetConfig) -> R<Faucet> {
        fs::create_dir_all(&config.data)
            .map_err(|error| format!("{}: {error}", config.data.display()))?;
        let key = load_or_create_key(&config.data.join("faucet.key"))?;
        let payouts = config.data.join("payouts.jsonl");
        Ok(Faucet {
            address: hex::encode(key.address()),
            ledger: Mutex::new(Ledger::open(&payouts, config.limits, current_timestamp()?)?),
            key,
            config,
            sent: AtomicU64::new(0),
        })
    }

    /// Asks the node; an error means that there was no answer.
    fn ask(&self, method: &str, target: &str, body: Option<&[u8]>) -> R<(u16, Value)> {
        let response = httpc::request(&self.config.rpc, method, target, body, TIMEOUT)?;
        Ok((response.status, serde_json::from_slice(&response.body)?))
    }

    fn get(&self, target: &str) -> R<Value> {
        match self.ask("GET", target, None)? {
            (200, value) => Ok(value),
            (status, value) => Err(format!("{target}: the node answered {status}: {value}").into()),
        }
    }

    fn network(&self) -> R<Network> {
        let status = self.get("/status")?;
        let number = |name: &str| {
            status[name]
                .as_u64()
                .ok_or_else(|| format!("/status has no {name}"))
        };
        let chain_id = status["chain_id"]
            .as_str()
            .ok_or("/status has no chain_id")?;
        if chain_id.starts_with("weya-mainnet") {
            return Err(MAINNET.into());
        }
        Ok(Network {
            chain_id: chain_id.to_owned(),
            protocol_version: number("protocol_version")? as u32,
            height: number("height")?,
            min_fee: number("min_fee")?,
            block_time: number("target_block_time")?,
            syncing: !status["sync"].is_null(),
        })
    }

    fn funds(&self) -> R<Funds> {
        let account = self.get(&format!("/address?address={}", self.address))?;
        let number = |name: &str| {
            account[name]
                .as_u64()
                .ok_or_else(|| format!("/address has no {name}"))
        };
        let next_nonce = number("next_nonce")?;
        Ok(Funds {
            balance: number("balance")?,
            immature: number("immature")?,
            reserved: number("reserved")?,
            waiting: next_nonce.saturating_sub(number("nonce")?),
            next_nonce,
        })
    }

    fn tip(&self, network: &Network) -> R<Tip> {
        let page = self.get(&format!("/block?height={}&offset=0", network.height))?;
        let first = &page["transactions"][0];
        Ok(Tip {
            own: first["type"] == "coinbase" && first["to"] == self.address.as_str(),
            time: page["header"]["timestamp"]
                .as_u64()
                .ok_or("/block has no timestamp")?,
        })
    }

    /// The network, if the node has the whole chain.
    fn synced(&self) -> Result<Network, Answer> {
        let network = self.network().map_err(no_node)?;
        if network.syncing {
            let reason = "The faucet's node is still downloading the chain. Try again later.";
            return Err(refused(503, reason));
        }
        Ok(network)
    }

    /// The account, if it allows a payout.
    fn solvent(&self, network: &Network) -> Result<Funds, Answer> {
        let funds = self.funds().map_err(no_node)?;
        if funds.waiting >= MAX_WAITING {
            let reason = "Many payouts wait for the next block. Try again in a minute.";
            return Err(refused(503, reason));
        }
        let needed = self.config.amount.saturating_add(network.min_fee);
        if funds.balance.saturating_sub(funds.reserved) < needed {
            let reason = "The faucet is filling up. Try again later.";
            return Err(refused(503, reason));
        }
        Ok(funds)
    }

    /// `GET /faucet`
    fn describe(&self) -> Answer {
        let exhausted = {
            let now = current_timestamp().unwrap_or_default();
            self.ledger.lock().unwrap().exhausted(now)
        };
        let reason = match exhausted {
            Some(_) => Some(json!("The faucet has given away all coins of today.")),
            None => self
                .synced()
                .and_then(|network| self.solvent(&network))
                .err()
                .map(|(_, body)| body["error"].clone()),
        };
        let mut answer = json!({"amount": self.config.amount, "ready": reason.is_none()});
        if let Some(reason) = reason {
            answer["reason"] = reason;
        }
        (200, answer)
    }

    /// `POST /faucet`
    fn pay(&self, body: &[u8], client: IpAddr) -> Answer {
        let request: Value = serde_json::from_slice(body).unwrap_or_default();
        let Some(to) = request["address"]
            .as_str()
            .and_then(|text| parse_address(text).ok())
        else {
            return refused(400, "An address has 64 characters, 0-9 and a-f.");
        };
        let mut ledger = self.ledger.lock().unwrap();
        match self.pay_once(&mut ledger, to, network_of(client)) {
            Ok(answer) | Err(answer) => answer,
        }
    }

    fn pay_once(
        &self,
        ledger: &mut Ledger,
        to: weyachain::Address,
        client: IpAddr,
    ) -> Result<Answer, Answer> {
        let address = hex::encode(to);
        let broken = |error: Box<dyn std::error::Error>| {
            eprintln!("faucet: cannot write the payouts: {error}");
            refused(500, "The faucet has a problem of its own. Try again later.")
        };
        let now = current_timestamp().map_err(|error| broken(error.into()))?;
        let network = self.synced()?;
        // A payout that never arrived, or was on a chain that is gone, does not count. A node
        // whose newest block is older than the payout may just not have its block yet.
        if let Some(Payout { hash, time, .. }) = ledger.previous(&address, now).cloned()
            && self.tip(&network).map_err(no_node)?.time > time
        {
            let target = format!("/transaction?hash={hash}");
            match self.ask("GET", &target, None).map_err(no_node)? {
                (200, _) => {}
                (404, _) => ledger.forget(&hash).map_err(broken)?,
                (status, value) => {
                    return Err(no_node(
                        format!("{target}: the node answered {status}: {value}").into(),
                    ));
                }
            }
        }
        ledger.check(&address, client, now).map_err(|refusal| {
            let body = json!({"error": refusal.reason, "retry_after": refusal.retry_after});
            (409, body)
        })?;
        let funds = self.solvent(&network)?;
        let theirs = self
            .get(&format!("/balance?address={address}"))
            .map_err(no_node)?;
        if theirs["balance"].as_u64().unwrap_or(0) >= self.config.amount {
            return Err(refused(409, "This address has enough coins to try things."));
        }

        let transfer = Transaction::transfer(
            network.chain_id,
            network.protocol_version,
            &self.key,
            to,
            self.config.amount,
            network.min_fee,
            funds.next_nonce,
        );
        let hash = hex::encode(transfer.hash());
        let body = serde_json::to_vec(&transfer).map_err(|error| broken(error.into()))?;
        let payout = Payout {
            time: now,
            address: address.clone(),
            amount: self.config.amount,
            hash: hash.clone(),
        };
        ledger.record(payout, client).map_err(broken)?;
        match self.ask("POST", "/transactions", Some(&body)) {
            // 409: an earlier attempt with the same transfer did arrive.
            Ok((202 | 409, _)) => {}
            Ok((status, value)) => {
                eprintln!("faucet: the node refused a payout with {status}: {value}");
                ledger.forget(&hash).map_err(broken)?;
                let reason = "The network did not take the payout. Try again in a minute.";
                return Err(refused(503, reason));
            }
            // It may have arrived. If not, the next request of this address finds out.
            Err(error) => eprintln!("faucet: no answer about payout {hash}: {error}"),
        }
        self.sent.fetch_add(1, Ordering::Relaxed);
        println!("Payout {hash} to {address}");
        Ok((200, json!({"hash": hash, "amount": self.config.amount})))
    }

    /// Looks at the chain, and mines one block if it should. Returns why it mined.
    fn mine_if_wanted(&self, mining: &mut Mining) -> R<Option<&'static str>> {
        let sent = self.sent.load(Ordering::Relaxed);
        let network = self.network()?;
        if network.syncing {
            return Ok(None);
        }
        let funds = self.funds()?;
        let tip = self.tip(&network)?;
        let age = current_timestamp()?.saturating_sub(tip.time);
        let stock = funds.balance.saturating_add(funds.immature);
        let wanted = mining.wanted(tip.own, age, stock, PATIENCE * network.block_time);
        if wanted.is_some() {
            let config = miner::MinerConfig {
                rpc: self.config.rpc.clone(),
                address: self.address.clone(),
                count: None,
                idle: RECOVER,
            };
            // Nothing is lost by starting over: every attempt has the same chance.
            let round = miner::mine_round(&config, &|| self.sent.load(Ordering::Relaxed) != sent)?;
            if round == miner::Round::Stale {
                // Should the node refuse every block, for example because its clock is wrong.
                std::thread::sleep(BREATHER);
            }
        }
        Ok(wanted)
    }

    fn mine_forever(&self) {
        let mut mining = Mining {
            full_stock: self.config.full_stock(),
            alone: false,
        };
        let mut told = None;
        let mut failing = false;
        loop {
            match self.mine_if_wanted(&mut mining) {
                Ok(why) => {
                    failing = false;
                    if told != Some(why) {
                        match why {
                            Some(why) => println!("Mining: {why}"),
                            None => println!("Not mining"),
                        }
                        told = Some(why);
                    }
                    if why.is_none() {
                        std::thread::sleep(LOOK_AGAIN);
                    }
                }
                Err(error) => {
                    if !failing {
                        eprintln!("faucet: cannot mine: {error}; trying again");
                    }
                    failing = true;
                    std::thread::sleep(RECOVER);
                }
            }
        }
    }

    fn handle(&self, mut stream: TcpStream) {
        let request = match http::read_request(&mut stream, http::REQUEST_DEADLINE) {
            Ok(request) => request,
            Err(error) => {
                if let Some((status, message)) = error.response() {
                    let body = error_body(message);
                    let _ = write_response(&mut stream, status, "application/json", &body, "");
                    http::close_unread(stream, http::REFUSAL_PATIENCE);
                }
                return;
            }
        };
        // Only the gateway can reach this program, so it is believed.
        let client = request
            .header("x-forwarded-for")
            .and_then(|value| value.parse().ok())
            .or_else(|| stream.peer_addr().ok().map(|peer| peer.ip()));
        let (status, body) = match (request.method.as_str(), request.target.as_str(), client) {
            ("GET", "/faucet", _) => self.describe(),
            ("POST", "/faucet", Some(client)) => self.pay(&request.body, client),
            _ => refused(404, "route not found"),
        };
        let body = body.to_string();
        let _ = write_response(&mut stream, status, "application/json", body.as_bytes(), "");
    }
}

/// Answers requests forever.
pub fn serve(listener: TcpListener, faucet: Arc<Faucet>) {
    let slots = http::Slots::new(MAX_CONNECTIONS, MAX_CONNECTIONS);
    http::serve(listener, slots, move |stream, _slot| faucet.handle(stream));
}

const MAINNET: &str = "there is no faucet on the mainnet";

pub fn run(args: &[String]) -> R<()> {
    let config = config_from(args, &|name| std::env::var(name).ok())?;
    let faucet = Arc::new(Faucet::open(config)?);
    let config = &faucet.config;
    println!("Faucet of the node {}", config.rpc);
    println!("Address: {}", faucet.address);
    println!(
        "Within {} hours: 1 payout to an address, {} to a network, {} in total",
        DAY / 3600,
        config.limits.per_network,
        config.limits.per_day
    );
    let mut waiting = false;
    while let Err(error) = faucet.network() {
        if error.to_string() == MAINNET {
            return Err(error);
        }
        if !waiting {
            println!("Waiting for the node: {error}");
        }
        waiting = true;
        std::thread::sleep(LOOK_AGAIN);
    }
    let listener = TcpListener::bind(config.listen)
        .map_err(|error| format!("cannot listen on {}: {error}", config.listen))?;
    println!("Listening on http://{}/faucet", listener.local_addr()?);
    let miner = Arc::clone(&faucet);
    std::thread::spawn(move || miner.mine_forever());
    serve(listener, faucet);
    Ok(())
}

#[cfg(test)]
mod tests;
