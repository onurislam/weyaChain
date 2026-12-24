//! Authenticated, encrypted peer transport.
//!
//! Noise_XX_25519_ChaChaPoly_SHA256 provides forward-secret encryption and mutual key
//! exchange. Each side proves ownership of its long-term Ed25519 node identity by signing its
//! Noise static public key inside the handshake payload, so the peer ID (the Ed25519 public
//! key) cannot be spoofed and a connection cannot be hijacked or replayed.

use snow::{Builder, TransportState};
use std::io::{Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::Duration;
use weyachain::NodeKey;

pub type PeerId = [u8; 32];

const NOISE_PARAMS: &str = "Noise_XX_25519_ChaChaPoly_SHA256";
const PROLOGUE: &[u8] = b"WEYACHAIN-P2P/2";
const IDENTITY_DOMAIN: &[u8] = b"WEYACHAIN-P2P-IDENTITY\0";
/// Largest application message (JSON) a peer may send.
pub const MAX_MESSAGE_BYTES: usize = 8 * 1024 * 1024;
/// Noise limits a message to 65535 bytes including the 16-byte tag.
const MAX_CHUNK_PLAINTEXT: usize = 65535 - 16;
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);

pub struct SecureConn {
    reader: Mutex<TcpStream>,
    writer: Mutex<TcpStream>,
    /// Closes the connection without waiting for a `send` that is stuck.
    control: TcpStream,
    /// Bytes read so far.
    received: AtomicU64,
    noise: Mutex<TransportState>,
    pub remote: PeerId,
    #[allow(dead_code)]
    pub peer_addr: SocketAddr,
}

fn invalid(message: &str) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, message.to_owned())
}

fn noise_error(error: snow::Error) -> std::io::Error {
    std::io::Error::new(std::io::ErrorKind::InvalidData, format!("noise: {error}"))
}

fn write_handshake(stream: &mut TcpStream, message: &[u8]) -> std::io::Result<()> {
    stream.write_all(&(message.len() as u16).to_be_bytes())?;
    stream.write_all(message)?;
    stream.flush()
}

fn read_handshake(stream: &mut TcpStream) -> std::io::Result<Vec<u8>> {
    let mut length = [0u8; 2];
    stream.read_exact(&mut length)?;
    let mut message = vec![0u8; u16::from_be_bytes(length) as usize];
    stream.read_exact(&mut message)?;
    Ok(message)
}

/// `identity pubkey (32) || signature (64)` over `IDENTITY_DOMAIN || noise static public key`.
fn identity_payload(identity: &NodeKey, noise_static: &[u8]) -> Vec<u8> {
    let mut message = IDENTITY_DOMAIN.to_vec();
    message.extend_from_slice(noise_static);
    let mut payload = identity.public().to_vec();
    payload.extend_from_slice(&identity.sign(&message));
    payload
}

fn verify_identity(payload: &[u8], remote_noise_static: &[u8]) -> std::io::Result<PeerId> {
    if payload.len() != 96 {
        return Err(invalid("bad identity payload"));
    }
    let mut pubkey = [0u8; 32];
    pubkey.copy_from_slice(&payload[..32]);
    let mut signature = [0u8; 64];
    signature.copy_from_slice(&payload[32..]);
    let mut message = IDENTITY_DOMAIN.to_vec();
    message.extend_from_slice(remote_noise_static);
    if !weyachain::crypto::verify_ed25519(&pubkey, &message, &signature) {
        return Err(invalid("peer identity signature is invalid"));
    }
    Ok(pubkey)
}

