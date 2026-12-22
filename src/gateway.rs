//! The API gateway: the only process that faces the public network. It forwards a fixed
//! whitelist of routes to the node over RPC, rate-limits per client address and bounds request
//! sizes. It holds no chain data and no keys; operator routes (`/mine`, `/peers`) never pass.

use crate::httpc;
use std::collections::HashMap;
use std::io::{Read, Write};
use std::net::{IpAddr, SocketAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type R<T> = Result<T, Box<dyn std::error::Error>>;

const MAX_BODY_BYTES: usize = 64 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_TARGET_BYTES: usize = 2048;
const MAX_TRACKED_CLIENTS: usize = 10_000;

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
    let flag_on = |flag: &str, name: &str| {
        has(args, flag) || matches!(env(name).as_deref(), Some("1" | "true" | "yes" | "on"))
    };
    Ok(GatewayConfig {
        listen,
        upstream: pick("upstream", "UPSTREAM").unwrap_or_else(|| "127.0.0.1:8081".to_owned()),
        allow_mining: flag_on("allow-mining", "GATEWAY_ALLOW_MINING"),
        rate_per_sec: number("rate", "GATEWAY_RATE", 20.0)?,
        burst: number("burst", "GATEWAY_BURST", 60.0)?,
        trust_proxy: flag_on("trust-proxy", "GATEWAY_TRUST_PROXY"),
    })
}

/// Which requests may reach the node. Everything else is answered with 404 here.
pub fn route_allowed(method: &str, route: &str, allow_mining: bool) -> bool {
    match (method, route) {
        (
            "GET",
            "/health" | "/status" | "/block" | "/balance" | "/nonce" | "/pending" | "/pool-status"
            | "/chain-params" | "/state-proof" | "/transaction",
        ) => true,
        ("POST", "/transactions") => true,
        ("GET", "/mining-job") | ("POST", "/blocks") => allow_mining,
        _ => false,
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

struct Request {
    method: String,
    target: String,
    forwarded_for: Option<String>,
    body: Vec<u8>,
}

enum ReadError {
    TooLarge,
    Malformed,
    Closed,
}

fn read_request(stream: &mut TcpStream) -> Result<Request, ReadError> {
    let mut raw = Vec::new();
    let mut chunk = [0u8; 4096];
    let (header_end, content_length) = loop {
        let count = stream.read(&mut chunk).map_err(|_| ReadError::Closed)?;
        if count == 0 {
            return Err(ReadError::Closed);
        }
        raw.extend_from_slice(&chunk[..count]);
        if let Some(position) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            let head = String::from_utf8_lossy(&raw[..position]);
            let length = head
                .lines()
                .skip(1)
                .find_map(|line| {
                    let (name, value) = line.split_once(':')?;
                    name.eq_ignore_ascii_case("content-length")
                        .then(|| value.trim().parse::<usize>().ok())
                        .flatten()
                })
                .unwrap_or(0);
            break (position + 4, length);
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err(ReadError::TooLarge);
        }
    };
    if content_length > MAX_BODY_BYTES {
        return Err(ReadError::TooLarge);
    }
    while raw.len() < header_end + content_length {
        let count = stream.read(&mut chunk).map_err(|_| ReadError::Closed)?;
        if count == 0 {
            return Err(ReadError::Malformed);
        }
        raw.extend_from_slice(&chunk[..count]);
    }
    let head = String::from_utf8_lossy(&raw[..header_end - 4]).into_owned();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next())
    else {
        return Err(ReadError::Malformed);
    };
    if !version.starts_with("HTTP/1.") || target.len() > MAX_TARGET_BYTES {
        return Err(ReadError::Malformed);
    }
    let forwarded_for = head.lines().skip(1).find_map(|line| {
        let (name, value) = line.split_once(':')?;
        name.eq_ignore_ascii_case("x-forwarded-for")
            .then(|| value.trim().to_owned())
    });
    Ok(Request {
        method: method.to_owned(),
        target: target.to_owned(),
        forwarded_for,
        body: raw[header_end..header_end + content_length].to_vec(),
    })
}

