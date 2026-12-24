//! The API gateway: the only process that faces the public network. It forwards a fixed
//! whitelist of routes to the node over RPC, rate-limits per client address and bounds request
//! sizes. It holds no chain data and no keys; operator routes (`/mine`, `/peers`) never pass.

use crate::events::{self, Event, Hub};
use crate::http::{self, Cors, ReadError, SlotGuard, Slots, error_body, write_response};
use crate::httpc;
use crate::metrics;
use crate::places::{Place, Places};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, Once};
use std::time::{Duration, Instant};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const MAX_TRACKED_CLIENTS: usize = 10_000;
const MAX_EVENT_STREAMS: usize = 256;
const MAX_EVENT_STREAMS_PER_CLIENT: usize = 8;
/// Pauses between attempts to reach the node's event stream.
const RECONNECT_FIRST: Duration = Duration::from_secs(1);
const RECONNECT_LONGEST: Duration = Duration::from_secs(30);

#[derive(Clone, Debug)]
pub struct GatewayConfig {
    pub listen: SocketAddr,
    pub upstream: String,
    /// Serve the mining routes (`GET /mining-job`, `POST /blocks`) for external miners.
    pub allow_mining: bool,
    /// Requests per second refilled into each client's bucket.
    pub rate_per_sec: f64,
    /// Bucket size (the burst a client may send at once).
    pub burst: f64,
    /// Take the client address from the last `X-Forwarded-For` entry (set only behind a proxy
    /// you control; otherwise clients could pick their own address).
    pub trust_proxy: bool,
    /// Web origins that may use the API from a browser.
    pub cors: Cors,
    pub max_connections: usize,
    pub max_per_client: usize,
    /// Where to serve metrics; never the public address.
    pub metrics_listen: Option<SocketAddr>,
    /// MMDB file with the countries of IP addresses, to count web miners per country.
    pub places_db: Option<PathBuf>,
    /// `host:port` of the faucet, if the network has one.
    pub faucet: Option<String>,
}

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == format!("--{name}"))
        .map(|pair| pair[1].as_str())
}

fn has(args: &[String], name: &str) -> bool {
    args.iter().any(|a| a == &format!("--{name}"))
}

pub fn config_from(args: &[String], env: &dyn Fn(&str) -> Option<String>) -> R<GatewayConfig> {
    let pick = |flag: &str, name: &str| {
        arg(args, flag)
            .map(str::to_owned)
            .or_else(|| env(name).filter(|v| !v.is_empty()))
    };
    let listen: SocketAddr = pick("listen", "GATEWAY_BIND")
        .unwrap_or_else(|| "127.0.0.1:8080".to_owned())
        .parse()
        .map_err(|_| "gateway listen address must be host:port")?;
    let number = |flag: &str, name: &str, default: f64| -> R<f64> {
        match pick(flag, name) {
            Some(v) => {
                let n: f64 = v.parse().map_err(|_| format!("{flag} must be a number"))?;
                if n.is_finite() && n > 0.0 {
                    Ok(n)
                } else {
                    Err(format!("{flag} must be positive").into())
                }
            }
            None => Ok(default),
        }
    };
    let count = |flag: &str, name: &str, default: usize| -> R<usize> {
        match pick(flag, name).map(|v| v.parse::<usize>()) {
            Some(Ok(n)) if n > 0 => Ok(n),
            Some(_) => Err(format!("{flag} must be a positive whole number").into()),
            None => Ok(default),
        }
    };
    let flag_on = |flag: &str, name: &str| {
        has(args, flag) || matches!(env(name).as_deref(), Some("1" | "true" | "yes" | "on"))
    };
    Ok(GatewayConfig {
        listen,
        upstream: match pick("upstream", "UPSTREAM") {
            Some(address) => address,
            None => crate::config::local_api(env)?,
        },
        allow_mining: flag_on("allow-mining", "GATEWAY_ALLOW_MINING"),
        rate_per_sec: number("rate", "GATEWAY_RATE", 20.0)?,
        burst: number("burst", "GATEWAY_BURST", 60.0)?,
        trust_proxy: flag_on("trust-proxy", "GATEWAY_TRUST_PROXY"),
        cors: Cors::parse(
            &pick("cors-origins", "GATEWAY_CORS_ORIGINS").unwrap_or_else(|| "*".to_owned()),
        )?,
        max_connections: count("max-connections", "GATEWAY_MAX_CONNECTIONS", 512)?,
        max_per_client: count("max-per-client", "GATEWAY_MAX_PER_CLIENT", 32)?,
        metrics_listen: pick("metrics", "GATEWAY_METRICS_BIND")
            .map(|v| v.parse())
            .transpose()
            .map_err(|_| "gateway metrics address must be host:port")?,
        places_db: pick("places", "PLACES_DB").map(PathBuf::from),
        faucet: pick("faucet", "FAUCET"),
    })
}

/// The public API: method, route, and whether it is served only with mining enabled.
/// `openapi.json` describes exactly these routes.
const PUBLIC_ROUTES: &[(&str, &str, bool)] = &[
    ("GET", "/health", false),
    ("GET", "/status", false),
    ("GET", "/block", false),
    ("GET", "/blocks", false),
    ("GET", "/address", false),
    ("GET", "/network", false),
    ("GET", "/balance", false),
    ("GET", "/nonce", false),
    ("GET", "/pending", false),
    ("GET", "/pool-status", false),
    ("GET", "/chain-params", false),
    ("GET", "/state-proof", false),
    ("GET", "/transaction", false),
    ("GET", "/events", false),
    ("POST", "/transactions", false),
    ("GET", "/faucet", false),
    ("POST", "/faucet", false),
    ("GET", "/mining-job", true),
    ("POST", "/blocks", true),
];

const OPENAPI: &str = include_str!("openapi.json");

/// Which requests may reach the node. Everything else is answered with 404 here.
pub fn route_allowed(method: &str, route: &str, allow_mining: bool) -> bool {
    PUBLIC_ROUTES
        .iter()
        .any(|(m, r, mining)| *m == method && *r == route && (allow_mining || !mining))
}

/// The route as a metrics label; clients cannot invent new ones.
fn route_label(route: &str) -> &'static str {
    PUBLIC_ROUTES
        .iter()
        .find(|(_, known, _)| *known == route)
        .map_or("other", |(_, known, _)| known)
}

