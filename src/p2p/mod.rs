//! Peer-to-peer networking: authenticated encrypted connections, headers-first sync,
//! block/transaction gossip, peer exchange, scoring, bans and connection limits.
//!
//! Replaces the prototype's full-snapshot TCP/JSON sync (wire v1). See `docs/PROTOCOL.md`.

mod addrbook;
mod bans;
pub mod message;
mod survey;
pub mod transport;

use crate::NodeState;
use crate::places::{Place, Places};
use crate::pool::{self, AdmitError, POOL_LIMITS};
use addrbook::AddrBook;
use bans::Bans;
use message::*;
use std::collections::{HashMap, HashSet};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};
use transport::{PeerId, SecureConn};
use weyachain::block::{BlockHeader, Hash};
use weyachain::{Block, Chain, NodeKey, Transaction};

const IDLE_TIMEOUT: Duration = Duration::from_secs(90);
const KEEPALIVE_INTERVAL: Duration = Duration::from_secs(30);
const VERSION: &str = env!("CARGO_PKG_VERSION");
const OWN_PLACE_LIFETIME: Duration = Duration::from_secs(600);
const HELLO_TIMEOUT: Duration = Duration::from_secs(10);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);
/// A peer whose score drops to this value is disconnected and its address banned.
const BAN_SCORE: i32 = -100;
const MAX_SYNC_HEADERS: usize = 100_000;
/// A long download is installed and saved every this many blocks, so that it neither piles up
/// in memory nor starts over after a crash.
const SYNC_STAGE_BLOCKS: usize = 256;
/// Addresses one connection may add to the address book.
const MAX_ADDRESSES_PER_PEER: usize = 100;
/// The built-in names are asked when fewer known addresses than this work.
const ENOUGH_ADDRESSES: usize = 3;
const DNS_INTERVAL: Duration = Duration::from_secs(300);
const MAX_ADDRESSES_PER_NAME: usize = 100;
/// Messages per second a peer may sustain, and the burst it may send.
const RATE_PER_SECOND: f64 = 100.0;
const RATE_BURST: f64 = 200.0;
const BYTES_PER_WINDOW: usize = 64 * 1024 * 1024;
const BYTES_WINDOW: Duration = Duration::from_secs(10);
/// Pause between our own sync requests: below `RATE_PER_SECOND`, or the peer would count an
/// honest long sync as a flood and drop requests.
const REQUEST_INTERVAL: Duration = Duration::from_millis(12);
/// Pause between transactions relayed to one peer, below `RATE_PER_SECOND` for the same reason.
const RELAY_INTERVAL: Duration = Duration::from_millis(15);
/// Transactions waiting to be relayed to one peer; more are dropped.
const MAX_RELAY_QUEUE: usize = 10_000;

#[derive(Clone, Debug)]
pub struct NetConfig {
    pub listen: SocketAddr,
    /// Address other nodes should dial (shared in `Hello`); `None` if not reachable inbound.
    pub advertise: Option<String>,
    /// `host:port` entries (DNS names allowed) dialed at startup and when peers are missing.
    pub seeds: Vec<String>,
    /// `host:port` names, each leading to any number of nodes.
    pub dns_seeds: Vec<String>,
    pub max_inbound: usize,
    pub max_outbound: usize,
    /// Inbound connections allowed from one /24 (IPv4) or /48 (IPv6) network.
    pub max_per_subnet: usize,
    pub dial_interval: Duration,
    pub addrbook_path: Option<PathBuf>,
    pub bans_path: Option<PathBuf>,
    /// MMDB file with the places of IP addresses.
    pub places: Option<PathBuf>,
}

impl NetConfig {
    pub fn new(listen: SocketAddr) -> Self {
        NetConfig {
            listen,
            advertise: None,
            seeds: Vec::new(),
            dns_seeds: Vec::new(),
            max_inbound: 32,
            max_outbound: 8,
            max_per_subnet: 4,
            dial_interval: Duration::from_secs(5),
            addrbook_path: None,
            bans_path: None,
            places: None,
        }
    }
}

#[derive(Default)]
struct PeerInfo {
    version: String,
    height: u64,
    tip: String,
}

pub struct Peer {
    pub id: PeerId,
    pub addr: SocketAddr,
    pub inbound: bool,
    dial_addr: Option<String>,
    conn: Arc<SecureConn>,
    /// Encoded transactions for this peer, sent at a pace it accepts.
    relay: SyncSender<Arc<Vec<u8>>>,
    info: Mutex<PeerInfo>,
    score: AtomicI32,
    connected: Instant,
}

pub struct Net {
    cfg: NetConfig,
    identity: NodeKey,
    pub id: PeerId,
    state: Arc<Mutex<NodeState>>,
    chain_path: PathBuf,
    pub local_addr: SocketAddr,
    peers: Mutex<HashMap<PeerId, Arc<Peer>>>,
    /// IPs of inbound connections that are handshaking or registered.
    inbound_slots: Mutex<Vec<IpAddr>>,
    dialing: Mutex<HashSet<String>>,
    failures: Mutex<HashMap<String, (u32, Instant)>>,
    bans: Mutex<Bans>,
    addrbook: Mutex<AddrBook>,
    shutdown: AtomicBool,
    places: Places,
    /// Where this node is, and when that was looked up.
    own_place: Mutex<Option<(Instant, Option<Place>)>>,
    /// The newest block that arrived alone, and where it came from.
    newest: Mutex<Option<(Hash, Option<Place>)>>,
}

static NET: OnceLock<Arc<Net>> = OnceLock::new();

/// Registers the process-wide network handle used by the HTTP API to announce new data.
pub fn install_global(net: Arc<Net>) {
    NET.set(net).ok();
}

/// Broadcasts on a separate thread so callers holding the node lock never wait on sockets.
pub fn announce_block(block: &Block) {
    if let Some(net) = NET.get() {
        let net = Arc::clone(net);
        let block = block.clone();
        std::thread::spawn(move || {
            let hash = block.header.hash();
            net.broadcast(&Message::NewBlock { block }, None);
            // Only now: this may wait for a name server.
            let place = net.own_place();
            *net.newest.lock().unwrap() = Some((hash, place));
        });
    }
}

pub fn announce_tx(tx: &Transaction) {
    if let Some(net) = NET.get() {
        let net = Arc::clone(net);
        let tx = tx.clone();
        std::thread::spawn(move || net.broadcast(&Message::NewTx { tx }, None));
    }
}

pub fn peer_summaries() -> serde_json::Value {
    match NET.get() {
        Some(net) => net.summaries(),
        None => serde_json::json!({"node_id": null, "peers": [], "bans": []}),
    }
}

/// The connected nodes for the public: no address, no port, no node identifier.
pub fn public_view(tip: &Hash, height: u64) -> serde_json::Value {
    match NET.get() {
        Some(net) => net.public_view(tip, height),
        None => serde_json::json!({
            "self": {"place": null, "height": height, "version": VERSION},
            "nodes": [],
            "last_block": null,
        }),
    }
}

/// The version a peer claims, cut to what a version needs.
fn plain_version(claimed: Option<&str>) -> String {
    claimed
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '+' | '-'))
        .take(32)
        .collect()
}

/// Connected peers: (inbound, outbound).
pub fn peer_counts() -> (usize, usize) {
    let Some(net) = NET.get() else {
        return (0, 0);
    };
    let peers = net.peers.lock().unwrap();
    let inbound = peers.values().filter(|peer| peer.inbound).count();
    (inbound, peers.len() - inbound)
}

fn unix_now() -> u64 {
    weyachain::block::current_timestamp().unwrap_or(0)
}

fn load_json<T: serde::de::DeserializeOwned>(path: Option<&Path>) -> Option<T> {
    let bytes = std::fs::read(path?).ok()?;
    match serde_json::from_slice(&bytes) {
        Ok(value) => Some(value),
        Err(error) => {
            eprintln!("p2p: ignoring {}: {error}", path?.display());
            None
        }
    }
}

/// Replaces the file as a whole, so that a crash never leaves half of it.
fn save_json(path: Option<&Path>, value: &impl serde::Serialize) {
    let Some(path) = path else { return };
    let mut temp = path.as_os_str().to_owned();
    temp.push(".tmp");
    let saved = serde_json::to_vec(value)
        .map_err(std::io::Error::other)
        .and_then(|bytes| std::fs::write(&temp, bytes))
        .and_then(|()| std::fs::rename(&temp, path));
    if let Err(error) = saved {
        eprintln!("p2p: failed to save {}: {error}", path.display());
    }
}

fn subnet_of(ip: IpAddr) -> Vec<u8> {
    match ip.to_canonical() {
        IpAddr::V4(v4) => v4.octets()[..3].to_vec(),
        IpAddr::V6(v6) => v6.octets()[..6].to_vec(),
    }
}

fn valid_addr_text(addr: &str) -> bool {
    let Some((host, port)) = addr.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && host.len() <= 253
        && port.parse::<u16>().is_ok_and(|p| p != 0)
        && host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '[' | ']' | ':'))
}

struct Fault {
    penalty: i32,
    reason: String,
}

fn fault(penalty: i32, reason: impl Into<String>) -> Fault {
    Fault {
        penalty,
        reason: reason.into(),
    }
}