/// Runs the Noise XX handshake and returns the encrypted connection to the authenticated peer.
pub fn handshake(
    stream: TcpStream,
    identity: &NodeKey,
    initiator: bool,
) -> std::io::Result<SecureConn> {
    let peer_addr = stream.peer_addr()?;
    stream.set_read_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_write_timeout(Some(HANDSHAKE_TIMEOUT))?;
    stream.set_nodelay(true).ok();
    let mut io = stream.try_clone()?;
    let params = NOISE_PARAMS.parse().map_err(noise_error)?;
    let keypair = Builder::new(NOISE_PARAMS.parse().map_err(noise_error)?)
        .generate_keypair()
        .map_err(noise_error)?;
    let builder = Builder::new(params)
        .local_private_key(&keypair.private)
        .prologue(PROLOGUE);
    let mut buffer = vec![0u8; 65535];
    let mut payload = vec![0u8; 65535];
    let (state, remote) = if initiator {
        let mut hs = builder.build_initiator().map_err(noise_error)?;
        let n = hs.write_message(&[], &mut buffer).map_err(noise_error)?;
        write_handshake(&mut io, &buffer[..n])?;
        let message = read_handshake(&mut io)?;
        let n = hs
            .read_message(&message, &mut payload)
            .map_err(noise_error)?;
        let remote_static = hs
            .get_remote_static()
            .ok_or_else(|| invalid("missing remote static key"))?
            .to_vec();
        let remote = verify_identity(&payload[..n], &remote_static)?;
        let ours = identity_payload(identity, &keypair.public);
        let n = hs.write_message(&ours, &mut buffer).map_err(noise_error)?;
        write_handshake(&mut io, &buffer[..n])?;
        (hs.into_transport_mode().map_err(noise_error)?, remote)
    } else {
        let mut hs = builder.build_responder().map_err(noise_error)?;
        let message = read_handshake(&mut io)?;
        hs.read_message(&message, &mut payload)
            .map_err(noise_error)?;
        let ours = identity_payload(identity, &keypair.public);
        let n = hs.write_message(&ours, &mut buffer).map_err(noise_error)?;
        write_handshake(&mut io, &buffer[..n])?;
        let message = read_handshake(&mut io)?;
        let n = hs
            .read_message(&message, &mut payload)
            .map_err(noise_error)?;
        let remote_static = hs
            .get_remote_static()
            .ok_or_else(|| invalid("missing remote static key"))?
            .to_vec();
        let remote = verify_identity(&payload[..n], &remote_static)?;
        (hs.into_transport_mode().map_err(noise_error)?, remote)
    };
    Ok(SecureConn {
        reader: Mutex::new(stream.try_clone()?),
        control: stream.try_clone()?,
        received: AtomicU64::new(0),
        writer: Mutex::new(stream),
        noise: Mutex::new(state),
        remote,
        peer_addr,
    })
}

impl SecureConn {
    /// Idle limit after which `recv` fails. Handshake timeouts are replaced by this.
    pub fn set_idle_timeout(&self, timeout: Duration) {
        if let Ok(reader) = self.reader.lock() {
            reader.set_read_timeout(Some(timeout)).ok();
        }
    }

    pub fn send(&self, payload: &[u8]) -> std::io::Result<()> {
        if payload.len() > MAX_MESSAGE_BYTES {
            return Err(invalid("message too large"));
        }
        let mut plaintext = Vec::with_capacity(payload.len() + 4);
        plaintext.extend_from_slice(&(payload.len() as u32).to_be_bytes());
        plaintext.extend_from_slice(payload);
        let mut writer = self
            .writer
            .lock()
            .map_err(|_| invalid("writer lock poisoned"))?;
        let mut ciphertext = vec![0u8; 65535];
        for chunk in plaintext.chunks(MAX_CHUNK_PLAINTEXT) {
            let n = self
                .noise
                .lock()
                .map_err(|_| invalid("noise lock poisoned"))?
                .write_message(chunk, &mut ciphertext)
                .map_err(noise_error)?;
            writer.write_all(&(n as u16).to_be_bytes())?;
            writer.write_all(&ciphertext[..n])?;
        }
        writer.flush()
    }

    pub fn recv(&self) -> std::io::Result<Vec<u8>> {
        let mut reader = self
            .reader
            .lock()
            .map_err(|_| invalid("reader lock poisoned"))?;
        let mut accumulated: Vec<u8> = Vec::new();
        let mut expected: Option<usize> = None;
        let mut plaintext = vec![0u8; 65535];
        loop {
            let mut length = [0u8; 2];
            reader.read_exact(&mut length)?;
            let length = u16::from_be_bytes(length) as usize;
            if length < 16 {
                return Err(invalid("short noise frame"));
            }
            let mut ciphertext = vec![0u8; length];
            reader.read_exact(&mut ciphertext)?;
            self.received.fetch_add(length as u64, Ordering::Relaxed);
            let n = self
                .noise
                .lock()
                .map_err(|_| invalid("noise lock poisoned"))?
                .read_message(&ciphertext, &mut plaintext)
                .map_err(noise_error)?;
            accumulated.extend_from_slice(&plaintext[..n]);
            if expected.is_none() && accumulated.len() >= 4 {
                let total = u32::from_be_bytes([
                    accumulated[0],
                    accumulated[1],
                    accumulated[2],
                    accumulated[3],
                ]) as usize;
                if total > MAX_MESSAGE_BYTES {
                    return Err(invalid("peer message exceeds the size limit"));
                }
                expected = Some(total + 4);
            }
            if let Some(expected) = expected {
                if accumulated.len() > expected {
                    return Err(invalid("peer message longer than announced"));
                }
                if accumulated.len() == expected {
                    return Ok(accumulated[4..].to_vec());
                }
            }
        }
    }