/// The node's name for a public target: `/v1/status` is `/status` there. The plain form is
/// still accepted for clients from before the API had versions.
fn unversioned(target: &str) -> &str {
    match target.strip_prefix("/v1") {
        Some(rest) if rest.starts_with('/') => rest,
        _ => target,
    }
}

/// The address that limits count for. One IPv6 user usually has a whole /64 network.
fn limit_key(ip: IpAddr) -> IpAddr {
    match ip.to_canonical() {
        IpAddr::V6(v6) => {
            let mut segments = v6.segments();
            segments[4..].fill(0);
            IpAddr::from(segments)
        }
        v4 => v4,
    }
}

/// Per-client token buckets.
pub struct RateLimiter {
    rate: f64,
    burst: f64,
    buckets: HashMap<IpAddr, (f64, Instant)>,
}

impl RateLimiter {
    pub fn new(rate: f64, burst: f64) -> RateLimiter {
        RateLimiter {
            rate,
            burst,
            buckets: HashMap::new(),
        }
    }

    pub fn allow(&mut self, client: IpAddr, now: Instant) -> bool {
        if self.buckets.len() >= MAX_TRACKED_CLIENTS && !self.buckets.contains_key(&client) {
            // Forget buckets that have refilled completely; they carry no information.
            let (rate, burst) = (self.rate, self.burst);
            self.buckets.retain(|_, (tokens, seen)| {
                *tokens + now.saturating_duration_since(*seen).as_secs_f64() * rate < burst
            });
            if self.buckets.len() >= MAX_TRACKED_CLIENTS {
                return false;
            }
        }
        let entry = self.buckets.entry(client).or_insert((self.burst, now));
        let elapsed = now.saturating_duration_since(entry.1).as_secs_f64();
        entry.0 = (entry.0 + elapsed * self.rate).min(self.burst);
        entry.1 = now;
        if entry.0 >= 1.0 {
            entry.0 -= 1.0;
            true
        } else {
            false
        }
    }
}

/// A web miner asks for a new job at least every 30 seconds; after this it has left.
const MINER_PATIENCE: Duration = Duration::from_secs(90);

/// Browsers that mine right now, known only by address and only in memory. The public sees a
/// number per country.
struct WebMiners {
    places: Places,
    seen: Mutex<HashMap<IpAddr, (Instant, Option<Place>)>>,
}

impl WebMiners {
    fn new(places_db: Option<PathBuf>) -> WebMiners {
        WebMiners {
            places: Places::new(places_db),
            seen: Mutex::default(),
        }
    }

    fn note(&self, client: IpAddr, address: IpAddr, now: Instant) {
        let mut seen = self.seen.lock().unwrap();
        if let Some(known) = seen.get_mut(&client) {
            known.0 = now;
            return;
        }
        Self::forget_gone(&mut seen, now);
        if seen.len() < MAX_TRACKED_CLIENTS {
            seen.insert(client, (now, self.places.lookup(address)));
        }
    }

    fn forget_gone(seen: &mut HashMap<IpAddr, (Instant, Option<Place>)>, now: Instant) {
        seen.retain(|_, (at, _)| now.saturating_duration_since(*at) < MINER_PATIENCE);
    }

    /// Miners per country, the largest number first. `code` is null where it is unknown.
    fn per_country(&self, now: Instant) -> serde_json::Value {
        let mut seen = self.seen.lock().unwrap();
        Self::forget_gone(&mut seen, now);
        let mut counts: HashMap<(Option<&String>, Option<&String>), u64> = HashMap::new();
        for (_, place) in seen.values() {
            let place = place.as_ref();
            let key = (
                place.and_then(|p| p.code.as_ref()),
                place.and_then(|p| p.country.as_ref()),
            );
            *counts.entry(key).or_default() += 1;
        }
        let mut counts: Vec<_> = counts.into_iter().collect();
        counts.sort_by_key(|(key, count)| (std::cmp::Reverse(*count), *key));
        counts
            .into_iter()
            .map(|((code, country), count)| {
                serde_json::json!({"code": code, "country": country, "count": count})
            })
            .collect()
    }
}

/// The event streams of all clients, fed by one stream from the node.
struct Live {
    hub: Hub,
    streams: Slots,
    upstream: String,
    started: Once,
}

impl Live {
    fn new(upstream: String) -> Live {
        Live {
            hub: Hub::new(MAX_EVENT_STREAMS),
            streams: Slots::new(MAX_EVENT_STREAMS, MAX_EVENT_STREAMS_PER_CLIENT),
            upstream,
            started: Once::new(),
        }
    }

    /// Follows the node from the first subscriber on, for as long as the process runs.
    fn start(&self) {
        self.started.call_once(|| {
            let (hub, upstream) = (self.hub.clone(), self.upstream.clone());
            std::thread::spawn(move || {
                let mut pause = RECONNECT_FIRST;
                loop {
                    let mut heard = false;
                    let result = follow_node(&upstream, |event| {
                        heard = true;
                        hub.publish(event);
                    });
                    if heard {
                        pause = RECONNECT_FIRST;
                    }
                    let reason = result.map_or_else(|e| e.to_string(), |()| "closed".to_owned());
                    eprintln!("gateway: event stream of {upstream} ended: {reason}");
                    std::thread::sleep(pause);
                    pause = (pause * 2).min(RECONNECT_LONGEST);
                }
            });
        });
    }
}

/// Reads the node's event stream until it ends. It opens with the current tip, so clients are up
/// to date again after a reconnect.
fn follow_node(upstream: &str, mut on_event: impl FnMut(Event)) -> std::io::Result<()> {
    let mut stream = httpc::connect(upstream, Duration::from_secs(10))?;
    stream.set_read_timeout(Some(3 * events::HEARTBEAT))?;
    stream.write_all(
        format!("GET /events HTTP/1.1\r\nHost: {upstream}\r\nConnection: close\r\n\r\n").as_bytes(),
    )?;
    let mut lines = BufReader::new(stream).lines();
    let status = lines.next().transpose()?.unwrap_or_default();
    if status.split_whitespace().nth(1) != Some("200") {
        return Err(std::io::Error::other(format!("node answered '{status}'")));
    }
    for line in lines {
        if let Some(event) = events::parse_line(&line?) {
            on_event(event);
        }
    }
    Ok(())
}

/// Watches one transaction for an event stream.
struct TransactionWatch {
    upstream: String,
    target: String,
    last: Vec<u8>,
    done: bool,
}

