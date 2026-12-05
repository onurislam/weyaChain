//! Peer-to-peer wire messages (JSON inside the encrypted transport).

use blockchain_core::{Block, Transaction, block::BlockHeader};
use serde::{Deserialize, Serialize};

/// Bumped on any incompatible change to the messages or their meaning.
pub const P2P_VERSION: u32 = 2;
/// Headers returned per `Headers` message.
pub const MAX_HEADERS_PER_MESSAGE: usize = 500;
/// Blocks requested/returned per `Blocks` message (a block can be several hundred KiB).
pub const MAX_BLOCKS_PER_MESSAGE: usize = 8;
/// Addresses returned per `Peers` message.
pub const MAX_PEERS_PER_MESSAGE: usize = 50;
/// Upper bound on a locator sent to us.
pub const MAX_LOCATOR_ENTRIES: usize = 64;

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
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
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Message {
    Hello(Hello),
    Ping {
        nonce: u64,
    },
    Pong {
        nonce: u64,
    },
    /// Headers following the best locator entry we share (hashes are 64 hex characters).
    GetHeaders {
        locator: Vec<String>,
        max: u32,
    },
    Headers {
        headers: Vec<BlockHeader>,
    },
    GetBlocks {
        hashes: Vec<String>,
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

impl Message {
    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec(self).unwrap_or_default()
    }

    pub fn decode(bytes: &[u8]) -> Result<Message, String> {
        serde_json::from_slice(bytes).map_err(|error| format!("malformed message: {error}"))
    }

    #[allow(dead_code)]
    /// Short name for logs and per-type accounting.
    pub fn kind(&self) -> &'static str {
        match self {
            Message::Hello(_) => "hello",
            Message::Ping { .. } => "ping",
            Message::Pong { .. } => "pong",
            Message::GetHeaders { .. } => "get_headers",
            Message::Headers { .. } => "headers",
            Message::GetBlocks { .. } => "get_blocks",
            Message::Blocks { .. } => "blocks",
            Message::NewBlock { .. } => "new_block",
            Message::NewTx { .. } => "new_tx",
            Message::GetPeers => "get_peers",
            Message::Peers { .. } => "peers",
        }
    }
}

pub fn parse_hash(text: &str) -> Option<[u8; 32]> {
    hex::decode(text).ok()?.try_into().ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn messages_round_trip_and_unknown_types_fail() {
        let message = Message::GetHeaders {
            locator: vec!["00".repeat(32)],
            max: 500,
        };
        let decoded = Message::decode(&message.encode()).unwrap();
        assert_eq!(decoded.kind(), "get_headers");
        assert!(Message::decode(br#"{"type":"mystery"}"#).is_err());
        assert!(Message::decode(b"not json").is_err());
        assert!(parse_hash(&"ab".repeat(32)).is_some());
        assert!(parse_hash("abcd").is_none());
    }
}