impl Net {
    pub fn start(
        cfg: NetConfig,
        identity: NodeKey,
        state: Arc<Mutex<NodeState>>,
        chain_path: PathBuf,
    ) -> std::io::Result<Arc<Net>> {
        let listener = TcpListener::bind(cfg.listen)?;
        let local_addr = listener.local_addr()?;
        let addrbook = AddrBook::load(cfg.addrbook_path.clone());
        let bans = Bans::load(cfg.bans_path.clone(), unix_now());
        let places = Places::new(cfg.places.clone());
        let net = Arc::new(Net {
            id: identity.public(),
            cfg,
            identity,
            state,
            chain_path,
            local_addr,
            peers: Mutex::new(HashMap::new()),
            inbound_slots: Mutex::new(Vec::new()),
            dialing: Mutex::new(HashSet::new()),
            failures: Mutex::new(HashMap::new()),
            bans: Mutex::new(bans),
            addrbook: Mutex::new(addrbook),
            shutdown: AtomicBool::new(false),
            places,
            own_place: Mutex::new(None),
            newest: Mutex::new(None),
        });
        {
            let net = Arc::clone(&net);
            std::thread::spawn(move || net.accept_loop(listener));
        }
        {
            let net = Arc::clone(&net);
            std::thread::spawn(move || net.dial_loop());
        }
        Ok(net)
    }

    #[allow(dead_code)]
    pub fn stop(&self) {
        self.shutdown.store(true, Ordering::SeqCst);
        // wake the accept loop
        TcpStream::connect_timeout(&self.local_addr, Duration::from_millis(200)).ok();
        for peer in self.peers.lock().unwrap().values() {
            peer.conn.shutdown();
        }
        self.addrbook.lock().unwrap().save();
    }

    #[allow(dead_code)]
    pub fn peer_count(&self) -> usize {
        self.peers.lock().unwrap().len()
    }

    pub fn summaries(&self) -> serde_json::Value {
        let peers: Vec<_> = self
            .peers
            .lock()
            .unwrap()
            .values()
            .map(|peer| {
                let info = peer.info.lock().unwrap();
                serde_json::json!({
                    "id": hex::encode(peer.id),
                    "addr": peer.addr.to_string(),
                    "inbound": peer.inbound,
                    "height": info.height,
                    "tip": info.tip,
                    "score": peer.score.load(Ordering::Relaxed),
                    "connected_secs": peer.connected.elapsed().as_secs(),
                })
            })
            .collect();
        let bans = self.bans.lock().unwrap().list(unix_now());
        serde_json::json!({"node_id": hex::encode(self.id), "peers": peers, "bans": bans})
    }

    pub fn public_view(&self, tip: &Hash, height: u64) -> serde_json::Value {
        let mut peers: Vec<Arc<Peer>> = self.peers.lock().unwrap().values().cloned().collect();
        peers.sort_by_key(|peer| peer.connected);
        let nodes: Vec<_> = peers
            .iter()
            .map(|peer| {
                let place = self.places.lookup(peer.addr.ip());
                let info = peer.info.lock().unwrap();
                serde_json::json!({
                    "place": place,
                    // A claim. More than the next block cannot be checked, and one false number
                    // would make every other node look far behind.
                    "height": info.height.min(height.saturating_add(1)),
                    "version": (!info.version.is_empty()).then_some(&info.version),
                    "inbound": peer.inbound,
                    "connected_secs": peer.connected.elapsed().as_secs(),
                })
            })
            .collect();
        let newest = self.newest.lock().unwrap().clone();
        let last_block = newest.filter(|(hash, _)| hash == tip).map(
            |(hash, place)| serde_json::json!({"hash": hex::encode(hash), "height": height, "place": place}),
        );
        serde_json::json!({
            "self": {"place": self.own_place(), "height": height, "version": VERSION},
            "nodes": nodes,
            "last_block": last_block,
        })
    }

    /// The place of the address this node advertises.
    fn own_place(&self) -> Option<Place> {
        let mut known = self.own_place.lock().unwrap();
        if let Some((at, place)) = known.as_ref()
            && at.elapsed() < OWN_PLACE_LIFETIME
        {
            return place.clone();
        }
        let address = self.cfg.advertise.as_ref();
        let resolved = address.and_then(|addr| addr.to_socket_addrs().ok()?.next());
        let place = resolved.and_then(|addr| self.places.lookup(addr.ip()));
        *known = Some((Instant::now(), place.clone()));
        place
    }

    fn height(&self) -> u64 {
        self.state.lock().unwrap().chain.height().unwrap_or(0)
    }

    // ---- connection admission --------------------------------------------------------------

    fn is_banned(&self, ip: IpAddr) -> bool {
        self.bans.lock().unwrap().is_banned(ip, unix_now())
    }

    fn admit_inbound(&self, ip: IpAddr) -> bool {
        let mut slots = self.inbound_slots.lock().unwrap();
        if slots.len() >= self.cfg.max_inbound {
            return false;
        }
        let subnet = subnet_of(ip);
        if slots
            .iter()
            .filter(|other| subnet_of(**other) == subnet)
            .count()
            >= self.cfg.max_per_subnet
        {
            return false;
        }
        slots.push(ip);
        true
    }

    fn release_inbound(&self, ip: IpAddr) {
        let mut slots = self.inbound_slots.lock().unwrap();
        if let Some(position) = slots.iter().position(|other| *other == ip) {
            slots.remove(position);
        }
    }

    fn accept_loop(self: Arc<Self>, listener: TcpListener) {
        for stream in listener.incoming() {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            let Ok(stream) = stream else { continue };
            let Ok(remote) = stream.peer_addr() else {
                continue;
            };
            if self.is_banned(remote.ip()) || !self.admit_inbound(remote.ip()) {
                continue; // dropped: banned, or over the inbound / per-subnet limit
            }
            let net = Arc::clone(&self);
            std::thread::spawn(move || {
                net.run_connection(stream, true, None);
                net.release_inbound(remote.ip());
            });
        }
    }

    // ---- outbound dialing and the address book --------------------------------------------

    fn outbound_count(&self) -> usize {
        self.peers
            .lock()
            .unwrap()
            .values()
            .filter(|p| !p.inbound)
            .count()
            + self.dialing.lock().unwrap().len()
    }

    fn is_own_addr(&self, addr: &str) -> bool {
        self.cfg.advertise.as_deref() == Some(addr) || self.local_addr.to_string() == addr
    }

    fn add_addr(&self, addr: &str) {
        if !self.is_own_addr(addr) {
            self.addrbook.lock().unwrap().add(addr, unix_now());
        }
    }

    /// Adds every address behind the built-in names, if the known ones do not suffice.
    fn ask_dns(&self) {
        if self.addrbook.lock().unwrap().working() >= ENOUGH_ADDRESSES {
            return;
        }
        for name in &self.cfg.dns_seeds {
            match name.to_socket_addrs() {
                Ok(found) => found
                    .take(MAX_ADDRESSES_PER_NAME)
                    .for_each(|addr| self.add_addr(&addr.to_string())),
                Err(error) => eprintln!("p2p: cannot resolve {name}: {error}"),
            }
        }
    }

    fn dial_candidates(&self) -> Vec<String> {
        let connected: HashSet<String> = self
            .peers
            .lock()
            .unwrap()
            .values()
            .filter_map(|p| p.dial_addr.clone())
            .collect();
        let dialing = self.dialing.lock().unwrap().clone();
        let failures = self.failures.lock().unwrap();
        let mut all: Vec<String> = self.cfg.seeds.clone();
        all.extend(self.addrbook.lock().unwrap().sample(usize::MAX));
        let mut seen = HashSet::new();
        all.into_iter()
            .filter(|addr| seen.insert(addr.clone()))
            .filter(|addr| !self.is_own_addr(addr) && !connected.contains(addr))
            .filter(|addr| !dialing.contains(addr))
            .filter(|addr| match failures.get(addr) {
                Some((count, at)) => {
                    at.elapsed() >= Duration::from_secs((5u64 << (*count).min(6)).min(300))
                }
                None => true,
            })
            .collect()
    }

    fn dial_loop(self: Arc<Self>) {
        let mut dns_asked: Option<Instant> = None;
        loop {
            if self.shutdown.load(Ordering::SeqCst) {
                break;
            }
            if dns_asked.is_none_or(|at| at.elapsed() >= DNS_INTERVAL) {
                dns_asked = Some(Instant::now());
                self.ask_dns();
            }
            self.addrbook.lock().unwrap().save();
            let wanted = self.cfg.max_outbound.saturating_sub(self.outbound_count());
            for addr in self.dial_candidates().into_iter().take(wanted) {
                self.dial(addr);
            }
            std::thread::sleep(self.cfg.dial_interval);
        }
    }

    /// Dials `addr` on a new thread.
    pub fn dial(self: &Arc<Self>, addr: String) {
        if !self.dialing.lock().unwrap().insert(addr.clone()) {
            return;
        }
        let net = Arc::clone(self);
        std::thread::spawn(move || {
            let stream = addr.to_socket_addrs().ok().and_then(|mut resolved| {
                resolved.find_map(|sock| {
                    if net.is_banned(sock.ip()) {
                        return None;
                    }
                    TcpStream::connect_timeout(&sock, CONNECT_TIMEOUT).ok()
                })
            });
            match stream {
                Some(stream) => {
                    net.dialing.lock().unwrap().remove(&addr);
                    net.run_connection(stream, false, Some(addr));
                }
                None => {
                    net.dialing.lock().unwrap().remove(&addr);
                    net.note_dial_failure(&Some(addr));
                }
            }
        });
    }

