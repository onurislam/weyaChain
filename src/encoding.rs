//! The binary form of transactions, headers and blocks, used by the database, the peer-to-peer
//! messages and the pool file.
//!
//! Every value has exactly one encoding: all fields have a fixed order and size (numbers are
//! little-endian, text carries its length), and bytes left over at the end are an error.
//! Decoders take untrusted input. They return an error instead of panicking and reserve memory
//! only for bytes that are really there.

use crate::block::{Block, BlockHeader, Target};
use crate::crypto::{MLDSA_PUBLIC_BYTES, MLDSA_SIGNATURE_BYTES};
use crate::transaction::{
    CoinbaseTx, GenesisTx, KIND_COINBASE, KIND_GENESIS, KIND_TRANSFER, Transaction, TransferTx,
};
use std::sync::Arc;

pub const HEADER_BYTES: usize = 8 + 32 + 32 + 32 + 8 + 32 + 8;

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum DecodeError {
    #[error("data ends too early")]
    Truncated,
    #[error("unexpected bytes after the end")]
    TrailingBytes,
    #[error("text is not UTF-8")]
    InvalidText,
    #[error("unknown transaction kind {0}")]
    UnknownKind(u8),
}

type R<T> = Result<T, DecodeError>;

/// Reads values off the front of a byte slice.
pub struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    pub fn new(bytes: &'a [u8]) -> Self {
        Reader(bytes)
    }

    pub fn bytes(&mut self, len: usize) -> R<&'a [u8]> {
        let (head, rest) = self.0.split_at_checked(len).ok_or(DecodeError::Truncated)?;
        self.0 = rest;
        Ok(head)
    }

    pub fn array<const N: usize>(&mut self) -> R<[u8; N]> {
        let (head, rest) = self.0.split_first_chunk().ok_or(DecodeError::Truncated)?;
        self.0 = rest;
        Ok(*head)
    }

    pub fn u8(&mut self) -> R<u8> {
        self.array().map(|[byte]| byte)
    }

    pub fn u32(&mut self) -> R<u32> {
        self.array().map(u32::from_le_bytes)
    }

    pub fn u64(&mut self) -> R<u64> {
        self.array().map(u64::from_le_bytes)
    }

    /// `length u64 || UTF-8 bytes`, as in the bytes that transactions sign and hash.
    pub fn text(&mut self) -> R<String> {
        let len = usize::try_from(self.u64()?).map_err(|_| DecodeError::Truncated)?;
        let text = std::str::from_utf8(self.bytes(len)?).map_err(|_| DecodeError::InvalidText)?;
        Ok(text.to_owned())
    }

    /// `count u32`, then that many items.
    pub fn list<T>(&mut self, mut item: impl FnMut(&mut Self) -> R<T>) -> R<Vec<T>> {
        // Not reserved up front: the count is only a claim until the items have been read.
        (0..self.u32()?).map(|_| item(self)).collect()
    }

    pub fn finish(self) -> R<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(DecodeError::TrailingBytes)
        }
    }

    pub fn header(&mut self) -> R<BlockHeader> {
        Ok(BlockHeader {
            index: self.u64()?,
            prev_hash: self.array()?,
            merkle_root: self.array()?,
            state_root: self.array()?,
            timestamp: self.u64()?,
            target: Target(self.array()?),
            nonce: self.u64()?,
        })
    }

    pub fn transaction(&mut self) -> R<Transaction> {
        match self.u8()? {
            KIND_TRANSFER => Ok(Transaction::Transfer(TransferTx {
                chain_id: self.text()?,
                protocol_version: self.u32()?,
                from: self.array()?,
                pubkey: self.array()?,
                mldsa_pubkey: Arc::new(self.array::<MLDSA_PUBLIC_BYTES>()?),
                to: self.array()?,
                amount: self.u64()?,
                fee: self.u64()?,
                nonce: self.u64()?,
                signature: self.array()?,
                mldsa_signature: Arc::new(self.array::<MLDSA_SIGNATURE_BYTES>()?),
            })),
            KIND_COINBASE => Ok(Transaction::Coinbase(CoinbaseTx {
                chain_id: self.text()?,
                protocol_version: self.u32()?,
                height: self.u64()?,
                to: self.array()?,
                amount: self.u64()?,
            })),
            KIND_GENESIS => Ok(Transaction::Genesis(GenesisTx {
                to: self.array()?,
                amount: self.u64()?,
            })),
            kind => Err(DecodeError::UnknownKind(kind)),
        }
    }

    pub fn block(&mut self) -> R<Block> {
        Ok(Block {
            header: self.header()?,
            transactions: self.list(Self::transaction)?,
        })
    }
}

/// Decodes one value that fills all of `bytes`.
pub fn decode<'a, T>(bytes: &'a [u8], value: impl FnOnce(&mut Reader<'a>) -> R<T>) -> R<T> {
    let mut reader = Reader::new(bytes);
    let value = value(&mut reader)?;
    reader.finish()?;
    Ok(value)
}

pub fn write_list<T>(out: &mut Vec<u8>, items: &[T], mut item: impl FnMut(&mut Vec<u8>, &T)) {
    out.extend_from_slice(&(items.len() as u32).to_le_bytes());
    for value in items {
        item(out, value);
    }
}

/// The transactions of a block. See [`decode_transactions`].
pub fn encode_transactions(transactions: &[Transaction]) -> Vec<u8> {
    let mut out = Vec::with_capacity(list_len(transactions));
    write_list(&mut out, transactions, |out, tx| tx.write(out));
    out
}

pub fn decode_transactions(bytes: &[u8]) -> R<Vec<Transaction>> {
    decode(bytes, |reader| reader.list(Reader::transaction))
}