impl TransactionWatch {
    /// The status as an event if it changed since the last call.
    fn poll(&mut self) -> Option<String> {
        if self.done {
            return None;
        }
        let timeout = Duration::from_secs(10);
        let response = httpc::request(&self.upstream, "GET", &self.target, None, timeout).ok()?;
        // 404 carries the status "unknown"
        if !matches!(response.status, 200 | 404) || response.body == self.last {
            return None;
        }
        let mut status: serde_json::Value = serde_json::from_slice(&response.body).ok()?;
        // Whoever watches a transaction knows it, and it is 8 KiB.
        status.as_object_mut()?.remove("transaction");
        self.done = status["confirmations"].as_u64() >= Some(crate::CONFIRMATIONS_REQUIRED);
        self.last = response.body;
        Some(format!("event: transaction\ndata: {status}\n\n"))
    }
}

/// The `tx` parameter of an event stream: absent, or a transaction hash.
fn watched_transaction(target: &str) -> Result<Option<&str>, ()> {
    let query = target.split_once('?').map_or("", |(_, query)| query);
    let Some(hash) = query.split('&').find_map(|pair| pair.strip_prefix("tx=")) else {
        return Ok(None);
    };
    if hash.len() == 64 && hash.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(Some(hash))
    } else {
        Err(())
    }
}

fn client_address(request: &http::Request, peer: IpAddr, trust_proxy: bool) -> IpAddr {
    if trust_proxy
        && let Some(list) = request.header("x-forwarded-for")
        && let Some(last) = list.rsplit(',').next()
        && let Ok(ip) = last.trim().parse::<IpAddr>()
    {
        return ip;
    }
    peer
}

/// What all connections of a gateway share.
struct Shared {
    config: GatewayConfig,
    limiter: Mutex<RateLimiter>,
    live: Live,
    metrics: Arc<metrics::Gateway>,
    large: Slots,
    miners: WebMiners,
}

fn handle(mut stream: TcpStream, mut slot: SlotGuard, shared: &Shared) {
    let Shared {
        config,
        limiter,
        live,
        metrics,
        large,
        miners,
    } = shared;
    let peer = stream
        .peer_addr()
        .map(|a| a.ip())
        .unwrap_or(IpAddr::from([0, 0, 0, 0]));
    // Without a proxy the client is known now, before it can keep us waiting.
    let claimed = config.trust_proxy || slot.claim(limit_key(peer));
    let read = if claimed {
        http::read_head(&mut stream, http::REQUEST_DEADLINE)
    } else {
        Err(ReadError::Closed)
    };
    let origin = read.as_ref().ok().and_then(|h| h.request.header("origin"));
    let cors = config.cors.headers(origin);
    let from_browser = origin.is_some();
    let label = read.as_ref().map_or("other", |head| {
        let target = unversioned(&head.request.target);
        route_label(target.split('?').next().unwrap_or("/"))
    });
    let unread = read.as_ref().map_or(true, |head| head.length > 0);
    let reply = |stream: &mut TcpStream, status: u16, body: &[u8], extra: &str| {
        metrics.count(label, status);
        let _ = write_response(
            stream,
            status,
            "application/json",
            body,
            &format!("{cors}{extra}"),
        );
    };
    // For answers given before the body was read.
    let refuse = |mut stream: TcpStream, status: u16, message: &str, extra: &str| {
        reply(&mut stream, status, &error_body(message), extra);
        if unread {
            http::close_unread(stream, http::REFUSAL_PATIENCE);
        }
    };
    let retry = "Retry-After: 1\r\n";
    let head = match read {
        Ok(head) => head,
        Err(_) if !claimed => return refuse(stream, 429, "too many connections", retry),
        Err(error) => {
            if let Some((status, message)) = error.response() {
                refuse(stream, status, message, "");
            }
            return;
        }
    };
    let address = client_address(&head.request, peer, config.trust_proxy);
    let client = limit_key(address);
    if config.trust_proxy && !slot.claim(client) {
        return refuse(stream, 429, "too many connections", retry);
    }
    if head.request.method == "OPTIONS" {
        return reply(&mut stream, 204, b"", "");
    }
    if !limiter.lock().unwrap().allow(client, Instant::now()) {
        metrics.count_rate_limited();
        return refuse(stream, 429, "rate limit exceeded", retry);
    }
    let is_get = head.request.method == "GET";
    if is_get && head.request.target == "/v1/openapi.json" {
        return reply(&mut stream, 200, OPENAPI.as_bytes(), "");
    }
    let route = unversioned(&head.request.target)
        .split('?')
        .next()
        .unwrap_or("/");
    if !route_allowed(&head.request.method, route, config.allow_mining) {
        return if is_get || head.request.method == "POST" {
            refuse(stream, 404, "route not found", "")
        } else {
            refuse(stream, 405, "method not allowed", "")
        };
    }
    let mut upstream = &config.upstream;
    if route == "/faucet" {
        match &config.faucet {
            Some(faucet) => upstream = faucet,
            None => return refuse(stream, 404, "this network has no faucet", ""),
        }
        // Browsers send this type to another origin only after asking us. Any website could
        // use up the coins of its visitors otherwise.
        let is_json = head.request.header("content-type").is_some_and(|value| {
            let kind = value.split(';').next().unwrap_or("").trim();
            kind.eq_ignore_ascii_case("application/json")
        });
        if !is_get && !is_json {
            return refuse(stream, 415, "the body must be application/json", "");
        }
    }
    // Held until the request is finished, because the body stays in memory that long.
    let mut _large = None;
    match head.is_large(config.allow_mining) {
        Ok(false) => {}
        Ok(true) => {
            _large = large
                .enter()
                .and_then(|mut place| place.claim(client).then_some(place));
            if _large.is_none() {
                return refuse(stream, 503, "too many large uploads", retry);
            }
        }
        Err(_) => return refuse(stream, 413, "request too large", ""),
    }
    let request = match head.read_body(&mut stream) {
        Ok(request) => request,
        Err(error) => {
            if let Some((status, message)) = error.response() {
                refuse(stream, status, message, "");
            }
            return;
        }
    };
    let target = unversioned(&request.target);
    let route = target.split('?').next().unwrap_or("/");
    if route == "/events" {
        let Ok(hash) = watched_transaction(target) else {
            let body = error_body("tx must be 64 hex characters");
            return reply(&mut stream, 400, &body, "");
        };
        let place = live
            .streams
            .enter()
            .and_then(|mut place| place.claim(client).then_some(place));
        let Some((_place, (subscription, latest))) = place.zip(live.hub.subscribe()) else {
            let body = error_body("too many event streams");
            return reply(&mut stream, 429, &body, "Retry-After: 30\r\n");
        };
        metrics.count(label, 200);
        live.start();
        drop(slot);
        let mut watch = hash.map(|hash| TransactionWatch {
            upstream: config.upstream.clone(),
            target: format!("/transaction?hash={hash}"),
            last: Vec::new(),
            done: false,
        });
        let _ = events::stream_events(&mut stream, &subscription, latest, &cors, || {
            watch.as_mut().and_then(TransactionWatch::poll)
        });
        return;
    }
    let body = (request.method == "POST").then_some(request.body.as_slice());
    // Only the faucet has to know who asks.
    let (headers, unavailable) = match route {
        "/faucet" => (
            format!("X-Forwarded-For: {address}\r\n"),
            "faucet unavailable",
        ),
        _ => (String::new(), "node unavailable"),
    };
    match httpc::request_with(
        upstream,
        &request.method,
        target,
        body,
        &headers,
        Duration::from_secs(10),
    ) {
        Ok(mut response) => {
            // Only browsers send an origin.
            if route == "/mining-job" && response.status == 200 && from_browser {
                miners.note(client, address, Instant::now());
            }
            if route == "/network"
                && let Ok(mut view) = serde_json::from_slice::<serde_json::Value>(&response.body)
                && let Some(view_fields) = view.as_object_mut()
            {
                let count = miners.per_country(Instant::now());
                view_fields.insert("web_miners".to_owned(), count);
                response.body = view.to_string().into_bytes();
            }
            reply(&mut stream, response.status, &response.body, "")
        }
        Err(error) => {
            eprintln!("gateway: upstream {upstream} failed: {error}");
            reply(&mut stream, 502, &error_body(unavailable), "")
        }
    }
}