    // ---- connection lifecycle ---------------------------------------------------------------

    fn hello(&self) -> Hello {
        let guard = self.state.lock().unwrap();
        let chain = &guard.chain;
        Hello {
            p2p_version: P2P_VERSION,
            chain_id: chain.chain_id.clone(),
            protocol_version: chain.protocol_version,
            genesis_hash: hex::encode(chain.genesis_hash()),
            height: chain.height().unwrap_or(0),
            tip_hash: hex::encode(chain.tip().map(|b| b.header.hash()).unwrap_or([0; 32])),
            cumulative_work: chain.cumulative_work().to_string(),
            listen_addr: self.cfg.advertise.clone(),
            version: Some(VERSION.to_owned()),
        }
    }

    fn check_hello(&self, hello: &Hello) -> Result<(), String> {
        let ours = self.hello();
        if hello.p2p_version != P2P_VERSION {
            return Err(format!("p2p version {} not supported", hello.p2p_version));
        }
        if hello.chain_id != ours.chain_id
            || hello.protocol_version != ours.protocol_version
            || hello.genesis_hash != ours.genesis_hash
        {
            return Err("different network (chain id, protocol version or genesis)".to_owned());
        }
        Ok(())
    }

    fn run_connection(
        self: &Arc<Self>,
        stream: TcpStream,
        inbound: bool,
        dial_addr: Option<String>,
    ) {
        let Ok(remote_addr) = stream.peer_addr() else {
            return;
        };
        let conn = match transport::handshake(stream, &self.identity, !inbound) {
            Ok(conn) => Arc::new(conn),
            Err(error) => {
                self.note_dial_failure(&dial_addr);
                eprintln!("p2p: handshake with {remote_addr} failed: {error}");
                return;
            }
        };
        if conn.remote == self.id {
            if let Some(addr) = &dial_addr {
                self.addrbook.lock().unwrap().remove(addr);
                self.delay_dial(addr);
            }
            conn.shutdown();
            return;
        }
        if conn.send(&Message::Hello(self.hello()).encode()).is_err() {
            return;
        }
        conn.set_idle_timeout(HELLO_TIMEOUT);
        let their_hello = match conn.recv().ok().and_then(|b| Message::decode(&b).ok()) {
            Some(Message::Hello(hello)) => hello,
            _ => {
                eprintln!("p2p: {remote_addr} did not open with a hello");
                conn.shutdown();
                return;
            }
        };
        if let Err(reason) = self.check_hello(&their_hello) {
            eprintln!("p2p: dropping {remote_addr}: {reason}");
            self.note_dial_failure(&dial_addr);
            conn.shutdown();
            return;
        }
        conn.set_idle_timeout(IDLE_TIMEOUT);
        let (relay, relayed) = sync_channel::<Arc<Vec<u8>>>(MAX_RELAY_QUEUE);
        let peer = Arc::new(Peer {
            id: conn.remote,
            addr: remote_addr,
            inbound,
            dial_addr: dial_addr.clone(),
            conn: Arc::clone(&conn),
            relay,
            info: Mutex::new(PeerInfo {
                version: plain_version(their_hello.version.as_deref()),
                height: their_hello.height,
                tip: their_hello.tip_hash.clone(),
            }),
            score: AtomicI32::new(0),
            connected: Instant::now(),
        });
        if let Some(addr) = &dial_addr {
            self.addrbook.lock().unwrap().worked(addr, unix_now());
        }
        if !self.register(&peer) {
            // Another address of a connected node: no failure, but no use trying again soon.
            if let Some(addr) = &dial_addr {
                self.delay_dial(addr);
            }
            conn.shutdown();
            return;
        }
        self.failures
            .lock()
            .unwrap()
            .remove(dial_addr.as_deref().unwrap_or(""));
        if let Some(addr) = &their_hello.listen_addr {
            self.add_addr(addr);
        }
        {
            let conn = Arc::clone(&conn);
            let net = Arc::clone(self);
            std::thread::spawn(move || {
                let mut nonce = 0u64;
                loop {
                    std::thread::sleep(KEEPALIVE_INTERVAL);
                    nonce += 1;
                    if net.shutdown.load(Ordering::SeqCst)
                        || conn
                            .send(
                                &Message::Ping {
                                    nonce,
                                    height: net.height(),
                                }
                                .encode(),
                            )
                            .is_err()
                    {
                        break;
                    }
                }
            });
        }
        {
            let conn = Arc::clone(&conn);
            // Ends when the peer is gone and with it the sending side of the queue.
            std::thread::spawn(move || {
                for bytes in relayed {
                    if conn.send(&bytes).is_err() {
                        break;
                    }
                    std::thread::sleep(RELAY_INTERVAL);
                }
            });
        }
        let mut session = Session {
            net: Arc::clone(self),
            peer: Arc::clone(&peer),
            sync: Sync::Idle,
            messages: Bucket::new(),
            transactions: Bucket::new(),
            window_start: Instant::now(),
            window_bytes: 0,
            last_request: Instant::now(),
            learned: 0,
        };
        if self.addrbook.lock().unwrap().len() < 20 {
            session.send(&Message::GetPeers);
        }
        session.maybe_start_sync(&their_hello);
        session.run();
        self.unregister(&peer);
        conn.shutdown();
    }

    fn note_dial_failure(&self, dial_addr: &Option<String>) {
        if let Some(addr) = dial_addr {
            self.delay_dial(addr);
            self.addrbook.lock().unwrap().failed(addr, unix_now());
        }
    }

    /// Lets every attempt to dial `addr` wait longer than the one before.
    fn delay_dial(&self, addr: &str) {
        let mut failures = self.failures.lock().unwrap();
        // Longer than the longest wait: whoever is still wanted starts over.
        failures.retain(|_, (_, at)| at.elapsed() < Duration::from_secs(3_600));
        let entry = failures
            .entry(addr.to_owned())
            .or_insert((0, Instant::now()));
        *entry = (entry.0 + 1, Instant::now());
    }

    /// Adds the peer unless it is a duplicate. Of two connections between the same pair of
    /// nodes, the one initiated by the node with the smaller ID survives.
    fn register(&self, peer: &Arc<Peer>) -> bool {
        let mut peers = self.peers.lock().unwrap();
        if let Some(existing) = peers.get(&peer.id) {
            let canonical = |p: &Peer| {
                let (initiator, responder) = if p.inbound {
                    (p.id, self.id)
                } else {
                    (self.id, p.id)
                };
                initiator < responder
            };
            if canonical(existing) || !canonical(peer) {
                return false;
            }
            existing.conn.shutdown();
        }
        peers.insert(peer.id, Arc::clone(peer));
        true
    }

    fn unregister(&self, peer: &Arc<Peer>) {
        let mut peers = self.peers.lock().unwrap();
        if peers
            .get(&peer.id)
            .is_some_and(|current| Arc::ptr_eq(current, peer))
        {
            peers.remove(&peer.id);
        }
    }

    pub fn broadcast(&self, message: &Message, except: Option<PeerId>) {
        let bytes = message.encode();
        let peers: Vec<Arc<Peer>> = self.peers.lock().unwrap().values().cloned().collect();
        let paced = matches!(message, Message::NewTx { .. });
        let bytes = Arc::new(bytes);
        for peer in peers {
            if Some(peer.id) == except {
                continue;
            }
            if paced {
                // A peer that is this far behind misses the transaction, not a block.
                let _ = peer.relay.try_send(Arc::clone(&bytes));
                continue;
            }
            if peer.conn.send(&bytes).is_err() {
                peer.conn.shutdown();
            }
        }
    }

    /// Lowers the peer's score; returns true if it crossed the ban threshold.
    fn penalize(&self, peer: &Peer, points: i32, reason: &str) -> bool {
        if points <= 0 {
            return false;
        }
        let score = peer.score.fetch_sub(points, Ordering::SeqCst) - points;
        eprintln!(
            "p2p: peer {} penalised {points} ({reason}), score {score}",
            &hex::encode(peer.id)[..8]
        );
        if score <= BAN_SCORE {
            let secs = self.bans.lock().unwrap().ban(peer.addr.ip(), unix_now());
            eprintln!("p2p: {} is banned for {secs} s", peer.addr.ip());
            peer.conn.shutdown();
            return true;
        }
        false
    }
}