fn list_len(transactions: &[Transaction]) -> usize {
    4 + transactions
        .iter()
        .map(Transaction::encoded_len)
        .sum::<usize>()
}

impl Transaction {
    /// `kind u8`, the fields the signatures cover, the signatures.
    pub fn write(&self, out: &mut Vec<u8>) {
        out.push(self.kind());
        match self {
            Transaction::Transfer(tx) => {
                tx.write_signed_fields(out);
                out.extend_from_slice(&tx.signature);
                out.extend_from_slice(&*tx.mldsa_signature);
            }
            Transaction::Coinbase(tx) => out.extend_from_slice(&tx.body()),
            Transaction::Genesis(tx) => out.extend_from_slice(&tx.body()),
        }
    }

    pub fn encoded_len(&self) -> usize {
        match self {
            Transaction::Transfer(tx) => tx.encoded_len(),
            Transaction::Coinbase(tx) => 1 + 8 + tx.chain_id.len() + 4 + 8 + 32 + 8,
            Transaction::Genesis(_) => 1 + 32 + 8,
        }
    }
}

impl TransferTx {
    /// Size as a [`Transaction`]. Only the length of the chain id makes a difference.
    pub fn encoded_len(&self) -> usize {
        let keys = 32 + MLDSA_PUBLIC_BYTES;
        let signatures = 64 + MLDSA_SIGNATURE_BYTES;
        1 + 8 + self.chain_id.len() + 4 + 32 + keys + 32 + 3 * 8 + signatures
    }
}

impl BlockHeader {
    pub fn encode(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(HEADER_BYTES);
        self.write(&mut out);
        out
    }

    pub fn write(&self, out: &mut Vec<u8>) {
        out.extend_from_slice(&self.index.to_le_bytes());
        out.extend_from_slice(&self.prev_hash);
        out.extend_from_slice(&self.merkle_root);
        out.extend_from_slice(&self.state_root);
        out.extend_from_slice(&self.timestamp.to_le_bytes());
        out.extend_from_slice(&self.target.0);
        out.extend_from_slice(&self.nonce.to_le_bytes());
    }
}

impl Block {
    pub fn write(&self, out: &mut Vec<u8>) {
        self.header.write(out);
        write_list(out, &self.transactions, |out, tx| tx.write(out));
    }

    /// The size that `max_block_bytes` limits.
    pub fn encoded_len(&self) -> usize {
        HEADER_BYTES + list_len(&self.transactions)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::Keypair;

    fn block() -> Block {
        let key = Keypair::from_seed([1; 32]);
        Block {
            header: BlockHeader {
                index: 7,
                prev_hash: [1; 32],
                merkle_root: [2; 32],
                state_root: [3; 32],
                timestamp: 1_700_000_000,
                target: Target::MAX,
                nonce: u64::MAX,
            },
            transactions: vec![
                Transaction::coinbase("chain-ü", 5, 7, [4; 32], 50),
                Transaction::transfer("chain-ü", 5, &key, [5; 32], u64::MAX, 1, 2),
                Transaction::genesis([6; 32], 9),
            ],
        }
    }

    fn encoded(block: &Block) -> Vec<u8> {
        let mut out = Vec::new();
        block.write(&mut out);
        out
    }

    #[test]
    fn encodings_round_trip() {
        let block = block();
        let bytes = encoded(&block);
        assert_eq!(bytes.len(), block.encoded_len());
        let decoded = decode(&bytes, Reader::block).unwrap();
        assert_eq!(decoded.transactions, block.transactions);
        assert_eq!(decoded.header.hash(), block.header.hash());
        assert_eq!(block.header.encode().len(), HEADER_BYTES);
        let list = encode_transactions(&block.transactions);
        assert_eq!(decode_transactions(&list).unwrap(), block.transactions);
        for tx in &block.transactions {
            let mut bytes = Vec::new();
            tx.write(&mut bytes);
            assert_eq!(bytes.len(), tx.encoded_len());
        }
    }

    #[test]
    fn every_truncation_is_an_error() {
        let bytes = encoded(&block());
        for len in 0..bytes.len() {
            let result = decode(&bytes[..len], Reader::block);
            assert_eq!(result.unwrap_err(), DecodeError::Truncated, "{len} bytes");
        }
    }

    #[test]
    fn trailing_bytes_are_refused() {
        let mut bytes = encoded(&block());
        bytes.push(0);
        assert_eq!(
            decode(&bytes, Reader::block).unwrap_err(),
            DecodeError::TrailingBytes
        );
    }

    /// Whatever still decodes after a change must encode to exactly the changed bytes, or two
    /// different byte strings would stand for the same block.
    #[test]
    fn changed_bytes_never_panic_and_never_give_a_second_encoding() {
        let bytes = encoded(&block());
        for position in 0..bytes.len() {
            for change in [1, 0x80, 0xff] {
                let mut changed = bytes.clone();
                changed[position] ^= change;
                if let Ok(block) = decode(&changed, Reader::block) {
                    assert!(encoded(&block) == changed, "byte {position}");
                }
            }
        }
    }

    #[test]
    fn claimed_sizes_beyond_the_input_are_refused() {
        assert_eq!(
            decode_transactions(&u32::MAX.to_le_bytes()).unwrap_err(),
            DecodeError::Truncated
        );
        let mut text = vec![KIND_COINBASE];
        text.extend(u64::MAX.to_le_bytes());
        assert_eq!(
            decode(&text, Reader::transaction).unwrap_err(),
            DecodeError::Truncated
        );
        assert_eq!(
            decode(&[9], Reader::transaction).unwrap_err(),
            DecodeError::UnknownKind(9)
        );
    }
}
