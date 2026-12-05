use crate::crypto::sha256;
use crate::transaction::Transaction;
use num_bigint::BigUint;
use serde::{Deserialize, Deserializer, Serialize, Serializer};
use std::time::{SystemTime, UNIX_EPOCH};

pub type Hash = [u8; 32];

/// 256-bit proof-of-work target (big-endian). A header is valid when its hash, read as a
/// big-endian 256-bit number, is less than or equal to the target. JSON form: 64 hex characters.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Target(pub [u8; 32]);

impl Target {
    /// Easiest possible target: every hash qualifies.
    pub const MAX: Target = Target([0xff; 32]);

    /// Target equivalent to the old rule "at least `bits` leading zero bits".
    pub fn from_leading_zero_bits(bits: u32) -> Option<Target> {
        if bits > 256 {
            return None;
        }
        let mut out = [0xffu8; 32];
        for bit in 0..bits as usize {
            out[bit / 8] &= !(0x80 >> (bit % 8));
        }
        Some(Target(out))
    }

    pub fn leading_zero_bits(&self) -> u32 {
        leading_zero_bits(&self.0)
    }

    pub fn to_biguint(&self) -> BigUint {
        BigUint::from_bytes_be(&self.0)
    }

    /// Saturates at `Target::MAX`.
    pub fn from_biguint(value: &BigUint) -> Target {
        let bytes = value.to_bytes_be();
        if bytes.len() > 32 {
            return Target::MAX;
        }
        let mut out = [0u8; 32];
        out[32 - bytes.len()..].copy_from_slice(&bytes);
        Target(out)
    }

    /// `self`, but never easier (numerically larger) than `max`.
    pub fn capped_at(self, max: Target) -> Target {
        if self.0.as_slice() > max.0.as_slice() {
            max
        } else {
            self
        }
    }

    pub fn is_met_by(&self, hash: &Hash) -> bool {
        hash.as_slice() <= self.0.as_slice()
    }

    /// Expected number of hashes for this target, floor(2^256 / (target + 1)), saturated to u128.
    pub fn work(&self) -> u128 {
        let numerator = BigUint::from(1u8) << 256usize;
        let work = numerator / (self.to_biguint() + 1u8);
        u128::try_from(work).unwrap_or(u128::MAX)
    }
}

impl Serialize for Target {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(self.0))
    }
}