/// Installs a validated competing chain if it still ranks above the local one.
/// Returns whether the chain was replaced.
pub fn install_candidate(
    state: &Mutex<NodeState>,
    chain_path: &Path,
    mut candidate: Chain,
) -> Result<bool, String> {
    let mut guard = state.lock().map_err(|_| "node lock poisoned".to_owned())?;
    if candidate.chain_id != guard.chain.chain_id
        || candidate.protocol_version != guard.chain.protocol_version
        || candidate.genesis_hash() != guard.chain.genesis_hash()
    {
        return Err("candidate belongs to a different network".to_owned());
    }
    if !candidate
        .is_better_than(&guard.chain)
        .map_err(|e| e.to_string())?
    {
        return Ok(false);
    }
    let depth = guard.chain.reorg_depth_to(&candidate);
    let max_depth = guard.chain.params.max_reorg_depth;
    if max_depth > 0 && depth > max_depth {
        return Err(format!(
            "reorg of {depth} blocks exceeds the limit of {max_depth}"
        ));
    }
    candidate
        .set_checkpoints(guard.chain.checkpoints.clone())
        .map_err(|e| format!("candidate contradicts a checkpoint: {e}"))?;
    if depth == 0 {
        // Only new blocks on top: much cheaper than building the pool anew.
        pool::remove_used(&candidate, &mut guard.pool);
    } else {
        let ancestor = guard.chain.headers.len() - 1 - depth;
        // Transactions of discarded blocks that the new chain does not contain are pending again.
        let mut pending = guard.pool.clone();
        for (_, body) in guard.chain.bodies.range(ancestor + 1..) {
            pending.extend(body.iter().cloned());
        }
        guard.pool = pool::readmit(&candidate, pending, &POOL_LIMITS);
    }
    let change = crate::events::between(&guard.chain, &candidate);
    guard.chain = candidate;
    if let Some(event) = change {
        guard.events.publish(event);
    }
    persist_chain(&mut guard, chain_path);
    if let Err(error) = crate::save_pool(&mut guard) {
        eprintln!("p2p: failed to save pool: {error}");
    }
    Ok(true)
}

fn persist_chain(guard: &mut NodeState, chain_path: &Path) {
    if !chain_path.as_os_str().is_empty()
        && let Err(error) = crate::save_chain(&mut guard.chain, chain_path)
    {
        eprintln!("p2p: failed to save chain: {error}");
    }
}

// ---- per-connection protocol state --------------------------------------------------------------

enum Sync {
    Idle,
    /// Collecting headers that connect to our chain at `ancestor` (set with the first batch).
    Headers {
        ancestor: Option<u64>,
        headers: Vec<BlockHeader>,
    },
    /// Downloading and validating the blocks for `headers[..]` onto `candidate`.
    Blocks {
        headers: Vec<BlockHeader>,
        next: usize,
        /// Blocks added to `candidate` since it was last installed.
        unsaved: usize,
        candidate: Box<Chain>,
    },
}

/// A token bucket for received messages.
struct Bucket {
    tokens: f64,
    refilled: Instant,
}

impl Bucket {
    fn new() -> Bucket {
        Bucket {
            tokens: RATE_BURST,
            refilled: Instant::now(),
        }
    }

    fn take(&mut self) -> Result<(), Fault> {
        let elapsed = self.refilled.elapsed().as_secs_f64();
        self.refilled = Instant::now();
        self.tokens = (self.tokens + elapsed * RATE_PER_SECOND).min(RATE_BURST);
        if self.tokens < 1.0 {
            return Err(fault(20, "message rate limit exceeded"));
        }
        self.tokens -= 1.0;
        Ok(())
    }
}

struct Session {
    net: Arc<Net>,
    peer: Arc<Peer>,
    sync: Sync,
    messages: Bucket,
    /// Relayed transactions count separately, so that they never crowd out a sync.
    transactions: Bucket,
    window_start: Instant,
    window_bytes: usize,
    last_request: Instant,
    /// Addresses taken from this peer.
    learned: usize,
}

fn header_links(prev: &BlockHeader, next: &BlockHeader) -> bool {
    next.index == prev.index + 1
        && next.prev_hash == prev.hash()
        && next.timestamp > prev.timestamp
        && next.meets_difficulty()
}

impl Session {
    fn send(&self, message: &Message) {
        if self.peer.conn.send(&message.encode()).is_err() {
            self.peer.conn.shutdown();
        }
    }

    fn run(&mut self) {
        loop {
            let bytes = match self.peer.conn.recv() {
                Ok(bytes) => bytes,
                Err(_) => return,
            };
            if self.net.shutdown.load(Ordering::SeqCst) {
                return;
            }
            if let Err(f) = self.admit(bytes.len()) {
                if self.net.penalize(&self.peer, f.penalty, &f.reason) {
                    return;
                }
                continue;
            }
            let outcome = match Message::decode(&bytes) {
                Ok(message) => self.handle(message),
                Err(reason) => Err(fault(50, reason)),
            };
            if let Err(f) = outcome {
                if self.net.penalize(&self.peer, f.penalty, &f.reason) {
                    return;
                }
                if f.penalty > 0 {
                    self.sync = Sync::Idle;
                }
            }
        }
    }

    /// The byte budget per window.
    fn admit(&mut self, size: usize) -> Result<(), Fault> {
        let now = Instant::now();
        if now.duration_since(self.window_start) > BYTES_WINDOW {
            self.window_start = now;
            self.window_bytes = 0;
        }
        self.window_bytes += size;
        if self.window_bytes > BYTES_PER_WINDOW {
            return Err(fault(30, "bandwidth limit exceeded"));
        }
        Ok(())
    }

    fn handle(&mut self, message: Message) -> Result<(), Fault> {
        match &message {
            Message::NewTx { .. } => self.transactions.take()?,
            _ => self.messages.take()?,
        }
        match message {
            Message::Hello(_) => Err(fault(10, "unexpected second hello")),
            Message::Ping { nonce, height } => {
                self.peer.info.lock().unwrap().height = height;
                let height = self.net.height();
                self.send(&Message::Pong { nonce, height });
                Ok(())
            }
            Message::Pong { height, .. } => {
                self.peer.info.lock().unwrap().height = height;
                Ok(())
            }
            Message::GetHeaders { locator, max } => self.on_get_headers(locator, max),
            Message::GetBlocks { hashes } => self.on_get_blocks(hashes),
            Message::Headers { headers } => self.on_headers(headers),
            Message::Blocks { blocks } => {
                let result = self.on_blocks(blocks);
                if result.is_err() {
                    // Whatever went wrong, the next announcement must be able to sync again.
                    self.sync = Sync::Idle;
                }
                result
            }
            Message::NewBlock { block } => self.on_new_block(block),
            Message::NewTx { tx } => self.on_new_tx(tx),
            Message::GetPeers => {
                let addrs = self
                    .net
                    .addrbook
                    .lock()
                    .unwrap()
                    .sample(MAX_PEERS_PER_MESSAGE);
                self.send(&Message::Peers { addrs });
                Ok(())
            }
            Message::Peers { addrs } => {
                if addrs.len() > MAX_PEERS_PER_MESSAGE {
                    return Err(fault(20, "too many peer addresses"));
                }
                let room = MAX_ADDRESSES_PER_PEER - self.learned;
                for addr in addrs.iter().take(room) {
                    self.net.add_addr(addr);
                    self.learned += 1;
                }
                Ok(())
            }
        }
    }

    // -- serving requests

    fn on_get_headers(&mut self, locator: Vec<Hash>, max: u32) -> Result<(), Fault> {
        if locator.len() > MAX_LOCATOR_ENTRIES {
            return Err(fault(20, "locator too long"));
        }
        let limit = (max as usize).clamp(1, MAX_HEADERS_PER_MESSAGE);
        let guard = self.net.state.lock().unwrap();
        let headers = match guard.chain.find_in_locator(&locator) {
            Some(height) => guard.chain.headers_after(height, limit),
            None => Vec::new(),
        };
        drop(guard);
        self.send(&Message::Headers { headers });
        Ok(())
    }

    fn on_get_blocks(&mut self, hashes: Vec<Hash>) -> Result<(), Fault> {
        if hashes.len() > MAX_BLOCKS_PER_MESSAGE {
            return Err(fault(20, "too many blocks requested"));
        }
        let mut blocks = Vec::new();
        {
            let guard = self.net.state.lock().unwrap();
            let mut room = MAX_BLOCKS_BYTES;
            for hash in &hashes {
                let Some(height) = guard.chain.height_of(hash) else {
                    break;
                };
                // The answer ends at a body this node no longer has. If that leaves nothing, the
                // peer asks someone else.
                let Some(block) = crate::stored_block(&guard.chain, &self.net.chain_path, height)
                    .map_err(|e| fault(0, e))?
                else {
                    break;
                };
                let left = room.checked_sub(block.encoded_len());
                if left.is_none() && !blocks.is_empty() {
                    break;
                }
                room = left.unwrap_or(0);
                blocks.push(block);
            }
        }
        self.send(&Message::Blocks { blocks });
        Ok(())
    }

    // -- headers-first synchronisation

    fn maybe_start_sync(&mut self, hello: &Hello) {
        let (local_work, local_tip) = {
            let guard = self.net.state.lock().unwrap();
            (
                guard.chain.cumulative_work(),
                hex::encode(
                    guard
                        .chain
                        .tip()
                        .map(|b| b.header.hash())
                        .unwrap_or([0; 32]),
                ),
            )
        };
        let work: u128 = hello.cumulative_work.parse().unwrap_or(0);
        if work > local_work || (work == local_work && hello.tip_hash < local_tip) {
            self.start_sync();
        }
    }

