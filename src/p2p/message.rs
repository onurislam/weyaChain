//! Peer-to-peer wire messages (inside the encrypted transport).
//!
//! A message is one tag byte and its fields in the form of [`weyachain::encoding`]. Only `Hello`
//! is JSON, which starts with `{`: nodes of any two versions can read each other's version.

use serde::{Deserialize, Serialize};
use weyachain::block::{BlockHeader, Hash};
use weyachain::encoding::{DecodeError, Reader, decode, write_list};
use weyachain::{Block, Transaction};

/// Bumped on any incompatible change to the messages or their meaning.
pub const P2P_VERSION: u32 = 3;
/// Headers returned per `Headers` message.
pub const MAX_HEADERS_PER_MESSAGE: usize = 500;
/// Blocks requested per `GetBlocks` message.
pub const MAX_BLOCKS_PER_MESSAGE: usize = 8;
/// A `Blocks` message ends before the block that would take it past this size, but holds at
/// least one. Whoever asked requests the rest again. Below the 8 MiB limit of a message.
pub const MAX_BLOCKS_BYTES: usize = 6 * 1024 * 1024;
/// Addresses returned per `Peers` message.
pub const MAX_PEERS_PER_MESSAGE: usize = 50;
/// Upper bound on a locator sent to us.
pub const MAX_LOCATOR_ENTRIES: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
#[serde(tag = "type", rename = "hello")]
pub struct Hello {
    pub p2p_version: u32,
    pub chain_id: String,
    pub protocol_version: u32,
    pub genesis_hash: String,
    pub height: u64,
    pub tip_hash: String,
    /// Cumulative work as a decimal string (u128).
    pub cumulative_work: String,
    /// Address other peers may dial to reach this node, if it accepts inbound connections.
    pub listen_addr: Option<String>,
    /// Software version, for display only.
    pub version: Option<String>,
}

#[derive(Clone, Debug)]
pub enum Message {
    Hello(Hello),
    /// `height` is that of the sender's chain, also in `Pong`.
    Ping {
        nonce: u64,
        height: u64,
    },
    Pong {
        nonce: u64,
        height: u64,
    },
    /// Headers following the best locator entry we share.
    GetHeaders {
        locator: Vec<Hash>,
        max: u32,
    },
    Headers {
        headers: Vec<BlockHeader>,
    },
    GetBlocks {
        hashes: Vec<Hash>,
    },
    Blocks {
        blocks: Vec<Block>,
    },
    NewBlock {
        block: Block,
    },
    NewTx {
        tx: Transaction,
    },
    GetPeers,
    Peers {
        addrs: Vec<String>,
    },
}