/// Accepts connections forever on `listener`, and serves metrics on the other one if given.
pub fn serve(listener: TcpListener, metrics_listener: Option<TcpListener>, config: GatewayConfig) {
    let limiter = Mutex::new(RateLimiter::new(config.rate_per_sec, config.burst));
    let slots = Slots::new(config.max_connections, config.max_per_client);
    let live = Live::new(config.upstream.clone());
    let large = Slots::new(http::MAX_LARGE_BODIES, 1);
    let metrics = Arc::new(metrics::Gateway::default());
    let miners = WebMiners::new(config.places_db.clone());
    if let Some(listener) = metrics_listener {
        let (metrics, slots, streams) = (Arc::clone(&metrics), slots.clone(), live.streams.clone());
        std::thread::spawn(move || {
            http::serve(listener, Slots::new(16, 16), move |mut stream, _slot| {
                let read = http::read_request(&mut stream, http::REQUEST_DEADLINE);
                let Ok(request) = read else {
                    return;
                };
                let _ = if (request.method.as_str(), request.target.as_str()) == ("GET", "/metrics")
                {
                    let text = metrics.render(slots.used(), streams.used());
                    write_response(&mut stream, 200, metrics::CONTENT_TYPE, text.as_bytes(), "")
                } else {
                    let body = error_body("route not found");
                    write_response(&mut stream, 404, "application/json", &body, "")
                };
            })
        });
    }
    let shared = Shared {
        config,
        limiter,
        live,
        metrics,
        large,
        miners,
    };
    http::serve(listener, slots, move |stream, slot| {
        handle(stream, slot, &shared)
    });
}