    fn start_sync(&mut self) {
        if !matches!(self.sync, Sync::Idle) {
            return;
        }
        let locator = self.net.state.lock().unwrap().chain.locator();
        self.sync = Sync::Headers {
            ancestor: None,
            headers: Vec::new(),
        };
        self.send(&Message::GetHeaders {
            locator,
            max: MAX_HEADERS_PER_MESSAGE as u32,
        });
    }

    fn on_headers(&mut self, headers: Vec<BlockHeader>) -> Result<(), Fault> {
        let Sync::Headers {
            ancestor,
            headers: collected,
        } = &mut self.sync
        else {
            return Err(fault(20, "unsolicited headers"));
        };
        if headers.len() > MAX_HEADERS_PER_MESSAGE {
            return Err(fault(30, "too many headers"));
        }
        let full_batch = headers.len() == MAX_HEADERS_PER_MESSAGE;
        if !headers.is_empty() {
            let guard = self.net.state.lock().unwrap();
            let mut previous = match collected.last() {
                Some(last) => last.clone(),
                None => {
                    let known = guard.chain.height_of(&headers[0].prev_hash);
                    let Some(header) = known.and_then(|height| guard.chain.header(height)) else {
                        return Err(fault(20, "headers do not connect to our chain"));
                    };
                    *ancestor = known;
                    header.clone()
                }
            };
            for header in &headers {
                if !header_links(&previous, header) {
                    return Err(fault(
                        100,
                        "invalid header (link, timestamp or proof of work)",
                    ));
                }
                previous = header.clone();
            }
            if collected.len() + headers.len() > MAX_SYNC_HEADERS {
                return Err(fault(50, "header chain too long"));
            }
            collected.extend(headers);
        }
        if full_batch {
            let last = collected.last().expect("non-empty").hash();
            self.pace_requests();
            self.send(&Message::GetHeaders {
                locator: vec![last],
                max: MAX_HEADERS_PER_MESSAGE as u32,
            });
            return Ok(());
        }
        self.evaluate_headers()
    }

    /// All headers received: download blocks only if the header chain carries more work.
    fn evaluate_headers(&mut self) -> Result<(), Fault> {
        let Sync::Headers { ancestor, headers } = std::mem::replace(&mut self.sync, Sync::Idle)
        else {
            return Ok(());
        };
        let (Some(ancestor), false) = (ancestor, headers.is_empty()) else {
            return Ok(()); // peer has nothing beyond what we know
        };
        let base = {
            let guard = self.net.state.lock().unwrap();
            let work = headers
                .iter()
                .fold(guard.chain.cumulative_work_at(ancestor), |sum, h| {
                    sum.saturating_add(h.target.work())
                });
            let local_work = guard.chain.cumulative_work();
            let new_tip = headers.last().expect("non-empty").hash();
            let local_tip = guard
                .chain
                .tip()
                .map(|b| b.header.hash())
                .unwrap_or([0; 32]);
            if !(work > local_work || (work == local_work && new_tip < local_tip)) {
                return Ok(());
            }
            let depth = guard.chain.height().unwrap_or(0) - ancestor;
            let max_depth = guard.chain.params.max_reorg_depth;
            if max_depth > 0 && depth > max_depth {
                return Err(fault(
                    0,
                    format!("peer chain needs a reorg of {depth} blocks (limit {max_depth})"),
                ));
            }
            for checkpoint in &guard.chain.checkpoints {
                if checkpoint.height > ancestor {
                    let offset = (checkpoint.height - ancestor - 1) as usize;
                    if headers
                        .get(offset)
                        .is_some_and(|h| h.hash() != checkpoint.hash)
                    {
                        return Err(fault(50, "peer chain contradicts a checkpoint"));
                    }
                }
            }
            guard.chain.clone()
        };
        let candidate = base
            .rewound(ancestor)
            .map_err(|e| fault(0, format!("cannot prepare candidate chain: {e}")))?;
        self.sync = Sync::Blocks {
            headers,
            next: 0,
            unsaved: 0,
            candidate: Box::new(candidate),
        };
        self.request_blocks();
        Ok(())
    }

    /// Waits until the next sync request fits the peer's message limit and its answer our own
    /// bandwidth budget.
    fn pace_requests(&mut self) {
        let mut next = self.last_request + REQUEST_INTERVAL;
        if self.window_bytes > BYTES_PER_WINDOW / 2 {
            next = next.max(self.window_start + BYTES_WINDOW + Duration::from_millis(10));
        }
        std::thread::sleep(next.saturating_duration_since(Instant::now()));
        self.last_request = Instant::now();
    }

    fn request_blocks(&mut self) {
        self.pace_requests();
        if let Sync::Blocks { headers, next, .. } = &self.sync {
            let hashes: Vec<Hash> = headers[*next..]
                .iter()
                .take(MAX_BLOCKS_PER_MESSAGE)
                .map(BlockHeader::hash)
                .collect();
            self.send(&Message::GetBlocks { hashes });
        }
    }

    fn on_blocks(&mut self, blocks: Vec<Block>) -> Result<(), Fault> {
        let Sync::Blocks {
            headers,
            next,
            unsaved,
            candidate,
        } = &mut self.sync
        else {
            return Err(fault(20, "unsolicited blocks"));
        };
        let expected = (headers.len() - *next).min(MAX_BLOCKS_PER_MESSAGE);
        if blocks.is_empty() {
            // A pruned peer cannot serve old bodies: give up on this sync without blaming it.
            return Err(fault(
                0,
                "peer does not serve the requested blocks (pruned?)",
            ));
        }
        if blocks.len() > expected {
            return Err(fault(50, "peer returned more blocks than requested"));
        }
        for block in blocks {
            if block.header.hash() != headers[*next].hash() {
                return Err(fault(100, "block does not match the announced header"));
            }
            if let Err(error) = candidate.add_block(block) {
                return Err(fault(100, format!("invalid block while syncing: {error}")));
            }
            *next += 1;
            *unsaved += 1;
        }
        if *next < headers.len() {
            if *unsaved >= SYNC_STAGE_BLOCKS {
                *unsaved = 0;
                // Not installed if it is still behind the local chain; then keep collecting.
                install_candidate(
                    &self.net.state,
                    &self.net.chain_path,
                    candidate.as_ref().clone(),
                )
                .map_err(|reason| fault(0, reason))?;
                let guard = self.net.state.lock().unwrap();
                let same_tip = |a: &Chain, b: &Chain| {
                    a.headers.last().map(|e| e.hash) == b.headers.last().map(|e| e.hash)
                };
                if same_tip(&guard.chain, candidate) {
                    // The installed chain has let go of the bodies that are on disk now.
                    **candidate = guard.chain.clone();
                }
            }
            self.request_blocks();
            return Ok(());
        }
        let Sync::Blocks { candidate, .. } = std::mem::replace(&mut self.sync, Sync::Idle) else {
            return Ok(());
        };
        match install_candidate(&self.net.state, &self.net.chain_path, *candidate) {
            Ok(true) => {
                let tip = self.net.state.lock().unwrap().chain.tip();
                if let Ok(tip) = tip {
                    self.update_peer_tip(&tip);
                    self.net
                        .broadcast(&Message::NewBlock { block: tip }, Some(self.peer.id));
                }
                Ok(())
            }
            Ok(false) => Ok(()),
            Err(reason) => Err(fault(0, reason)),
        }
    }

    fn update_peer_tip(&self, tip: &Block) {
        let mut info = self.peer.info.lock().unwrap();
        info.height = tip.header.index;
        info.tip = hex::encode(tip.header.hash());
    }

    // -- gossip

    fn on_new_block(&mut self, block: Block) -> Result<(), Fault> {
        let hash = block.header.hash();
        let mut guard = self.net.state.lock().unwrap();
        if guard.chain.height_of(&hash).is_some() {
            drop(guard);
            // Not news, but it tells how far the peer is.
            if block.header.index > self.peer.info.lock().unwrap().height {
                self.update_peer_tip(&block);
            }
            return Ok(());
        }
        let tip = guard
            .chain
            .tip_entry()
            .map_err(|e| fault(0, e.to_string()))?
            .clone();
        if block.header.prev_hash == tip.hash {
            if let Err(error) = guard.chain.add_block(block.clone()) {
                return Err(fault(50, format!("invalid new block: {error}")));
            }
            crate::publish_tip(&guard);
            persist_chain(&mut guard, &self.net.chain_path);
            crate::drop_used(&mut guard).ok();
            drop(guard);
            self.update_peer_tip(&block);
            let place = self.net.places.lookup(self.peer.addr.ip());
            *self.net.newest.lock().unwrap() = Some((hash, place));
            // The sender would otherwise not learn that this node has the block too.
            let height = block.header.index;
            self.send(&Message::Pong { nonce: 0, height });
            self.net
                .broadcast(&Message::NewBlock { block }, Some(self.peer.id));
            return Ok(());
        }
        // Not our tip's child: a competing branch or a block we are missing ancestors for.
        let ahead = block.header.index >= tip.header.index;
        drop(guard);
        self.update_peer_tip(&block);
        if ahead {
            self.start_sync();
        }
        Ok(())
    }