const HELLO: u8 = b'{';
const PING: u8 = 1;
const PONG: u8 = 2;
const GET_HEADERS: u8 = 3;
const HEADERS: u8 = 4;
const GET_BLOCKS: u8 = 5;
const BLOCKS: u8 = 6;
const NEW_BLOCK: u8 = 7;
const NEW_TX: u8 = 8;
const GET_PEERS: u8 = 9;
const PEERS: u8 = 10;

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        let hashes = |out: &mut Vec<u8>, hashes: &[Hash]| {
            write_list(out, hashes, |out, hash| out.extend_from_slice(hash));
        };
        let mut out = Vec::new();
        match self {
            Message::Hello(hello) => return serde_json::to_vec(hello).unwrap_or_default(),
            Message::Ping { nonce, height } => {
                out.push(PING);
                out.extend_from_slice(&nonce.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
            }
            Message::Pong { nonce, height } => {
                out.push(PONG);
                out.extend_from_slice(&nonce.to_le_bytes());
                out.extend_from_slice(&height.to_le_bytes());
            }
            Message::GetHeaders { locator, max } => {
                out.push(GET_HEADERS);
                out.extend_from_slice(&max.to_le_bytes());
                hashes(&mut out, locator);
            }
            Message::Headers { headers } => {
                out.push(HEADERS);
                write_list(&mut out, headers, |out, header| header.write(out));
            }
            Message::GetBlocks { hashes: wanted } => {
                out.push(GET_BLOCKS);
                hashes(&mut out, wanted);
            }
            Message::Blocks { blocks } => {
                out.push(BLOCKS);
                write_list(&mut out, blocks, |out, block| block.write(out));
            }
            Message::NewBlock { block } => {
                out.push(NEW_BLOCK);
                block.write(&mut out);
            }
            Message::NewTx { tx } => {
                out.push(NEW_TX);
                tx.write(&mut out);
            }
            Message::GetPeers => out.push(GET_PEERS),
            Message::Peers { addrs } => {
                out.push(PEERS);
                write_list(&mut out, addrs, |out, addr| {
                    out.extend_from_slice(&(addr.len() as u64).to_le_bytes());
                    out.extend_from_slice(addr.as_bytes());
                });
            }
        }
        out
    }

    pub fn decode(bytes: &[u8]) -> Result<Message, String> {
        let malformed = |error: &dyn std::fmt::Display| format!("malformed message: {error}");
        let Some((tag, fields)) = bytes.split_first() else {
            return Err(malformed(&DecodeError::Truncated));
        };
        let message = match *tag {
            HELLO => {
                return serde_json::from_slice(bytes)
                    .map(Message::Hello)
                    .map_err(|error| malformed(&error));
            }
            PING => decode(fields, |r| {
                Ok(Message::Ping {
                    nonce: r.u64()?,
                    height: r.u64()?,
                })
            }),
            PONG => decode(fields, |r| {
                Ok(Message::Pong {
                    nonce: r.u64()?,
                    height: r.u64()?,
                })
            }),
            GET_HEADERS => decode(fields, |r| {
                Ok(Message::GetHeaders {
                    max: r.u32()?,
                    locator: r.list(Reader::array)?,
                })
            }),
            HEADERS => decode(fields, |r| {
                Ok(Message::Headers {
                    headers: r.list(Reader::header)?,
                })
            }),
            GET_BLOCKS => decode(fields, |r| {
                Ok(Message::GetBlocks {
                    hashes: r.list(Reader::array)?,
                })
            }),
            BLOCKS => decode(fields, |r| {
                Ok(Message::Blocks {
                    blocks: r.list(Reader::block)?,
                })
            }),
            NEW_BLOCK => decode(fields, |r| Ok(Message::NewBlock { block: r.block()? })),
            NEW_TX => decode(fields, |r| {
                Ok(Message::NewTx {
                    tx: r.transaction()?,
                })
            }),
            GET_PEERS => decode(fields, |_| Ok(Message::GetPeers)),
            PEERS => decode(fields, |r| {
                Ok(Message::Peers {
                    addrs: r.list(Reader::text)?,
                })
            }),
            tag => return Err(malformed(&format!("unknown type {tag}"))),
        };
        message.map_err(|error| malformed(&error))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use weyachain::Keypair;
    use weyachain::block::Target;

    fn every_message() -> Vec<Message> {
        let header = BlockHeader {
            index: 1,
            prev_hash: [1; 32],
            merkle_root: [2; 32],
            state_root: [3; 32],
            timestamp: 4,
            target: Target::MAX,
            nonce: 5,
        };
        let tx = Transaction::transfer("c", 5, &Keypair::from_seed([1; 32]), [2; 32], 3, 4, 5);
        let block = Block {
            header: header.clone(),
            transactions: vec![Transaction::coinbase("c", 5, 1, [9; 32], 50), tx.clone()],
        };
        vec![
            Message::Hello(Hello {
                p2p_version: P2P_VERSION,
                chain_id: "c".into(),
                protocol_version: 5,
                genesis_hash: "00".into(),
                height: 1,
                tip_hash: "11".into(),
                cumulative_work: "2".into(),
                listen_addr: Some("host:1".into()),
                version: Some("0.1.0".into()),
            }),
            Message::Ping {
                nonce: 1,
                height: 7,
            },
            Message::Pong {
                nonce: 2,
                height: 8,
            },
            Message::GetHeaders {
                locator: vec![[1; 32], [2; 32]],
                max: 500,
            },
            Message::Headers {
                headers: vec![header],
            },
            Message::GetBlocks {
                hashes: vec![[3; 32]],
            },
            Message::Blocks {
                blocks: vec![block.clone(), block.clone()],
            },
            Message::NewBlock { block },
            Message::NewTx { tx },
            Message::GetPeers,
            Message::Peers {
                addrs: vec!["a:1".into(), "[::1]:2".into()],
            },
        ]
    }

    #[test]
    fn every_message_round_trips() {
        for message in every_message() {
            let decoded = Message::decode(&message.encode()).unwrap();
            assert_eq!(format!("{decoded:?}"), format!("{message:?}"));
        }
    }

    #[test]
    fn cut_or_extended_messages_are_errors() {
        for message in every_message() {
            let mut bytes = message.encode();
            for len in 0..bytes.len() {
                assert!(Message::decode(&bytes[..len]).is_err());
            }
            bytes.push(1);
            assert!(Message::decode(&bytes).is_err());
        }
        assert!(Message::decode(&[200]).is_err());
        assert!(Message::decode(b"not a message").is_err());
    }

    #[test]
    fn the_hello_of_an_older_node_still_tells_its_version() {
        let old = br#"{"type":"hello","p2p_version":2,"chain_id":"c","protocol_version":4,"genesis_hash":"00","height":0,"tip_hash":"00","cumulative_work":"1","listen_addr":null}"#;
        let Ok(Message::Hello(hello)) = Message::decode(old) else {
            panic!("not a hello")
        };
        assert_eq!((hello.p2p_version, hello.version), (2, None));
        let ours = String::from_utf8(every_message()[0].encode()).unwrap();
        assert!(
            ours.starts_with(r#"{"type":"hello","p2p_version":3"#),
            "{ours}"
        );
    }
}