    pub fn shutdown(&self) {
        self.control.shutdown(Shutdown::Both).ok();
    }

    pub fn received_bytes(&self) -> u64 {
        self.received.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    fn pair() -> (SecureConn, SecureConn, PeerId, PeerId) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let server_key = NodeKey::from_seed([1; 32]);
        let client_key = NodeKey::from_seed([2; 32]);
        let server = std::thread::spawn(move || {
            let (stream, _) = listener.accept().unwrap();
            handshake(stream, &server_key, false).unwrap()
        });
        let client = handshake(TcpStream::connect(addr).unwrap(), &client_key, true).unwrap();
        let server = server.join().unwrap();
        (
            client,
            server,
            NodeKey::from_seed([2; 32]).public(),
            NodeKey::from_seed([1; 32]).public(),
        )
    }

    #[test]
    fn handshake_authenticates_both_identities_and_encrypts_messages() {
        let (client, server, client_id, server_id) = pair();
        assert_eq!(client.remote, server_id);
        assert_eq!(server.remote, client_id);
        client.send(b"hello").unwrap();
        assert_eq!(server.recv().unwrap(), b"hello");
        // larger than one Noise frame, and in the other direction, including an empty message
        // (sent from another thread: socket buffers are smaller than the message)
        let big = vec![7u8; 300_000];
        let sender = {
            let big = big.clone();
            std::thread::spawn(move || {
                server.send(&big).unwrap();
                server.send(b"").unwrap();
                server
            })
        };
        assert_eq!(client.recv().unwrap(), big);
        assert_eq!(client.recv().unwrap(), b"");
        sender.join().unwrap();
    }

    #[test]
    fn oversized_messages_are_refused_on_both_sides() {
        let (client, server, _, _) = pair();
        assert!(client.send(&vec![0u8; MAX_MESSAGE_BYTES + 1]).is_err());
        // a peer that lies about its length is rejected without buffering it
        let forged_len = (MAX_MESSAGE_BYTES as u32 + 1).to_be_bytes();
        {
            let mut ct = vec![0u8; 65535];
            let n = client
                .noise
                .lock()
                .unwrap()
                .write_message(&forged_len, &mut ct)
                .unwrap();
            let mut w = client.writer.lock().unwrap();
            w.write_all(&(n as u16).to_be_bytes()).unwrap();
            w.write_all(&ct[..n]).unwrap();
        }
        assert!(server.recv().is_err());
    }

    #[test]
    fn a_connection_closes_while_a_send_is_stuck() {
        let (client, server, _, _) = pair();
        let client = std::sync::Arc::new(client);
        let sending = std::sync::Arc::clone(&client);
        // nobody reads on the other side, so this fills the socket and waits
        let stuck = std::thread::spawn(move || {
            let message = vec![0u8; MAX_MESSAGE_BYTES];
            while sending.send(&message).is_ok() {}
        });
        std::thread::sleep(Duration::from_millis(500));
        let started = std::time::Instant::now();
        client.shutdown();
        assert!(started.elapsed() < Duration::from_secs(1));
        drop(server);
        stuck.join().unwrap();
    }

    #[test]
    fn tampered_ciphertext_is_rejected() {
        let (client, server, _, _) = pair();
        let mut ct = vec![0u8; 65535];
        let mut plaintext = 5u32.to_be_bytes().to_vec();
        plaintext.extend_from_slice(b"abcde");
        let n = client
            .noise
            .lock()
            .unwrap()
            .write_message(&plaintext, &mut ct)
            .unwrap();
        ct[3] ^= 0xff;
        {
            let mut w = client.writer.lock().unwrap();
            w.write_all(&(n as u16).to_be_bytes()).unwrap();
            w.write_all(&ct[..n]).unwrap();
        }
        assert!(server.recv().is_err());
    }

    #[test]
    fn identity_signature_must_match_the_noise_key() {
        let key = NodeKey::from_seed([5; 32]);
        let payload = identity_payload(&key, &[1u8; 32]);
        assert_eq!(verify_identity(&payload, &[1u8; 32]).unwrap(), key.public());
        assert!(verify_identity(&payload, &[2u8; 32]).is_err());
        let mut forged = payload.clone();
        forged[0] ^= 1;
        assert!(verify_identity(&forged, &[1u8; 32]).is_err());
        assert!(verify_identity(&payload[..90], &[1u8; 32]).is_err());
    }
}