fn reply(stream: &mut TcpStream, status: u16, body: &[u8], extra: &str) {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        404 => "Not Found",
        405 => "Method Not Allowed",
        410 => "Gone",
        413 => "Payload Too Large",
        429 => "Too Many Requests",
        502 => "Bad Gateway",
        _ => "Status",
    };
    let head = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\nAccess-Control-Allow-Origin: *\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\n{extra}\r\n",
        body.len()
    );
    let _ = stream.write_all(head.as_bytes());
    let _ = stream.write_all(body);
    let _ = stream.flush();
}

fn error_body(message: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "error": message })).unwrap_or_default()
}

fn client_address(request: &Request, peer: IpAddr, trust_proxy: bool) -> IpAddr {
    if trust_proxy
        && let Some(list) = &request.forwarded_for
        && let Some(last) = list.rsplit(',').next()
        && let Ok(ip) = last.trim().parse::<IpAddr>()
    {
        return ip;
    }
    peer
}

fn handle(mut stream: TcpStream, config: &GatewayConfig, limiter: &Mutex<RateLimiter>) {
    let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
    let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
    let peer = stream
        .peer_addr()
        .map(|a| a.ip())
        .unwrap_or(IpAddr::from([0, 0, 0, 0]));
    let request = match read_request(&mut stream) {
        Ok(request) => request,
        Err(ReadError::TooLarge) => {
            return reply(&mut stream, 413, &error_body("request too large"), "");
        }
        Err(ReadError::Malformed) => {
            return reply(&mut stream, 400, &error_body("malformed request"), "");
        }
        Err(ReadError::Closed) => return,
    };
    if request.method == "OPTIONS" {
        return reply(&mut stream, 204, b"", "");
    }
    let client = client_address(&request, peer, config.trust_proxy);
    if !limiter.lock().unwrap().allow(client, Instant::now()) {
        return reply(
            &mut stream,
            429,
            &error_body("rate limit exceeded"),
            "Retry-After: 1\r\n",
        );
    }
    let route = request.target.split('?').next().unwrap_or("/");
    if !route_allowed(&request.method, route, config.allow_mining) {
        let known = matches!(request.method.as_str(), "GET" | "POST");
        let (status, message) = if known {
            (404, "route not found")
        } else {
            (405, "method not allowed")
        };
        return reply(&mut stream, status, &error_body(message), "");
    }
    if request.target.bytes().any(|b| b <= b' ' || b == 0x7f) {
        return reply(&mut stream, 400, &error_body("malformed request"), "");
    }
    let body = (request.method == "POST").then_some(request.body.as_slice());
    match httpc::request(
        &config.upstream,
        &request.method,
        &request.target,
        body,
        Duration::from_secs(10),
    ) {
        Ok(response) => reply(&mut stream, response.status, &response.body, ""),
        Err(error) => {
            eprintln!("gateway: upstream {} failed: {error}", config.upstream);
            reply(&mut stream, 502, &error_body("node unavailable"), "")
        }
    }
}

/// Accepts connections forever on `listener`.
pub fn serve(listener: TcpListener, config: GatewayConfig) {
    let config = Arc::new(config);
    let limiter = Arc::new(Mutex::new(RateLimiter::new(
        config.rate_per_sec,
        config.burst,
    )));
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let (config, limiter) = (Arc::clone(&config), Arc::clone(&limiter));
                std::thread::spawn(move || handle(stream, &config, &limiter));
            }
            Err(error) => eprintln!("gateway: accept failed: {error}"),
        }
    }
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
    serve(listener, config);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A stand-in node: answers every request with a JSON echo of the request line and body.
    fn fake_node() -> (String, Arc<Mutex<Vec<String>>>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        std::thread::spawn(move || {
            for stream in listener.incoming() {
                let mut stream = stream.unwrap();
                let mut buf = [0u8; 8192];
                let n = stream.read(&mut buf).unwrap_or(0);
                let text = String::from_utf8_lossy(&buf[..n]).into_owned();
                let line = text.lines().next().unwrap_or("").to_owned();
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
        };
        tweak(&mut config);
        std::thread::spawn(move || serve(listener, config));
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
}