impl<'de> Deserialize<'de> for Target {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        let text = String::deserialize(d)?;
        let bytes = hex::decode(&text).map_err(serde::de::Error::custom)?;
        let array: [u8; 32] = bytes
            .try_into()
            .map_err(|_| serde::de::Error::custom("target must be 32 bytes (64 hex characters)"))?;
        Ok(Target(array))
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BlockHeader {
    pub index: u64,
    pub prev_hash: Hash,
    pub merkle_root: Hash,
    /// Root of the account state after this block (see `state.rs`).
    pub state_root: Hash,
    pub timestamp: u64,
    pub target: Target,
    pub nonce: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Block {
    pub header: BlockHeader,
    pub transactions: Vec<Transaction>,
}

impl BlockHeader {
    pub fn hash(&self) -> Hash {
        let mut bytes = Vec::with_capacity(21 + 8 + 32 + 32 + 32 + 8 + 32 + 8);
        bytes.extend_from_slice(b"BLOCKCHAIN-CORE-BLOCK\0\x03");
        bytes.extend_from_slice(&self.index.to_le_bytes());
        bytes.extend_from_slice(&self.prev_hash);
        bytes.extend_from_slice(&self.merkle_root);
        bytes.extend_from_slice(&self.state_root);
        bytes.extend_from_slice(&self.timestamp.to_le_bytes());
        bytes.extend_from_slice(&self.target.0);
        bytes.extend_from_slice(&self.nonce.to_le_bytes());
        sha256(&bytes)
    }

    pub fn meets_difficulty(&self) -> bool {
        self.target.is_met_by(&self.hash())
    }
}

pub fn leading_zero_bits(h: &Hash) -> u32 {
    let mut count = 0;
    for byte in h {
        if *byte == 0 {
            count += 8;
        } else {
            count += byte.leading_zeros();
            break;
        }
    }
    count
}

pub fn merkle_root(txs: &[Transaction]) -> Hash {
    if txs.is_empty() {
        return [0u8; 32];
    }
    let mut layer: Vec<Hash> = txs
        .iter()
        .map(|t| {
            let mut leaf = b"BLOCKCHAIN-CORE-MERKLE-LEAF\0\x01".to_vec();
            leaf.extend_from_slice(&t.hash());
            sha256(&leaf)
        })
        .collect();
    while layer.len() > 1 {
        let mut next = Vec::new();
        let mut i = 0;
        while i < layer.len() {
            let left = layer[i];
            let right = if i + 1 < layer.len() {
                layer[i + 1]
            } else {
                layer[i]
            };
            let mut buf = Vec::with_capacity(64);
            buf.extend_from_slice(b"BLOCKCHAIN-CORE-MERKLE-NODE\0\x01");
            buf.extend_from_slice(&left);
            buf.extend_from_slice(&right);
            next.push(sha256(&buf));
            i += 2;
        }
        layer = next;
    }
    layer[0]
}

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum MiningError {
    #[error("difficulty must be at most 256 bits")]
    InvalidDifficulty,
    #[error("mining was cancelled")]
    Cancelled,
    #[error("nonce space exhausted")]
    NonceExhausted,
}

pub fn mine_block(
    mut header: BlockHeader,
    transactions: Vec<Transaction>,
) -> Result<Block, MiningError> {
    mine_block_with(&mut header, transactions, || false)
}

pub fn mine_block_with<F>(
    header: &mut BlockHeader,
    transactions: Vec<Transaction>,
    mut should_cancel: F,
) -> Result<Block, MiningError>
where
    F: FnMut() -> bool,
{
    header.merkle_root = merkle_root(&transactions);
    loop {
        if should_cancel() {
            return Err(MiningError::Cancelled);
        }
        if header.meets_difficulty() {
            return Ok(Block {
                header: header.clone(),
                transactions,
            });
        }
        header.nonce = header
            .nonce
            .checked_add(1)
            .ok_or(MiningError::NonceExhausted)?;
    }
}

pub fn current_timestamp() -> Result<u64, std::time::SystemTimeError> {
    Ok(SystemTime::now().duration_since(UNIX_EPOCH)?.as_secs())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Keypair;

    #[test]
    fn header_hash_is_stable_and_field_sensitive() {
        let header = BlockHeader {
            index: 3,
            prev_hash: [1; 32],
            merkle_root: [2; 32],
            state_root: [3; 32],
            timestamp: 4,
            target: Target::MAX,
            nonce: 6,
        };
        assert_eq!(header.hash(), header.clone().hash());
        let mut changed = header.clone();
        changed.nonce += 1;
        assert_ne!(header.hash(), changed.hash());
        let mut changed = header.clone();
        changed.state_root[0] ^= 1;
        assert_ne!(header.hash(), changed.hash());
    }

    #[test]
    fn merkle_root_handles_empty_single_and_odd_leaf_counts() {
        let a = Keypair::from_seed([31; 32]);
        let b = Keypair::from_seed([32; 32]);
        let tx_a = Transaction::transfer("merkle", 1, &a, b.address(), 1, 0, 0);
        let tx_b = Transaction::transfer("merkle", 1, &b, a.address(), 1, 0, 0);
        assert_eq!(merkle_root(&[]), [0; 32]);
        let single = merkle_root(std::slice::from_ref(&tx_a));
        assert_ne!(single, tx_a.hash());
        assert_ne!(
            merkle_root(&[tx_a.clone(), tx_b.clone(), tx_a.clone()]),
            merkle_root(&[tx_a, tx_b])
        );
    }

    #[test]
    fn mining_can_be_cancelled_and_detects_nonce_exhaustion() {
        let mut header = BlockHeader {
            index: 1,
            prev_hash: [0; 32],
            merkle_root: [0; 32],
            state_root: [0; 32],
            timestamp: 1,
            target: Target::from_leading_zero_bits(256).unwrap(),
            nonce: 0,
        };
        assert!(matches!(
            mine_block_with(&mut header, vec![], || true),
            Err(MiningError::Cancelled)
        ));
        header.nonce = u64::MAX;
        assert!(matches!(
            mine_block_with(&mut header, vec![], || false),
            Err(MiningError::NonceExhausted)
        ));
    }

    #[test]
    fn header_vectors_match_reference() {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/tx-v2.json");
        let v: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        let arr = |x: &serde_json::Value| -> [u8; 32] {
            hex::decode(x.as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap()
        };
        let num = |x: &serde_json::Value| -> u64 { x.as_str().unwrap().parse().unwrap() };
        for entry in v["headers"].as_array().unwrap() {
            let h = &entry["header"];
            let header = BlockHeader {
                index: num(&h["index"]),
                prev_hash: arr(&h["prev_hash"]),
                merkle_root: arr(&h["merkle_root"]),
                state_root: arr(&h["state_root"]),
                timestamp: num(&h["timestamp"]),
                target: Target(arr(&h["target"])),
                nonce: num(&h["nonce"]),
            };
            assert_eq!(
                hex::encode(header.hash()),
                entry["hash"].as_str().unwrap(),
                "{}",
                entry["name"]
            );
        }
    }
}
