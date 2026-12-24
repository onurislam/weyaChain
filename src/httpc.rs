//! A minimal blocking HTTP/1.1 client for node-to-node RPC (plain TCP, `Connection: close`).
//! Used by the gateway (towards the node) and the miner (towards a node or gateway).

use std::io::{self, Read, Write};
use std::net::{TcpStream, ToSocketAddrs};
use std::time::Duration;

/// Upper bound for a response body we are willing to buffer.
const MAX_RESPONSE_BYTES: usize = 8 * 1024 * 1024;

pub struct Response {
    pub status: u16,
    pub body: Vec<u8>,
}

/// Connects to `addr` (`host:port`); the timeout also applies to each read and write.
pub fn connect(addr: &str, timeout: Duration) -> io::Result<TcpStream> {
    let socket = addr
        .to_socket_addrs()?
        .next()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "address did not resolve"))?;
    let stream = TcpStream::connect_timeout(&socket, timeout)?;
    stream.set_read_timeout(Some(timeout))?;
    stream.set_write_timeout(Some(timeout))?;
    Ok(stream)
}

/// Sends one request to `addr` (`host:port`) and returns status and body.
pub fn request(
    addr: &str,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
    timeout: Duration,
) -> io::Result<Response> {
    request_with(addr, method, target, body, "", timeout)
}

/// Like [`request`]. `extra_headers` are whole lines, each ending in CRLF.
pub fn request_with(
    addr: &str,
    method: &str,
    target: &str,
    body: Option<&[u8]>,
    extra_headers: &str,
    timeout: Duration,
) -> io::Result<Response> {
    let mut stream = connect(addr, timeout)?;
    let payload = body.unwrap_or_default();
    // One write for head and body: a server that answers early then never sees a half request.
    let mut message = format!(
        "{method} {target} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Type: application/json\r\nContent-Length: {}\r\n{extra_headers}\r\n",
        payload.len()
    )
    .into_bytes();
    message.extend_from_slice(payload);
    stream.write_all(&message)?;
    stream.flush()?;
    let mut raw = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(count) => {
                raw.extend_from_slice(&chunk[..count]);
                if raw.len() > MAX_RESPONSE_BYTES {
                    return Err(io::Error::other("response too large"));
                }
            }
            Err(error) if error.kind() == io::ErrorKind::ConnectionReset && !raw.is_empty() => {
                break;
            }
            Err(error) => return Err(error),
        }
    }
    parse_response(&raw)
}

fn parse_response(raw: &[u8]) -> io::Result<Response> {
    let bad = |message: &str| io::Error::new(io::ErrorKind::InvalidData, message.to_owned());
    let split = raw
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .ok_or_else(|| bad("incomplete response"))?;
    let head = String::from_utf8_lossy(&raw[..split]);
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse::<u16>().ok())
        .ok_or_else(|| bad("malformed status line"))?;
    Ok(Response {
        status,
        body: raw[split + 4..].to_vec(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn it_sends_a_request_and_parses_status_and_body() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        let server = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buf = [0u8; 4096];
            let n = stream.read(&mut buf).unwrap();
            let seen = String::from_utf8_lossy(&buf[..n]).into_owned();
            stream
                .write_all(b"HTTP/1.1 202 Accepted\r\nContent-Length: 2\r\n\r\nok")
                .unwrap();
            seen
        });
        let response =
            request(&addr, "POST", "/x?a=1", Some(b"{}"), Duration::from_secs(2)).unwrap();
        assert_eq!(response.status, 202);
        assert_eq!(response.body, b"ok");
        let seen = server.join().unwrap();
        assert!(seen.starts_with("POST /x?a=1 HTTP/1.1\r\n"), "{seen}");
        assert!(seen.contains("Content-Length: 2"));
    }

    #[test]
    fn a_closed_port_and_garbage_are_errors() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap().to_string();
        drop(listener);
        assert!(request(&addr, "GET", "/", None, Duration::from_millis(500)).is_err());
        assert!(parse_response(b"not http").is_err());
        assert!(parse_response(b"HTTP/1.1 abc\r\n\r\n").is_err());
    }
}