    fn on_new_tx(&mut self, tx: Transaction) -> Result<(), Fault> {
        let mut guard = self.net.state.lock().unwrap();
        let NodeState { chain, pool, .. } = &mut *guard;
        match pool::admit(chain, pool, tx.clone(), &POOL_LIMITS) {
            Ok(evicted) => {
                crate::save_accepted(&mut guard, &tx, evicted.as_ref()).ok();
                drop(guard);
                self.net
                    .broadcast(&Message::NewTx { tx }, Some(self.peer.id));
                Ok(())
            }
            Err(AdmitError::Invalid(
                weyachain::ChainError::InvalidSignature
                | weyachain::ChainError::WrongChainId
                | weyachain::ChainError::UnexpectedTransactionKind,
            )) => Err(fault(20, "invalid transaction relayed")),
            // stale nonces, funds, fees and full pools are normal between honest nodes
            Err(_) => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weyachain::Keypair;
    use weyachain::chain::{ChainParams, CoinMetadata, genesis_block};

    /// A path in a directory of its own, without a file.
    pub(super) fn temp_file(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bc-p2p-{}", rand::random::<u64>()));
        std::fs::create_dir_all(&dir).unwrap();
        dir.join(name)
    }

    const PARAMS: ChainParams = ChainParams {
        block_reward: 50,
        min_fee: 0,
        coinbase_maturity: 1,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 0,
    };

    fn coin() -> CoinMetadata {
        CoinMetadata {
            name: "P2P Test Coin".into(),
            symbol: "PTC".into(),
            decimals: 2,
        }
    }

    fn base_chain(chain_id: &str, funded: &Keypair) -> Chain {
        let genesis = genesis_block(0, vec![(funded.address(), 1000)], &coin(), PARAMS).unwrap();
        Chain::new_with_coin(
            chain_id.into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            coin(),
            PARAMS,
        )
        .unwrap()
    }

    fn extend(chain: &mut Chain, blocks: usize, miner: u8) {
        for _ in 0..blocks {
            let block = crate::make_block(chain, [miner; 32], Vec::new()).unwrap();
            chain.add_block(block).unwrap();
        }
    }

    struct TestNode {
        net: Arc<Net>,
        state: Arc<Mutex<NodeState>>,
    }

    fn node(chain: Chain, seeds: &[&TestNode], tweak: impl FnOnce(&mut NetConfig)) -> TestNode {
        node_at(chain, seeds, PathBuf::new(), tweak)
    }

    /// A node that keeps its chain in the database at `path`.
    fn node_at(
        chain: Chain,
        seeds: &[&TestNode],
        path: PathBuf,
        tweak: impl FnOnce(&mut NetConfig),
    ) -> TestNode {
        let state = Arc::new(Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        }));
        let mut cfg = NetConfig::new("127.0.0.1:0".parse().unwrap());
        cfg.dial_interval = Duration::from_millis(100);
        cfg.seeds = seeds.iter().map(|s| s.net.local_addr.to_string()).collect();
        tweak(&mut cfg);
        let net = Net::start(
            cfg,
            NodeKey::from_seed(rand::random()),
            Arc::clone(&state),
            path,
        )
        .unwrap();
        TestNode { net, state }
    }

    impl TestNode {
        fn height(&self) -> u64 {
            self.state.lock().unwrap().chain.height().unwrap()
        }
        fn tip(&self) -> [u8; 32] {
            self.state
                .lock()
                .unwrap()
                .chain
                .tip()
                .unwrap()
                .header
                .hash()
        }
    }