pub fn run(args: &[String]) -> R<()> {
    let config = config_from(args, &|name| std::env::var(name).ok())?;
    let listener = TcpListener::bind(config.listen)?;
    println!(
        "Gateway listening on http://{} -> node {} (mining routes {}, {}/s burst {})",
        listener.local_addr()?,
        config.upstream,
        if config.allow_mining { "on" } else { "off" },
        config.rate_per_sec,
        config.burst
    );
    let metrics = config.metrics_listen.map(TcpListener::bind).transpose()?;
    serve(listener, metrics, config);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::MAX_BODY_BYTES;
    use std::io::Read;

    /// A stand-in node: answers every request with a JSON echo of the request line and body.
    fn fake_node() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let Ok(request) = http::read_head(&mut stream, http::REQUEST_DEADLINE)
                    .and_then(|head| head.read_body(&mut stream))
                else {
                    continue;
                };
                let line = format!("{} {} HTTP/1.1", request.method, request.target);
                log.lock().unwrap().push(line.clone());
                let body = serde_json::to_vec(&serde_json::json!({"upstream_saw": line})).unwrap();
                let _ = write!(
                    stream,
                    "HTTP/1.1 200 OK\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(&body);
            }
        });
        (addr, seen)
    }

    fn start(upstream: String, tweak: impl FnOnce(&mut GatewayConfig)) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let mut config = GatewayConfig {
            listen: listener.local_addr().unwrap(),
            upstream,
            allow_mining: false,
            rate_per_sec: 1000.0,
            burst: 1000.0,
            trust_proxy: false,
            cors: Cors::Any,
            max_connections: 100,
            max_per_client: 100,
            metrics_listen: None,
            places_db: Some(crate::places::tests::test_file()),
            faucet: None,
        };
        tweak(&mut config);
        std::thread::spawn(move || serve(listener, None, config));
        addr
    }

    fn call(addr: &str, method: &str, target: &str, body: &[u8]) -> (u16, String) {
        let r = httpc::request(addr, method, target, Some(body), Duration::from_secs(3)).unwrap();
        (r.status, String::from_utf8_lossy(&r.body).into_owned())
    }

    #[test]
    fn the_whitelist_has_no_operator_routes() {
        for route in [
            "/status",
            "/block",
            "/balance",
            "/nonce",
            "/pending",
            "/chain-params",
            "/state-proof",
            "/transaction",
            "/health",
            "/pool-status",
            "/blocks",
            "/address",
            "/network",
        ] {
            assert!(route_allowed("GET", route, false), "{route}");
        }
        assert!(route_allowed("POST", "/transactions", false));
        for (method, route) in [("GET", "/mining-job"), ("POST", "/blocks")] {
            assert!(!route_allowed(method, route, false));
            assert!(route_allowed(method, route, true));
        }
        for (method, route) in [
            ("POST", "/mine"),
            ("GET", "/peers"),
            ("GET", "/mine"),
            ("POST", "/peers"),
            ("GET", "/"),
            ("DELETE", "/status"),
            ("GET", "/status/../peers"),
        ] {
            assert!(!route_allowed(method, route, true), "{method} {route}");
        }
    }

    #[test]
    fn allowed_requests_are_forwarded_and_others_never_reach_the_node() {
        let (node, seen) = fake_node();
        let gateway = start(node, |_| {});
        let (status, body) = call(&gateway, "GET", "/balance?address=ab", b"");
        assert_eq!(status, 200);
        assert!(body.contains("GET /balance?address=ab HTTP/1.1"), "{body}");
        let (status, body) = call(&gateway, "POST", "/transactions", b"{\"x\":1}");
        assert_eq!(status, 200, "{body}");
        for (method, route) in [
            ("POST", "/mine?address=aa"),
            ("GET", "/peers"),
            ("POST", "/blocks"),
            ("GET", "/mining-job?address=aa"),
        ] {
            let (status, _) = call(&gateway, method, route, b"");
            assert_eq!(status, 404, "{method} {route}");
        }
        let (status, _) = call(&gateway, "DELETE", "/status", b"");
        assert_eq!(status, 405);
        let lines = seen.lock().unwrap().clone();
        assert_eq!(
            lines.len(),
            2,
            "only the two allowed requests reached the node: {lines:?}"
        );
    }

    #[test]
    fn mining_routes_open_only_when_enabled() {
        let (node, seen) = fake_node();
        let gateway = start(node, |c| c.allow_mining = true);
        assert_eq!(call(&gateway, "GET", "/mining-job?address=aa", b"").0, 200);
        assert_eq!(call(&gateway, "POST", "/blocks", b"{}").0, 200);
        assert_eq!(
            call(&gateway, "POST", "/mine", b"").0,
            404,
            "/mine never passes"
        );
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn clients_are_rate_limited_independently() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| {
            c.burst = 3.0;
            c.rate_per_sec = 0.001;
            c.trust_proxy = true;
        });
        let with_ip = |ip: &str| {
            let mut stream = TcpStream::connect(&gateway).unwrap();
            write!(
                stream,
                "GET /status HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: spoofed, {ip}\r\n\r\n"
            )
            .unwrap();
            let mut text = String::new();
            stream.read_to_string(&mut text).unwrap();
            text.split_whitespace()
                .nth(1)
                .unwrap()
                .parse::<u16>()
                .unwrap()
        };
        let a: Vec<u16> = (0..5).map(|_| with_ip("10.0.0.1")).collect();
        assert_eq!(a, [200, 200, 200, 429, 429]);
        assert_eq!(
            with_ip("10.0.0.2"),
            200,
            "another client has its own bucket"
        );
    }

    #[test]
    fn the_token_bucket_refills_over_time() {
        let mut limiter = RateLimiter::new(2.0, 2.0);
        let ip: IpAddr = "192.0.2.1".parse().unwrap();
        let t0 = Instant::now();
        assert!(limiter.allow(ip, t0));
        assert!(limiter.allow(ip, t0));
        assert!(!limiter.allow(ip, t0));
        assert!(limiter.allow(ip, t0 + Duration::from_millis(600)));
        assert!(!limiter.allow(ip, t0 + Duration::from_millis(600)));
        assert!(limiter.allow(ip, t0 + Duration::from_secs(10)));
    }

    #[test]
    fn oversized_bodies_and_a_dead_node_are_handled() {
        let (node, _) = fake_node();
        let gateway = start(node, |_| {});
        let big = vec![b'a'; MAX_BODY_BYTES + 1];
        assert_eq!(call(&gateway, "POST", "/transactions", &big).0, 413);
        let dead = TcpListener::bind("127.0.0.1:0").unwrap();
        let dead_addr = dead.local_addr().unwrap().to_string();
        drop(dead);
        let gateway = start(dead_addr, |_| {});
        let (status, body) = call(&gateway, "GET", "/status", b"");
        assert_eq!(status, 502);
        assert!(body.contains("node unavailable"));
    }

    #[test]
    fn preflight_is_answered_locally_with_cors_headers() {
        let gateway = start("127.0.0.1:1".to_owned(), |_| {});
        let mut stream = TcpStream::connect(&gateway).unwrap();
        write!(stream, "OPTIONS /transactions HTTP/1.1\r\nHost: x\r\n\r\n").unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        assert!(text.starts_with("HTTP/1.1 204"), "{text}");
        assert!(text.contains("Access-Control-Allow-Origin: *"));
    }

    #[test]
    fn configuration_comes_from_flags_then_environment() {
        let env = |name: &str| match name {
            "UPSTREAM" => Some("node:8081".to_owned()),
            "GATEWAY_BIND" => Some("0.0.0.0:8080".to_owned()),
            "GATEWAY_ALLOW_MINING" => Some("1".to_owned()),
            _ => None,
        };
        let c = config_from(&[], &env).unwrap();
        assert_eq!(c.upstream, "node:8081");
        assert_eq!(c.listen.port(), 8080);
        assert!(c.allow_mining && !c.trust_proxy);
        let args: Vec<String> = ["--upstream", "other:1", "--rate", "5", "--trust-proxy"]
            .map(String::from)
            .to_vec();
        let c = config_from(&args, &env).unwrap();
        assert_eq!(c.upstream, "other:1");
        assert_eq!(c.rate_per_sec, 5.0);
        assert!(c.trust_proxy);
        assert!(config_from(&["--rate".into(), "0".into()], &env).is_err());
        assert!(config_from(&["--listen".into(), "nope".into()], &env).is_err());
    }

    #[test]
    fn a_foreign_origin_gets_no_cors_header() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| {
            c.cors = Cors::parse("https://wallet.example").unwrap();
        });
        let with_origin = |origin: &str| {
            let mut stream = TcpStream::connect(&gateway).unwrap();
            write!(
                stream,
                "GET /status HTTP/1.1\r\nHost: x\r\nOrigin: {origin}\r\n\r\n"
            )
            .unwrap();
            let mut text = String::new();
            stream.read_to_string(&mut text).unwrap();
            text
        };
        assert!(
            with_origin("https://wallet.example")
                .contains("Access-Control-Allow-Origin: https://wallet.example\r\n")
        );
        assert!(!with_origin("https://evil.example").contains("Access-Control-Allow-Origin"));
    }

    #[test]
    fn idle_connections_cannot_take_every_slot() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| c.max_connections = 2);
        let idle: Vec<_> = (0..2)
            .map(|_| TcpStream::connect(&gateway).unwrap())
            .collect();
        let becomes = |status: u16| {
            let until = Instant::now() + Duration::from_secs(8);
            while call(&gateway, "GET", "/status", b"").0 != status {
                assert!(Instant::now() < until, "no {status} in time");
                std::thread::sleep(Duration::from_millis(20));
            }
        };
        becomes(503);
        drop(idle);
        becomes(200);
    }

    #[test]
    fn only_blocks_may_be_large_and_only_with_mining() {
        let (node, _) = fake_node();
        let big = vec![b'a'; MAX_BODY_BYTES + 1];
        let mining = start(node.clone(), |c| c.allow_mining = true);
        assert_eq!(call(&mining, "POST", "/transactions", &big).0, 413);
        assert_ne!(call(&mining, "POST", "/blocks", &big).0, 413);
        let closed = start(node, |_| {});
        assert_eq!(call(&closed, "POST", "/blocks", &big).0, 404);
    }

    #[test]
    fn versioned_and_plain_routes_reach_the_same_upstream_route() {
        let (node, seen) = fake_node();
        let gateway = start(node, |_| {});
        for target in ["/v1/balance?address=ab", "/balance?address=ab"] {
            let (status, body) = call(&gateway, "GET", target, b"");
            assert_eq!(status, 200, "{target}");
            assert!(body.contains("GET /balance?address=ab HTTP/1.1"), "{body}");
        }
        assert_eq!(seen.lock().unwrap().len(), 2);
    }

    #[test]
    fn v1_does_not_expose_operator_routes() {
        let (node, seen) = fake_node();
        let gateway = start(node, |c| c.allow_mining = true);
        for (method, target) in [
            ("POST", "/v1/mine"),
            ("GET", "/v1/peers"),
            ("GET", "/v1/metrics"),
            ("GET", "/v1/v1/status"),
            ("GET", "/v1"),
            ("GET", "/v1status"),
            ("GET", "/v2/status"),
        ] {
            assert_eq!(call(&gateway, method, target, b"").0, 404, "{target}");
        }
        assert!(seen.lock().unwrap().is_empty());
    }

    /// One request as a browser behind a proxy sends it.
    fn browse(addr: &str, target: &str, client: &str, origin: &str) -> String {
        let mut stream = TcpStream::connect(addr).unwrap();
        write!(
            stream,
            "GET {target} HTTP/1.1\r\nHost: x\r\nX-Forwarded-For: {client}\r\n{origin}Connection: close\r\n\r\n"
        )
        .unwrap();
        let mut text = String::new();
        stream.read_to_string(&mut text).unwrap();
        text.split_once("\r\n\r\n").unwrap().1.to_owned()
    }

    #[test]
    fn browsers_that_mine_are_counted_per_country() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| {
            c.allow_mining = true;
            c.trust_proxy = true;
        });
        let origin = "Origin: https://miner.example\r\n";
        for client in ["10.213.7.12", "10.213.7.12", "10.213.7.11", "127.0.0.9"] {
            browse(&gateway, "/v1/mining-job?address=aa", client, origin);
        }
        browse(&gateway, "/v1/mining-job?address=aa", "127.0.0.8", origin);
        browse(&gateway, "/v1/mining-job?address=aa", "192.0.2.1", origin);
        // a miner that is not a web page
        browse(&gateway, "/v1/mining-job?address=aa", "10.213.7.13", "");
        let body = browse(&gateway, "/v1/network", "192.0.2.9", origin);
        let view: serde_json::Value = serde_json::from_str(&body).unwrap();
        let expected = serde_json::json!([
            {"code": "IS", "country": "Iceland", "count": 2},
            {"code": null, "country": null, "count": 1},
            {"code": "BR", "country": "Brazil", "count": 1},
            {"code": "TR", "country": "Türkiye", "count": 1},
        ]);
        assert_eq!(view["web_miners"], expected);
        assert!(view["upstream_saw"].as_str().unwrap().contains("/network"));
        assert!(
            !body.contains("10.213") && !body.contains("127.0.0"),
            "{body}"
        );
    }

    #[test]
    fn a_web_miner_that_stops_asking_is_forgotten() {
        let miners = WebMiners::new(None);
        let start = Instant::now();
        let ip = |last| IpAddr::from([192, 0, 2, last]);
        miners.note(ip(1), ip(1), start);
        miners.note(ip(2), ip(2), start);
        let later = start + Duration::from_secs(60);
        miners.note(ip(1), ip(1), later);
        assert_eq!(miners.per_country(later)[0]["count"], 2);
        let gone = start + MINER_PATIENCE;
        assert_eq!(miners.per_country(gone)[0]["count"], 1);
        assert_eq!(miners.seen.lock().unwrap().len(), 1);
    }

    /// Status and body of a request with these header lines.
    fn call_with(addr: &str, method: &str, headers: &str, body: &str) -> (u16, String) {
        let mut stream = TcpStream::connect(addr).unwrap();
        let length = body.len();
        write!(
            stream,
            "{method} /v1/faucet HTTP/1.1\r\n{headers}Content-Length: {length}\r\n\r\n{body}"
        )
        .unwrap();
        let mut answer = String::new();
        stream.read_to_string(&mut answer).unwrap();
        let status = answer[9..12].parse().unwrap();
        (status, answer.split_once("\r\n\r\n").unwrap().1.to_owned())
    }

    /// Answers with the client that the gateway names, and the request line.
    fn fake_faucet() -> String {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let request = http::read_request(&mut stream, http::REQUEST_DEADLINE).unwrap();
                let client = request.header("x-forwarded-for").unwrap_or("nobody");
                let text = format!("{} {} for {client}", request.method, request.target);
                let _ = write_response(&mut stream, 409, "text/plain", text.as_bytes(), "");
            }
        });
        addr
    }

    const JSON: &str = "Content-Type: application/json; charset=utf-8\r\n";

    #[test]
    fn the_faucet_learns_who_asks_and_the_node_nothing() {
        let (node, seen) = fake_node();
        let faucet = Some(fake_faucet());
        let direct = start(node.clone(), |c| c.faucet = faucet.clone());
        let forged = format!("{JSON}X-Forwarded-For: 203.0.113.9\r\n");
        assert_eq!(
            call_with(&direct, "GET", "", ""),
            (409, "GET /faucet for 127.0.0.1".to_owned())
        );
        assert_eq!(
            call_with(&direct, "POST", &forged, "{}"),
            (409, "POST /faucet for 127.0.0.1".to_owned())
        );
        let behind_proxy = start(node, |c| {
            c.faucet = faucet.clone();
            c.trust_proxy = true;
        });
        let forged = format!("{JSON}X-Forwarded-For: 203.0.113.9, 198.51.100.7\r\n");
        assert_eq!(
            call_with(&behind_proxy, "POST", &forged, "{}"),
            (409, "POST /faucet for 198.51.100.7".to_owned())
        );
        assert!(seen.lock().unwrap().is_empty());
    }

    #[test]
    fn a_foreign_website_cannot_ask_for_its_visitors() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| c.faucet = Some(fake_faucet()));
        for kind in ["", "Content-Type: text/plain\r\n"] {
            assert_eq!(call_with(&gateway, "POST", kind, "{}").0, 415, "{kind}");
        }
    }

    #[test]
    fn a_missing_faucet_is_not_a_missing_node() {
        let (node, seen) = fake_node();
        let without = start(node.clone(), |_| {});
        for method in ["GET", "POST"] {
            let (status, body) = call_with(&without, method, JSON, "{}");
            assert_eq!(status, 404);
            assert!(body.contains("no faucet"), "{body}");
        }
        assert!(seen.lock().unwrap().is_empty());
        let dead = start(node, |c| c.faucet = Some("127.0.0.1:1".to_owned()));
        let (status, body) = call_with(&dead, "GET", "", "");
        assert_eq!(status, 502);
        assert!(body.contains("faucet unavailable"), "{body}");
        assert_eq!(call(&dead, "GET", "/v1/status", b"").0, 200);
    }

    #[test]
    fn openapi_lists_exactly_the_public_routes() {
        let gateway = start("127.0.0.1:1".to_owned(), |_| {});
        let (status, body) = call(&gateway, "GET", "/v1/openapi.json", b"");
        assert_eq!(status, 200);
        let api: serde_json::Value = serde_json::from_str(&body).unwrap();
        assert!(api["openapi"].as_str().unwrap().starts_with("3.1"));
        assert_eq!(api["servers"][0]["url"], "/v1");
        let mut described: Vec<(String, String)> = Vec::new();
        for (path, item) in api["paths"].as_object().unwrap() {
            for method in item.as_object().unwrap().keys() {
                described.push((method.to_uppercase(), path.clone()));
            }
        }
        let mut served: Vec<(String, String)> = PUBLIC_ROUTES
            .iter()
            .map(|(method, route, _)| (method.to_string(), route.to_string()))
            .collect();
        described.sort();
        served.sort();
        assert_eq!(described, served);
        // every reference points at something
        let mut rest = body.as_str();
        while let Some(at) = rest.find("\"#/") {
            rest = &rest[at + 2..];
            let pointer = &rest[..rest.find('"').unwrap()];
            assert!(api.pointer(pointer).is_some(), "{pointer}");
        }
    }

    /// A node whose events and transaction status the test controls.
    struct EventNode {
        hub: Hub,
        transaction: Arc<Mutex<String>>,
        open: Arc<Mutex<Vec<TcpStream>>>,
    }

    impl EventNode {
        fn start(listener: TcpListener) -> EventNode {
            let node = EventNode {
                hub: Hub::new(8),
                transaction: Arc::new(Mutex::new("{\"status\":\"unknown\"}".to_owned())),
                open: Arc::default(),
            };
            let (hub, transaction) = (node.hub.clone(), Arc::clone(&node.transaction));
            let open = Arc::clone(&node.open);
            let answer = move |mut stream: TcpStream, _slot: SlotGuard| {
                let Ok(request) = http::read_request(&mut stream, http::REQUEST_DEADLINE) else {
                    return;
                };
                if request.target == "/events" {
                    open.lock().unwrap().push(stream.try_clone().unwrap());
                    let (subscription, latest) = hub.subscribe().unwrap();
                    let _ = events::stream_events(&mut stream, &subscription, latest, "", || None);
                } else {
                    let body = transaction.lock().unwrap().clone();
                    let _ =
                        write_response(&mut stream, 200, "application/json", body.as_bytes(), "");
                }
            };
            std::thread::spawn(move || http::serve(listener, Slots::new(50, 50), answer));
            node
        }
    }

    fn block(height: u64) -> Event {
        Event::Block {
            height,
            hash: format!("{height:064x}"),
        }
    }

    /// Opens an event stream and returns its `data:` lines as they arrive.
    fn listen(gateway: &str, target: &str) -> impl FnMut() -> String + use<> {
        let mut stream = TcpStream::connect(gateway).unwrap();
        stream
            .set_read_timeout(Some(Duration::from_secs(10)))
            .unwrap();
        write!(stream, "GET {target} HTTP/1.1\r\n\r\n").unwrap();
        let mut lines = std::io::BufRead::lines(std::io::BufReader::new(stream));
        move || {
            lines
                .by_ref()
                .map(Result::unwrap)
                .find(|line| line.starts_with("data:"))
                .expect("the stream stays open")
        }
    }

    #[test]
    fn transaction_events_follow_status_changes() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let node = EventNode::start(listener);
        node.hub.publish(block(1));
        let gateway = start(addr, |_| {});
        let mut next = listen(&gateway, &format!("/v1/events?tx={}", "ab".repeat(32)));
        let first = [next(), next()].concat();
        assert!(
            first.contains("unknown") && first.contains("\"height\":1"),
            "{first}"
        );
        node.hub.publish(block(2));
        assert!(
            next().contains("\"height\":2"),
            "an unchanged status is not repeated"
        );
        let confirmed = |n: u64| format!("{{\"status\":\"confirmed\",\"confirmations\":{n}}}");
        *node.transaction.lock().unwrap() = confirmed(crate::CONFIRMATIONS_REQUIRED);
        node.hub.publish(block(3));
        // the lookup after block 2 may already have seen the change, so the order is open
        let both = [next(), next()].concat();
        assert!(
            both.contains("\"height\":3") && both.contains("confirmed"),
            "{both}"
        );
        // final: later changes are no longer looked up
        *node.transaction.lock().unwrap() = confirmed(crate::CONFIRMATIONS_REQUIRED + 1);
        node.hub.publish(block(4));
        node.hub.publish(block(5));
        assert!(next().contains("\"height\":4"));
        assert!(next().contains("\"height\":5"));
    }

    #[test]
    fn gateway_reconnects_after_node_restart() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let node = EventNode::start(listener);
        node.hub.publish(block(1));
        let gateway = start(addr, |_| {});
        let mut next = listen(&gateway, "/v1/events");
        assert!(next().contains("\"height\":1"));
        for stream in node.open.lock().unwrap().drain(..) {
            let _ = stream.shutdown(std::net::Shutdown::Both);
        }
        node.hub.publish(block(9));
        assert!(next().contains("\"height\":9"));
    }

    #[test]
    fn invalid_tx_parameter_is_400() {
        let gateway = start("127.0.0.1:1".to_owned(), |_| {});
        for tx in ["", "zz", &"ab".repeat(33), "ab%0d%0aX"] {
            let (status, _) = call(&gateway, "GET", &format!("/v1/events?tx={tx}"), b"");
            assert_eq!(status, 400, "{tx:?}");
        }
    }

    #[test]
    fn event_streams_do_not_use_request_slots() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let node = EventNode::start(listener);
        node.hub.publish(block(1));
        let gateway = start(addr, |c| c.max_connections = 1);
        let mut streams = Vec::new();
        for _ in 0..MAX_EVENT_STREAMS_PER_CLIENT {
            let mut next = listen(&gateway, "/v1/events");
            assert!(next().contains("\"height\":1"));
            streams.push(next);
        }
        assert_eq!(call(&gateway, "GET", "/v1/transaction?hash=aa", b"").0, 200);
        assert_eq!(call(&gateway, "GET", "/v1/events", b"").0, 429);
    }

    /// A gateway with its metrics listener: (public address, metrics address).
    fn start_with_metrics() -> (String, String) {
        let (node, _) = fake_node();
        let public = TcpListener::bind("127.0.0.1:0").unwrap();
        let metrics = TcpListener::bind("127.0.0.1:0").unwrap();
        let addrs = (
            public.local_addr().unwrap().to_string(),
            metrics.local_addr().unwrap().to_string(),
        );
        let env = |name: &str| (name == "UPSTREAM").then(|| node.clone());
        let config = config_from(&[], &env).unwrap();
        std::thread::spawn(move || serve(public, Some(metrics), config));
        addrs
    }

    #[test]
    fn gateway_public_port_has_no_metrics() {
        let (public, metrics) = start_with_metrics();
        assert_eq!(call(&public, "GET", "/metrics", b"").0, 404);
        assert_eq!(call(&public, "GET", "/v1/metrics", b"").0, 404);
        assert_eq!(call(&metrics, "GET", "/metrics", b"").0, 200);
        assert_eq!(call(&metrics, "GET", "/status", b"").0, 404);
        assert!(
            config_from(&[], &|_| None)
                .unwrap()
                .metrics_listen
                .is_none()
        );
    }

    #[test]
    fn unknown_routes_share_one_label() {
        let (public, metrics) = start_with_metrics();
        call(&public, "GET", "/v1/status", b"");
        call(&public, "GET", "/status", b"");
        call(&public, "GET", "/a\"b", b"");
        call(&public, "GET", "/c", b"");
        let text = call(&metrics, "GET", "/metrics", b"").1;
        let requests: Vec<_> = text
            .lines()
            .filter(|l| l.starts_with("weya_gateway_requests_total{"))
            .collect();
        assert_eq!(
            requests,
            [
                "weya_gateway_requests_total{route=\"/status\",status=\"200\"} 2",
                "weya_gateway_requests_total{route=\"other\",status=\"404\"} 2",
            ]
        );
        assert!(text.contains("\nweya_gateway_rate_limited_total 0\n"));
        assert!(text.contains("\nweya_gateway_event_streams 0\n"));
    }

    /// Opens a request as `client` that announces a body but never sends it.
    fn unfinished_post(gateway: &str, client: &str, route: &str, length: usize) -> TcpStream {
        let mut stream = TcpStream::connect(gateway).unwrap();
        write!(
            stream,
            "POST {route} HTTP/1.1\r\nX-Forwarded-For: {client}\r\nContent-Length: {length}\r\n\r\n"
        )
        .unwrap();
        stream
    }

    /// Status of a complete request as `client`.
    fn request_as(gateway: &str, client: &str, method: &str, route: &str, body: &[u8]) -> u16 {
        let mut stream = TcpStream::connect(gateway).unwrap();
        let mut message = format!(
            "{method} {route} HTTP/1.1\r\nX-Forwarded-For: {client}\r\nContent-Length: {}\r\n\r\n",
            body.len()
        )
        .into_bytes();
        message.extend_from_slice(body);
        stream.write_all(&message).unwrap();
        let mut text = String::new();
        let _ = stream.read_to_string(&mut text);
        text.split_whitespace()
            .nth(1)
            .map_or(0, |s| s.parse().unwrap())
    }

    #[test]
    fn one_client_with_unfinished_requests_leaves_room_for_others() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| {
            c.trust_proxy = true;
            c.max_connections = 8;
            c.max_per_client = 2;
        });
        let _open: Vec<_> = (0..8)
            .map(|_| unfinished_post(&gateway, "10.0.0.1", "/transactions", 100))
            .collect();
        std::thread::sleep(Duration::from_millis(1500));
        assert_eq!(request_as(&gateway, "10.0.0.2", "GET", "/status", b""), 200);
    }

    #[test]
    fn slow_large_uploads_of_one_client_do_not_block_other_miners() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| {
            c.trust_proxy = true;
            c.allow_mining = true;
        });
        let _open: Vec<_> = (0..10)
            .map(|_| unfinished_post(&gateway, "10.0.0.1", "/v1/blocks", 8_000_000))
            .collect();
        std::thread::sleep(Duration::from_millis(1000));
        let block = vec![b'a'; 100_000];
        let status = request_as(&gateway, "10.0.0.2", "POST", "/v1/blocks", &block);
        assert_eq!(status, 200);
    }

    #[test]
    fn addresses_of_one_ipv6_network_count_as_one_client() {
        let (node, _) = fake_node();
        let gateway = start(node, |c| {
            c.trust_proxy = true;
            c.burst = 1.0;
            c.rate_per_sec = 0.001;
        });
        let status = |ip: &str| request_as(&gateway, ip, "GET", "/status", b"");
        assert_eq!(status("2001:db8:1:2::1"), 200);
        assert_eq!(status("2001:db8:1:2:ffff::9"), 429);
        assert_eq!(status("2001:db8:1:3::1"), 200);
    }
}
