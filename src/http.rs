//! The HTTP/1.1 server side shared by the node RPC and the gateway: bounded request reading,
//! connection limits, CORS and the operator token. Blocking, one request per connection.

use std::collections::HashMap;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

type R<T> = Result<T, Box<dyn std::error::Error>>;

pub const MAX_BODY_BYTES: usize = 64 * 1024;
/// A submitted block may be as large as a P2P message.
pub const MAX_BLOCK_BODY_BYTES: usize = 8 * 1024 * 1024;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const MAX_TARGET_BYTES: usize = 2048;
/// Time a client has to deliver its whole request.
pub const REQUEST_DEADLINE: Duration = Duration::from_secs(10);
/// Time a client has to take the whole response.
const RESPONSE_DEADLINE: Duration = Duration::from_secs(30);
/// Requests with bodies above `MAX_BODY_BYTES` in progress at the same time, to bound memory.
pub const MAX_LARGE_BODIES: usize = 8;
/// Connections waiting to be told that the server is busy.
const MAX_REFUSALS: usize = 64;
/// How long a client may keep sending after its request was refused.
pub const REFUSAL_PATIENCE: Duration = Duration::from_millis(500);

pub struct Request {
    pub method: String,
    pub target: String,
    headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

impl Request {
    /// The value of a header. If it occurs more than once the last one counts: that is the one
    /// added by the proxy closest to us.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .rev()
            .find(|(other, _)| other.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

#[derive(Debug)]
pub enum ReadError {
    TooLarge,
    Malformed,
    TimedOut,
    /// Too many large requests are in progress already.
    Busy,
    Closed,
}

impl ReadError {
    /// Status and message for the client, if it is still there to read them.
    pub fn response(&self) -> Option<(u16, &'static str)> {
        match self {
            ReadError::TooLarge => Some((413, "request too large")),
            ReadError::Malformed => Some((400, "malformed request")),
            ReadError::TimedOut => Some((408, "request took too long")),
            ReadError::Busy => Some((503, "server busy")),
            ReadError::Closed => None,
        }
    }
}

/// Reads up to one chunk before `until`; zero bytes mean that the client closed its side.
fn read_some(
    stream: &mut TcpStream,
    raw: &mut Vec<u8>,
    until: Instant,
) -> Result<usize, ReadError> {
    let mut chunk = [0u8; 8192];
    let left = until.saturating_duration_since(Instant::now());
    if left.is_zero() {
        return Err(ReadError::TimedOut);
    }
    stream
        .set_read_timeout(Some(left))
        .map_err(|_| ReadError::Closed)?;
    match stream.read(&mut chunk) {
        Ok(count) => {
            raw.extend_from_slice(&chunk[..count]);
            Ok(count)
        }
        Err(error) if matches!(error.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
            Err(ReadError::TimedOut)
        }
        Err(error) if error.kind() == ErrorKind::Interrupted => Ok(usize::MAX),
        Err(_) => Err(ReadError::Closed),
    }
}

/// A request whose headers have arrived. Limits that depend on the client or the route are
/// checked here, before anyone waits for the body.
pub struct Head {
    pub request: Request,
    /// Announced size of the body.
    pub length: usize,
    /// The part of the body that came with the headers.
    received: Vec<u8>,
    until: Instant,
}

impl Head {
    /// Whether the body is over the usual size; only a submitted block may be.
    pub fn is_large(&self, accept_blocks: bool) -> Result<bool, ReadError> {
        let is_block = accept_blocks
            && self.request.method == "POST"
            && matches!(self.request.target.as_str(), "/blocks" | "/v1/blocks");
        match self.length {
            0..=MAX_BODY_BYTES => Ok(false),
            length if is_block && length <= MAX_BLOCK_BODY_BYTES => Ok(true),
            _ => Err(ReadError::TooLarge),
        }
    }

    pub fn read_body(mut self, stream: &mut TcpStream) -> Result<Request, ReadError> {
        while self.received.len() < self.length {
            if read_some(stream, &mut self.received, self.until)? == 0 {
                return Err(ReadError::Malformed);
            }
        }
        self.received.truncate(self.length);
        self.request.body = self.received;
        Ok(self.request)
    }
}

/// Reads a whole request with a body of the usual size.
pub fn read_request(stream: &mut TcpStream, deadline: Duration) -> Result<Request, ReadError> {
    let head = read_head(stream, deadline)?;
    head.is_large(false)?;
    head.read_body(stream)
}

/// Reads up to the end of the headers. `deadline` covers the body as well.
pub fn read_head(stream: &mut TcpStream, deadline: Duration) -> Result<Head, ReadError> {
    let until = Instant::now() + deadline;
    let mut raw = Vec::new();
    let header_end = loop {
        if read_some(stream, &mut raw, until)? == 0 {
            return Err(ReadError::Closed);
        }
        if let Some(position) = raw.windows(4).position(|w| w == b"\r\n\r\n") {
            break position + 4;
        }
        if raw.len() > MAX_HEADER_BYTES {
            return Err(ReadError::TooLarge);
        }
    };
    let head = String::from_utf8_lossy(&raw[..header_end - 4]).into_owned();
    let mut first = head.lines().next().unwrap_or("").split_whitespace();
    let (Some(method), Some(target), Some(version)) = (first.next(), first.next(), first.next())
    else {
        return Err(ReadError::Malformed);
    };
    if !version.starts_with("HTTP/1.")
        || target.len() > MAX_TARGET_BYTES
        || target.bytes().any(|b| b.is_ascii_control())
    {
        return Err(ReadError::Malformed);
    }
    let headers: Vec<(String, String)> = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(name, value)| (name.to_owned(), value.trim().to_owned()))
        .collect();
    let request = Request {
        method: method.to_owned(),
        target: target.to_owned(),
        headers,
        body: Vec::new(),
    };
    let length: usize = match request.header("content-length") {
        Some(value) => value.parse().map_err(|_| ReadError::Malformed)?,
        None => 0,
    };
    Ok(Head {
        request,
        length,
        received: raw.split_off(header_end),
        until,
    })
}

/// Writes everything within `deadline`, however slowly the client reads.
pub fn write_all_within(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    deadline: Duration,
) -> io::Result<()> {
    let until = Instant::now() + deadline;
    while !bytes.is_empty() {
        let left = until.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(ErrorKind::TimedOut.into());
        }
        stream.set_write_timeout(Some(left))?;
        match stream.write(bytes) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(count) => bytes = &bytes[count..],
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

/// Sends a complete response. `extra_headers` are whole lines, each ending in CRLF.
pub fn write_response(
    stream: &mut TcpStream,
    status: u16,
    content_type: &str,
    body: &[u8],
    extra_headers: &str,
) -> io::Result<()> {
    let reason = match status {
        200 => "OK",
        202 => "Accepted",
        204 => "No Content",
        400 => "Bad Request",
        401 => "Unauthorized",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        413 => "Payload Too Large",
        415 => "Unsupported Media Type",
        429 => "Too Many Requests",
        500 => "Internal Server Error",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        _ => "Status",
    };
    let mut message = format!(
        "HTTP/1.1 {status} {reason}\r\nContent-Type: {content_type}\r\nContent-Length: {}\r\nConnection: close\r\n{extra_headers}\r\n",
        body.len()
    )
    .into_bytes();
    message.extend_from_slice(body);
    write_all_within(stream, &message, RESPONSE_DEADLINE)
}

/// Closes a connection whose request was not read to the end. Closing it right away would reset
/// the connection, and the client would lose the response explaining why.
pub fn close_unread(mut stream: TcpStream, patience: Duration) {
    let until = Instant::now() + patience;
    let _ = stream.shutdown(std::net::Shutdown::Write);
    let mut dropped = Vec::new();
    while dropped.len() <= MAX_BODY_BYTES
        && matches!(read_some(&mut stream, &mut dropped, until), Ok(count) if count > 0)
    {}
}

pub fn error_body(message: &str) -> Vec<u8> {
    serde_json::to_vec(&serde_json::json!({ "error": message })).unwrap_or_default()
}

/// Web origins whose pages may read our responses.
#[derive(Clone, Debug)]
pub enum Cors {
    Any,
    List(Vec<String>),
    Off,
}

impl Cors {
    /// `*`, or a comma separated list such as `https://wallet.example,https://explorer.example`.
    pub fn parse(value: &str) -> R<Cors> {
        if value.trim() == "*" {
            return Ok(Cors::Any);
        }
        let origins: Vec<String> = value.split(',').map(|o| o.trim().to_owned()).collect();
        for origin in &origins {
            let host = origin
                .strip_prefix("https://")
                .or_else(|| origin.strip_prefix("http://"))
                .unwrap_or("");
            let valid = |c: char| c.is_ascii_alphanumeric() || ".-:[]".contains(c);
            if host.is_empty() || !host.chars().all(valid) {
                return Err(format!(
                    "'{origin}' is not a web origin; expected https://host without a path"
                )
                .into());
            }
        }
        Ok(Cors::List(origins))
    }

    /// Header lines for a response to a request that came from `origin`.
    pub fn headers(&self, origin: Option<&str>) -> String {
        let allow = |origin: &str| {
            format!(
                "Access-Control-Allow-Origin: {origin}\r\nAccess-Control-Allow-Methods: GET, POST, OPTIONS\r\nAccess-Control-Allow-Headers: Content-Type\r\n"
            )
        };
        match self {
            Cors::Any => allow("*"),
            Cors::Off => String::new(),
            Cors::List(origins) => {
                let listed = origin.and_then(|o| origins.iter().find(|known| *known == o));
                let mut lines = listed.map(|o| allow(o)).unwrap_or_default();
                lines.push_str("Vary: Origin\r\n");
                lines
            }
        }
    }
}

/// Compares an `Authorization` header with the token in constant time.
pub fn token_matches(header: Option<&str>, token: &str) -> bool {
    let Some(given) = header.and_then(|value| value.strip_prefix("Bearer ")) else {
        return false;
    };
    let (given, token) = (
        weyachain::sha256(given.as_bytes()),
        weyachain::sha256(token.as_bytes()),
    );
    given
        .iter()
        .zip(token)
        .fold(0, |diff, (a, b)| diff | (a ^ b))
        == 0
}

#[derive(Default)]
struct Usage {
    total: usize,
    clients: HashMap<IpAddr, usize>,
}

/// Limits simultaneous connections, in total and per client.
#[derive(Clone)]
pub struct Slots {
    usage: Arc<Mutex<Usage>>,
    max_total: usize,
    max_per_client: usize,
}

/// One connection's place; dropping it frees the place.
pub struct SlotGuard {
    slots: Slots,
    client: Option<IpAddr>,
}

impl Slots {
    pub fn new(max_total: usize, max_per_client: usize) -> Slots {
        Slots {
            usage: Arc::default(),
            max_total,
            max_per_client,
        }
    }

    /// Connections open right now.
    pub fn used(&self) -> usize {
        self.usage.lock().unwrap().total
    }

    /// Takes a place out of the total, before anything is known about the client.
    pub fn enter(&self) -> Option<SlotGuard> {
        let mut usage = self.usage.lock().unwrap();
        if usage.total >= self.max_total {
            return None;
        }
        usage.total += 1;
        Some(SlotGuard {
            slots: self.clone(),
            client: None,
        })
    }
}

impl SlotGuard {
    /// Counts the connection for `client`; false if that client has too many already.
    pub fn claim(&mut self, client: IpAddr) -> bool {
        let mut usage = self.slots.usage.lock().unwrap();
        let count = usage.clients.entry(client).or_insert(0);
        if *count >= self.slots.max_per_client {
            return false;
        }
        *count += 1;
        self.client = Some(client);
        true
    }
}

impl Drop for SlotGuard {
    fn drop(&mut self) {
        let mut usage = self.slots.usage.lock().unwrap();
        usage.total -= 1;
        if let Some(client) = self.client
            && let Some(count) = usage.clients.get_mut(&client)
        {
            *count -= 1;
            if *count == 0 {
                usage.clients.remove(&client);
            }
        }
    }
}

/// Accepts connections forever, each on its own thread while there are free slots.
pub fn serve(
    listener: TcpListener,
    slots: Slots,
    handle: impl Fn(TcpStream, SlotGuard) + Send + Sync + 'static,
) {
    let handle = Arc::new(handle);
    let (refused, refusals) = std::sync::mpsc::sync_channel::<TcpStream>(MAX_REFUSALS);
    std::thread::spawn(move || {
        for mut stream in refusals {
            let body = error_body("server busy");
            let sent = write_response(
                &mut stream,
                503,
                "application/json",
                &body,
                "Retry-After: 1\r\n",
            );
            if sent.is_ok() {
                close_unread(stream, Duration::from_millis(50));
            }
        }
    });
    for stream in listener.incoming() {
        match stream {
            Ok(stream) => {
                let Some(slot) = slots.enter() else {
                    // If even this queue is full, the connection is just closed.
                    let _ = refused.try_send(stream);
                    continue;
                };
                let handle = Arc::clone(&handle);
                std::thread::spawn(move || handle(stream, slot));
            }
            Err(error) => {
                eprintln!("accept failed: {error}");
                // Out of file handles, for example: do not spin.
                std::thread::sleep(Duration::from_millis(50));
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    const LOCAL: IpAddr = IpAddr::V4(std::net::Ipv4Addr::LOCALHOST);

    /// Feeds `send` to a socket and returns what `read_request` makes of the other end.
    fn read_from(
        deadline: Duration,
        send: impl FnOnce(TcpStream) + Send + 'static,
    ) -> Result<Request, ReadError> {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        std::thread::spawn(move || send(TcpStream::connect(addr).unwrap()));
        let (mut stream, _) = listener.accept().unwrap();
        read_request(&mut stream, deadline)
    }

    #[test]
    fn slow_request_hits_total_deadline() {
        let started = Instant::now();
        let result = read_from(Duration::from_millis(400), |mut stream| {
            // every single read succeeds quickly, only the whole request is too slow
            for byte in b"GET /status HTTP/1.1\r\nHost: example\r\n\r\n" {
                if stream.write_all(&[*byte]).is_err() {
                    return;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
        });
        assert!(matches!(result, Err(ReadError::TimedOut)));
        assert!(started.elapsed() < Duration::from_millis(1500));
    }

    #[test]
    fn request_parts_are_read() {
        let request = read_from(Duration::from_secs(5), |mut stream| {
            stream
                .write_all(b"POST /x?a=1 HTTP/1.1\r\nX-A: one\r\nx-a:  two \r\nContent-Length: 4\r\n\r\nbo")
                .unwrap();
            std::thread::sleep(Duration::from_millis(50));
            stream.write_all(b"dy").unwrap();
        });
        let Ok(request) = request else {
            panic!("a valid request is accepted");
        };
        assert_eq!(request.method, "POST");
        assert_eq!(request.target, "/x?a=1");
        assert_eq!(request.header("X-a"), Some("two"), "the last one counts");
        assert_eq!(request.body, b"body");
    }

    #[test]
    fn broken_requests_are_malformed() {
        for raw in [
            "GET\r\n\r\n",
            "GET / SPDY/3\r\n\r\n",
            "POST / HTTP/1.1\r\nContent-Length: many\r\n\r\n",
        ] {
            let result = read_from(Duration::from_secs(5), move |mut stream| {
                stream.write_all(raw.as_bytes()).unwrap();
            });
            assert!(matches!(result, Err(ReadError::Malformed)), "{raw}");
        }
    }

    #[test]
    fn slots_limit_total_and_per_client_and_release() {
        let other: IpAddr = "192.0.2.1".parse().unwrap();
        let slots = Slots::new(3, 2);
        let mut first = slots.enter().unwrap();
        let mut second = slots.enter().unwrap();
        let mut third = slots.enter().unwrap();
        assert!(slots.enter().is_none(), "the total is used up");
        assert!(first.claim(LOCAL) && second.claim(LOCAL));
        assert!(!third.claim(LOCAL), "one client holds two at most");
        assert!(third.claim(other));
        drop(first);
        let mut again = slots.enter().unwrap();
        assert!(again.claim(LOCAL), "a finished connection frees its slot");
    }

    #[test]
    fn cors_list_echoes_only_listed_origins() {
        let cors = Cors::parse("https://wallet.example, https://explorer.example").unwrap();
        let listed = cors.headers(Some("https://explorer.example"));
        assert!(listed.contains("Access-Control-Allow-Origin: https://explorer.example\r\n"));
        assert!(listed.contains("Vary: Origin\r\n"));
        for origin in [Some("https://evil.example"), Some("null"), None] {
            assert_eq!(cors.headers(origin), "Vary: Origin\r\n", "{origin:?}");
        }
        let any = Cors::parse("*").unwrap().headers(None);
        assert!(any.contains("Access-Control-Allow-Origin: *\r\n"));
        assert_eq!(Cors::Off.headers(Some("https://wallet.example")), "");
        for bad in [
            "wallet.example",
            "https://a.example/",
            "https://a\r\nX: y",
            "",
        ] {
            assert!(Cors::parse(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn only_the_exact_token_matches() {
        assert!(token_matches(Some("Bearer secret"), "secret"));
        for header in [
            None,
            Some("secret"),
            Some("Bearer secret2"),
            Some("Bearer "),
        ] {
            assert!(!token_matches(header, "secret"), "{header:?}");
        }
    }
}