    fn wait_for(what: &str, condition: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(20);
        while Instant::now() < deadline {
            if condition() {
                return;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        panic!("timed out waiting for {what}");
    }

    #[test]
    fn a_new_node_syncs_headers_first_and_follows_gossip() {
        let funded = Keypair::from_seed([7; 32]);
        let mut long = base_chain("net-sync", &funded);
        extend(&mut long, 20, 1);
        let a = node(long, &[], |_| {});
        let b = node(base_chain("net-sync", &funded), &[&a], |_| {});
        wait_for("B to sync 20 blocks", || b.height() == 20);
        assert_eq!(a.tip(), b.tip());
        assert_eq!(b.net.peer_count(), 1);

        // a new block mined on A reaches B by gossip
        {
            let mut guard = a.state.lock().unwrap();
            let block = crate::make_block(&guard.chain, [2; 32], Vec::new()).unwrap();
            guard.chain.add_block(block.clone()).unwrap();
            drop(guard);
            a.net.broadcast(&Message::NewBlock { block }, None);
        }
        wait_for("B to receive the gossiped block", || b.height() == 21);

        // a transaction submitted on B reaches A's pool
        let tx = Transaction::transfer(
            "net-sync",
            weyachain::PROTOCOL_VERSION,
            &funded,
            [9; 32],
            5,
            0,
            0,
        );
        {
            let mut guard = b.state.lock().unwrap();
            pool::validate_pending(&guard.chain, &guard.pool, &tx).unwrap();
            guard.pool.push(tx.clone());
        }
        b.net.broadcast(&Message::NewTx { tx: tx.clone() }, None);
        wait_for("A to receive the gossiped transaction", || {
            a.state
                .lock()
                .unwrap()
                .pool
                .iter()
                .any(|t| t.hash() == tx.hash())
        });
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn a_heavier_fork_replaces_the_local_chain_through_sync() {
        let funded = Keypair::from_seed([7; 32]);
        let base = base_chain("net-fork", &funded);
        let mut mine = base.clone();
        extend(&mut mine, 2, 1);
        let mut theirs = base;
        extend(&mut theirs, 4, 2);
        let a = node(theirs, &[], |_| {});
        let b = node(mine, &[&a], |_| {});
        wait_for("B to adopt the heavier fork", || b.height() == 4);
        assert_eq!(a.tip(), b.tip());
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn nodes_of_different_networks_do_not_connect() {
        let funded = Keypair::from_seed([7; 32]);
        let a = node(base_chain("net-one", &funded), &[], |_| {});
        let b = node(base_chain("net-two", &funded), &[&a], |_| {});
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(a.net.peer_count(), 0);
        assert_eq!(b.net.peer_count(), 0);
        a.net.stop();
        b.net.stop();
    }

    /// Appends empty blocks with timestamps far in the past, so that there can be many.
    fn extend_past(chain: &mut Chain, blocks: usize, miner: u8) {
        for _ in 0..blocks {
            let mut block = crate::make_block_template(chain, [miner; 32], Vec::new()).unwrap();
            block.header.timestamp = chain.tip().unwrap().header.timestamp + 1;
            let block = weyachain::mine_block(block.header, block.transactions).unwrap();
            chain.add_block(block).unwrap();
        }
    }

    /// Connects a peer that announces `chain` but serves its blocks only up to `limit`.
    /// Every answer holds at most `per_answer` blocks. Returns once it has been asked for a block
    /// above the limit.
    fn serve_blocks_up_to(
        target: &Net,
        chain: &Chain,
        limit: u64,
        per_answer: usize,
    ) -> SecureConn {
        let conn = raw_peer_with_work(target, chain, chain.cumulative_work()).unwrap();
        conn.set_idle_timeout(Duration::from_secs(20));
        loop {
            let reply = match Message::decode(&conn.recv().unwrap()).unwrap() {
                Message::GetHeaders { locator, max } => {
                    let from = chain.find_in_locator(&locator).unwrap();
                    Message::Headers {
                        headers: chain.headers_after(from, max as usize),
                    }
                }
                Message::GetBlocks { hashes } => {
                    let mut heights: Vec<u64> =
                        hashes.iter().map(|h| chain.height_of(h).unwrap()).collect();
                    heights.truncate(per_answer);
                    if heights.iter().any(|height| *height > limit) {
                        return conn;
                    }
                    Message::Blocks {
                        blocks: heights.iter().map(|h| chain.block(*h).unwrap()).collect(),
                    }
                }
                _ => continue,
            };
            conn.send(&reply.encode()).unwrap();
        }
    }

    #[test]
    fn a_relayed_transfer_needs_both_signatures() {
        let funded = Keypair::from_seed([7; 32]);
        let chain = base_chain("net-both", &funded);
        let a = node(chain.clone(), &[], |_| {});
        let conn = raw_peer(&a.net, &chain).unwrap();
        wait_for("the connection", || a.net.peer_count() == 1);
        let version = weyachain::PROTOCOL_VERSION;
        let good = Transaction::transfer("net-both", version, &funded, [9; 32], 1, 0, 0);
        let transfer = good.as_transfer().unwrap();
        let (mut ed25519, mut mldsa) = (transfer.clone(), transfer.clone());
        ed25519.signature[0] ^= 1;
        Arc::make_mut(&mut mldsa.mldsa_signature)[0] ^= 1;
        for tx in [ed25519, mldsa].map(Transaction::Transfer) {
            conn.send(&Message::NewTx { tx }.encode()).unwrap();
        }
        conn.send(&Message::NewTx { tx: good.clone() }.encode())
            .unwrap();
        wait_for("the good transfer", || {
            !a.state.lock().unwrap().pool.is_empty()
        });
        assert_eq!(a.state.lock().unwrap().pool, [good]);
        assert_eq!(a.net.summaries()["peers"][0]["score"], -40);
        a.net.stop();
    }

    #[test]
    fn a_sync_continues_after_an_answer_with_fewer_blocks() {
        let funded = Keypair::from_seed([7; 32]);
        let base = base_chain("net-partial", &funded);
        let mut long = base.clone();
        extend(&mut long, 20, 1);
        let a = node(base, &[], |_| {});
        let served = long.clone();
        let net = Arc::clone(&a.net);
        std::thread::spawn(move || serve_blocks_up_to(&net, &served, 1000, 3));
        wait_for("all blocks", || {
            a.tip() == long.tip().unwrap().header.hash()
        });
        a.net.stop();
    }

    /// The largest blocks: mined, saved, read from disk, sent to a peer and served as JSON.
    #[test]
    fn full_blocks_travel_from_the_miner_to_a_peer() {
        use crate::store::tests::temp_db;
        let funded = Keypair::from_seed([7; 32]);
        let genesis_params = ChainParams {
            max_block_transactions: 1000,
            max_reorg_depth: 1,
            ..PARAMS
        };
        let funds = vec![(funded.address(), 1_000_000)];
        let genesis = genesis_block(0, funds, &coin(), genesis_params).unwrap();
        let version = weyachain::PROTOCOL_VERSION;
        let start =
            Chain::new_with_coin("net-full".into(), version, genesis, coin(), genesis_params)
                .unwrap();
        let mut chain = start.clone();
        let mut nonce = 0;
        // One more than an answer can hold.
        for _ in 0..4 {
            // More than fits. Signing takes most of the test's time.
            let transfer =
                |n| Transaction::transfer("net-full", version, &funded, [9; 32], 1, 0, n);
            let txs = std::thread::scope(|scope| {
                let parts: Vec<_> = (0..4)
                    .map(|part| {
                        let first = nonce + 135 * part;
                        scope.spawn(move || (first..first + 135).map(transfer).collect::<Vec<_>>())
                    })
                    .collect();
                parts
                    .into_iter()
                    .flat_map(|part| part.join().unwrap())
                    .collect()
            });
            let block = crate::make_block(&chain, [1; 32], txs).unwrap();
            let spare = genesis_params.max_block_bytes as usize - block.encoded_len();
            assert!(spare < block.transactions[1].encoded_len(), "{spare} spare");
            assert!(2 * block.encoded_len() > MAX_BLOCKS_BYTES / 2);
            let json = serde_json::to_vec(&block).unwrap();
            assert!(json.len() < crate::http::MAX_BLOCK_BODY_BYTES);
            nonce += block.transactions.len() as u64 - 1;
            chain.add_block(block).unwrap();
        }
        let path = temp_db("net-full");
        crate::save_chain(&mut chain, &path).unwrap();
        let reloaded = crate::load_chain(&path, crate::store::VerifyMode::Replay).unwrap();
        let a = node_at(reloaded, &[], path, |_| {});
        let b = node(start, &[&a], |_| {});
        wait_for("the full blocks to arrive", || b.tip() == a.tip());
        assert_eq!(b.height(), 4);
        let sent = b.state.lock().unwrap().chain.balance(&[9; 32]);
        assert_eq!(sent, nonce);
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn a_reorg_keeps_later_transactions_of_the_same_sender() {
        let funded = Keypair::from_seed([42; 32]);
        let mut local = base_chain("net-requeue", &funded);
        let mut remote = local.clone();
        let transfer = |nonce| {
            let version = weyachain::PROTOCOL_VERSION;
            Transaction::transfer("net-requeue", version, &funded, [9; 32], 1, 0, nonce)
        };
        let block = crate::make_block(&local, [1; 32], vec![transfer(0)]).unwrap();
        local.add_block(block).unwrap();
        extend(&mut remote, 2, 2);
        let state = Mutex::new(NodeState {
            chain: local,
            pool: vec![transfer(1)],
            journal: None,
            events: Default::default(),
            view: None,
        });
        assert!(install_candidate(&state, Path::new(""), remote).unwrap());
        assert_eq!(state.lock().unwrap().pool, vec![transfer(0), transfer(1)]);
    }

    /// More requests than the peer's message limit allows in one burst.
    #[test]
    fn a_long_sync_stays_within_the_rate_limit() {
        let funded = Keypair::from_seed([44; 32]);
        let mut long = base_chain("net-pace", &funded);
        extend_past(&mut long, 2_400, 1);
        let a = node(long, &[], |_| {});
        let b = node(base_chain("net-pace", &funded), &[&a], |_| {});
        wait_for("the whole chain", || b.height() == 2_400);
        let score = |node: &TestNode| node.net.summaries()["peers"][0]["score"].as_i64();
        assert_eq!((score(&a), score(&b)), (Some(0), Some(0)));
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn a_long_sync_is_saved_in_stages() {
        use crate::store::tests::{prune_chain, temp_db};
        let funded = Keypair::from_seed([40; 32]);
        let start = prune_chain("net-stages", &funded);
        let mut long = start.clone();
        extend_past(&mut long, 600, 1);
        let path = temp_db("net-stages");
        let a = node_at(start, &[], path.clone(), |_| {});
        let peer = serve_blocks_up_to(&a.net, &long, 520, usize::MAX);
        assert_eq!(a.height(), 512, "two full stages of 256 blocks");
        assert!(a.state.lock().unwrap().chain.bodies_in_memory() <= 18);
        drop(peer);
        a.net.stop();
        // what a restart after a crash would find
        let stored = crate::store::load_read_only(&path, crate::store::VerifyMode::Replay).unwrap();
        assert_eq!(stored.height().unwrap(), 512);
    }

    #[test]
    fn a_partial_branch_with_less_work_is_not_installed() {
        let funded = Keypair::from_seed([41; 32]);
        let mut local = base_chain("net-partial", &funded);
        let mut remote = local.clone();
        extend_past(&mut local, 300, 1);
        extend_past(&mut remote, 400, 2);
        let a = node(local, &[], |_| {});
        let before = a.tip();
        let peer = serve_blocks_up_to(&a.net, &remote, 296, usize::MAX);
        assert_eq!(
            a.tip(),
            before,
            "256 blocks have less work than the local 300"
        );
        drop(peer);
        // a peer that serves the whole branch wins
        let b = node(remote, &[&a], |_| {});
        wait_for("the longer branch to win", || a.tip() == b.tip());
        a.net.stop();
        b.net.stop();
    }

    fn raw_peer(target: &Net, chain: &Chain) -> Option<SecureConn> {
        raw_peer_with_work(target, chain, 0)
    }

    fn raw_peer_with_work(target: &Net, chain: &Chain, work: u128) -> Option<SecureConn> {
        let stream = TcpStream::connect_timeout(&target.local_addr, Duration::from_secs(2)).ok()?;
        let conn = transport::handshake(stream, &NodeKey::from_seed(rand::random()), true).ok()?;
        let hello = Hello {
            p2p_version: P2P_VERSION,
            chain_id: chain.chain_id.clone(),
            protocol_version: chain.protocol_version,
            genesis_hash: hex::encode(chain.header(0).unwrap().hash()),
            height: 0,
            tip_hash: hex::encode(chain.header(0).unwrap().hash()),
            cumulative_work: work.to_string(),
            listen_addr: None,
            version: Some("9.9<script>\"ü".to_owned() + &"x".repeat(100)),
        };
        conn.send(&Message::Hello(hello).encode()).ok()?;
        conn.recv().ok()?; // the node's hello
        Some(conn)
    }

    #[test]
    fn a_peer_sending_invalid_blocks_is_disconnected_and_banned() {
        let funded = Keypair::from_seed([7; 32]);
        let chain = base_chain("net-ban", &funded);
        let a = node(chain.clone(), &[], |_| {});
        let conn = raw_peer(&a.net, &chain).expect("first connection is accepted");
        let mut bad = crate::make_block(&chain, [3; 32], Vec::new()).unwrap();
        bad.header.timestamp = 0; // violates the timestamp rule
        for _ in 0..2 {
            conn.send(&Message::NewBlock { block: bad.clone() }.encode())
                .ok();
        }
        wait_for("the abusive peer to be dropped", || {
            conn.set_idle_timeout(Duration::from_millis(200));
            conn.recv().is_err() && a.net.peer_count() == 0
        });
        assert_eq!(a.height(), 0);
        // the address is banned now: a fresh connection never gets through the hello exchange
        assert!(raw_peer(&a.net, &chain).is_none());
        a.net.stop();
    }

    #[test]
    fn a_ban_survives_a_restart() {
        let chain = base_chain("net-keepban", &Keypair::from_seed([7; 32]));
        let path = temp_file("bans.json");
        let mut bans = Bans::load(Some(path.clone()), unix_now());
        bans.ban("127.0.0.1".parse().unwrap(), unix_now());
        let a = node(chain.clone(), &[], |cfg| cfg.bans_path = Some(path));
        assert!(raw_peer(&a.net, &chain).is_none());
        assert_eq!(a.net.summaries()["bans"][0]["address"], "127.0.0.1");
        a.net.stop();
    }

    #[test]
    fn a_node_finds_peers_through_a_dns_name_and_remembers_them() {
        let chain = base_chain("net-dns", &Keypair::from_seed([7; 32]));
        let a = node(chain.clone(), &[], |_| {});
        let name = format!("localhost:{}", a.net.local_addr.port());
        let path = temp_file("peers.json");
        let b = node(chain.clone(), &[], |cfg| {
            cfg.dns_seeds = vec!["no.such.name.invalid:1".into(), name];
            cfg.addrbook_path = Some(path.clone());
        });
        wait_for("the connection", || b.net.peer_count() == 1);
        b.net.stop();
        let c = node(chain, &[], |cfg| cfg.addrbook_path = Some(path));
        wait_for("the remembered peer", || c.net.peer_count() == 1);
        a.net.stop();
        c.net.stop();
    }

    #[test]
    fn one_connection_adds_a_limited_number_of_addresses() {
        let chain = base_chain("net-addr", &Keypair::from_seed([7; 32]));
        let a = node(chain.clone(), &[], |cfg| cfg.max_outbound = 0);
        let conn = raw_peer(&a.net, &chain).unwrap();
        for part in 0..4 {
            let addrs = (0..50).map(|n| format!("host{part}-{n}:1")).collect();
            conn.send(&Message::Peers { addrs }.encode()).unwrap();
        }
        let ping = Message::Ping {
            nonce: 1,
            height: 9,
        };
        conn.send(&ping.encode()).unwrap();
        wait_for("the messages", || {
            a.net.summaries()["peers"][0]["height"] == 9
        });
        assert_eq!(a.net.addrbook.lock().unwrap().len(), MAX_ADDRESSES_PER_PEER);
        a.net.stop();
    }

    #[test]
    fn a_flooding_peer_is_rate_limited_and_banned() {
        let funded = Keypair::from_seed([7; 32]);
        let chain = base_chain("net-flood", &funded);
        let a = node(chain.clone(), &[], |_| {});
        let conn = raw_peer(&a.net, &chain).expect("connection is accepted");
        let ping = Message::Ping {
            nonce: 1,
            height: 0,
        }
        .encode();
        for _ in 0..2000 {
            if conn.send(&ping).is_err() {
                break;
            }
        }
        wait_for("the flooding peer to be dropped", || {
            conn.set_idle_timeout(Duration::from_millis(200));
            // drain pongs until the connection closes
            while conn.recv().is_ok() {}
            a.net.peer_count() == 0
        });
        assert!(raw_peer(&a.net, &chain).is_none());
        a.net.stop();
    }

    #[test]
    fn the_public_view_names_no_address_and_no_node() {
        let funded = Keypair::from_seed([7; 32]);
        let chain = base_chain("net-view", &funded);
        let with_places = |cfg: &mut NetConfig| {
            cfg.places = Some(crate::places::tests::test_file());
            cfg.advertise = Some("127.0.0.1:9999".into());
        };
        let a = node(chain.clone(), &[], with_places);
        let b = node(chain.clone(), &[&a], |_| {});
        wait_for("the connection", || a.net.peer_count() == 1);
        let mut longer = chain.clone();
        extend(&mut longer, 1, 1);
        let block = longer.tip().unwrap();
        let hash = block.header.hash();
        b.state.lock().unwrap().chain = longer;
        b.net.broadcast(&Message::NewBlock { block }, None);
        wait_for("the block", || a.height() == 1);
        wait_for("the height to be confirmed", || {
            b.net.summaries()["peers"][0]["height"] == 1
        });
        let view = a.net.public_view(&hash, 1);
        assert_eq!(view["self"]["place"]["city"], "Reykjavik");
        assert_eq!(view["nodes"][0]["place"]["code"], "IS");
        assert_eq!(view["nodes"][0]["height"], 1);
        assert_eq!(view["nodes"][0]["inbound"], true);
        assert_eq!(view["nodes"][0]["version"], VERSION);
        assert_eq!(view["last_block"]["place"]["city"], "Reykjavik");
        assert_eq!(
            a.net.public_view(&[1; 32], 2)["last_block"],
            serde_json::Value::Null
        );
        let text = view.to_string();
        let port = b.net.local_addr.port().to_string();
        for secret in [
            "127.0.0",
            &port,
            &hex::encode(b.net.id),
            &hex::encode(a.net.id),
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        assert_eq!(
            b.net.public_view(&hash, 1)["nodes"][0]["place"],
            serde_json::Value::Null
        );
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn peers_tell_their_height_in_pings_and_versions_are_cut() {
        let chain = base_chain("net-ping", &Keypair::from_seed([7; 32]));
        let a = node(chain.clone(), &[], |_| {});
        let conn = raw_peer(&a.net, &chain).expect("connection is accepted");
        wait_for("the peer", || a.net.peer_count() == 1);
        let ping = |height| Message::Ping { nonce: 1, height }.encode();
        let height = || a.net.public_view(&[0; 32], 50)["nodes"][0]["height"].clone();
        for (claimed, expected) in [(41, 41), (17, 17), (u64::MAX, 51)] {
            conn.send(&ping(claimed)).unwrap();
            wait_for("the height", || height() == expected);
        }
        let version = a.net.public_view(&[0; 32], 0)["nodes"][0]["version"].clone();
        assert_eq!(version, format!("9.9script{}", "x".repeat(23)));
        a.net.stop();
    }

    #[test]
    fn inbound_connections_are_limited_per_subnet() {
        let funded = Keypair::from_seed([7; 32]);
        let chain = base_chain("net-limit", &funded);
        let a = node(chain.clone(), &[], |cfg| cfg.max_per_subnet = 2);
        let first = raw_peer(&a.net, &chain);
        let second = raw_peer(&a.net, &chain);
        let third = raw_peer(&a.net, &chain);
        assert!(first.is_some() && second.is_some());
        assert!(
            third.is_none(),
            "third connection from one /24 must be refused"
        );
        a.net.stop();
    }

    #[test]
    fn a_new_node_syncs_blocks_that_its_peer_keeps_only_on_disk() {
        use crate::store::tests::{grow, prune_chain, temp_db};
        let funded = Keypair::from_seed([39; 32]);
        let mut chain = prune_chain("net-disk", &funded);
        let start = chain.clone();
        for _ in 0..60 {
            grow(&mut chain, &funded, 1);
        }
        let path = temp_db("net-disk");
        crate::save_chain(&mut chain, &path).unwrap();
        assert!(chain.block(10).is_none());
        let a = node_at(chain, &[], path, |_| {});
        let b = node(start, &[&a], |_| {});
        wait_for("the new node to catch up", || b.tip() == a.tip());
        assert_eq!(b.height(), 60);
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn a_pruned_peer_that_cannot_serve_old_blocks_is_not_punished() {
        let funded = Keypair::from_seed([7; 32]);
        let mut long = base_chain("net-pruned", &funded);
        extend(&mut long, 20, 1);
        long.bodies
            .retain(|height, _| *height == 0 || *height >= 10);
        long.pruned_below = 10;
        let a = node(long, &[], |_| {});
        let b = node(base_chain("net-pruned", &funded), &[&a], |_| {});
        wait_for("the connection", || b.net.peer_count() == 1);
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(
            b.height(),
            0,
            "blocks below the pruning bound cannot be downloaded"
        );
        assert_eq!(b.net.peer_count(), 1, "the pruned peer stays connected");
        assert!(b.net.summaries()["peers"][0]["score"].as_i64().unwrap() >= 0);
        a.net.stop();
        b.net.stop();
    }

    #[test]
    fn relayed_transactions_are_paced_below_the_rate_limit() {
        let funded = Keypair::from_seed([7; 32]);
        let chain = base_chain("net-relay", &funded);
        let a = node(chain.clone(), &[], |_| {});
        let conn = raw_peer(&a.net, &chain).unwrap();
        wait_for("the connection", || a.net.peer_count() == 1);
        let version = weyachain::PROTOCOL_VERSION;
        let transfer =
            |nonce| Transaction::transfer("net-relay", version, &funded, [9; 32], 1, 0, nonce);
        let signed: Vec<_> = (0..100).map(transfer).collect();
        let started = Instant::now();
        for tx in signed {
            a.net.broadcast(&Message::NewTx { tx }, None);
        }
        let mut nonces = Vec::new();
        while nonces.len() < 100 {
            if let Message::NewTx { tx } = Message::decode(&conn.recv().unwrap()).unwrap() {
                nonces.push(tx.as_transfer().unwrap().nonce);
            }
        }
        assert!(nonces.is_sorted(), "a sender's transfers arrive in order");
        assert!(started.elapsed().as_secs_f64() > 100.0 / RATE_PER_SECOND);
        a.net.stop();
    }

    #[test]
    fn a_peer_that_failed_to_serve_blocks_is_asked_again_later() {
        let funded = Keypair::from_seed([7; 32]);
        let base = base_chain("net-retry", &funded);
        let mut long = base.clone();
        extend(&mut long, 3, 1);
        let a = node(base, &[], |_| {});
        let conn = serve_blocks_up_to(&a.net, &long, 0, usize::MAX);
        conn.send(&Message::Blocks { blocks: vec![] }.encode())
            .unwrap();
        let block = long.tip().unwrap();
        conn.send(&Message::NewBlock { block }.encode()).unwrap();
        conn.set_idle_timeout(Duration::from_secs(3));
        let asked = std::iter::from_fn(|| conn.recv().ok())
            .any(|bytes| matches!(Message::decode(&bytes), Ok(Message::GetHeaders { .. })));
        assert!(asked, "a new announcement starts a new sync");
        a.net.stop();
    }
}
