use crate::crypto::{Address, Keypair, sha256, verify};
use serde::{Deserialize, Serialize};

/// Protocol version spoken by this build (typed transactions).
pub const PROTOCOL_VERSION: u32 = 4;

pub const KIND_TRANSFER: u8 = 0x01;
pub const KIND_COINBASE: u8 = 0x02;
pub const KIND_GENESIS: u8 = 0x03;

const TX_DOMAIN: &[u8] = b"WEYACHAIN-TX\0";
const TX_HASH_DOMAIN: &[u8] = b"WEYACHAIN-TX-HASH\0\x01";

/// Typed transaction. JSON form is `{"type": "transfer" | "genesis", ...}`;
/// an unknown `type` is a deserialization error.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Transaction {
    Transfer(TransferTx),
    Coinbase(CoinbaseTx),
    Genesis(GenesisTx),
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct TransferTx {
    pub chain_id: String,
    pub protocol_version: u32,
    pub from: Address,
    pub pubkey: [u8; 32],
    pub to: Address,
    pub amount: u64,
    pub fee: u64,
    pub nonce: u64,
    #[serde(with = "hex_64")]
    pub signature: [u8; 64],
}

/// Block reward. Unsigned (the block's proof of work protects it); `height` makes the
/// hash unique per block even when the same miner earns the same reward.
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct CoinbaseTx {
    pub chain_id: String,
    pub protocol_version: u32,
    pub height: u64,
    pub to: Address,
    pub amount: u64,
}

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct GenesisTx {
    pub to: Address,
    pub amount: u64,
}

impl TransferTx {
    pub fn signing_bytes(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(TX_DOMAIN);
        buf.push(KIND_TRANSFER);
        buf.extend_from_slice(&(self.chain_id.len() as u64).to_le_bytes());
        buf.extend_from_slice(self.chain_id.as_bytes());
        buf.extend_from_slice(&self.protocol_version.to_le_bytes());
        buf.extend_from_slice(&self.from);
        buf.extend_from_slice(&self.pubkey);
        buf.extend_from_slice(&self.to);
        buf.extend_from_slice(&self.amount.to_le_bytes());
        buf.extend_from_slice(&self.fee.to_le_bytes());
        buf.extend_from_slice(&self.nonce.to_le_bytes());
        buf
    }

    pub fn verify_signature(&self) -> bool {
        if self.pubkey.iter().all(|b| *b == 0) {
            return false;
        }
        if crate::crypto::address_from_pubkey(&self.pubkey) != self.from {
            return false;
        }
        verify(&self.pubkey, &self.signing_bytes(), &self.signature)
    }

    pub fn hash(&self) -> [u8; 32] {
        let mut bytes = self.signing_bytes();
        bytes.extend_from_slice(TX_HASH_DOMAIN);
        bytes.extend_from_slice(&self.signature);
        sha256(&bytes)
    }
}

impl CoinbaseTx {
    /// Canonical body: `len(chain_id) u64 || chain_id || protocol_version u32 || height u64 || to || amount u64`.
    pub fn body(&self) -> Vec<u8> {
        let mut buf = Vec::new();
        buf.extend_from_slice(&(self.chain_id.len() as u64).to_le_bytes());
        buf.extend_from_slice(self.chain_id.as_bytes());
        buf.extend_from_slice(&self.protocol_version.to_le_bytes());
        buf.extend_from_slice(&self.height.to_le_bytes());
        buf.extend_from_slice(&self.to);
        buf.extend_from_slice(&self.amount.to_le_bytes());
        buf
    }

    pub fn hash(&self) -> [u8; 32] {
        let mut bytes = TX_HASH_DOMAIN.to_vec();
        bytes.push(KIND_COINBASE);
        bytes.extend_from_slice(&self.body());
        sha256(&bytes)
    }
}

impl GenesisTx {
    /// Canonical body: `to || amount u64 LE`.
    pub fn body(&self) -> Vec<u8> {
        let mut buf = Vec::with_capacity(40);
        buf.extend_from_slice(&self.to);
        buf.extend_from_slice(&self.amount.to_le_bytes());
        buf
    }

    pub fn hash(&self) -> [u8; 32] {
        let mut bytes = TX_HASH_DOMAIN.to_vec();
        bytes.push(KIND_GENESIS);
        bytes.extend_from_slice(&self.body());
        sha256(&bytes)
    }
}

impl Transaction {
    pub fn transfer(
        chain_id: impl Into<String>,
        protocol_version: u32,
        from: &Keypair,
        to: Address,
        amount: u64,
        fee: u64,
        nonce: u64,
    ) -> Self {
        let mut tx = TransferTx {
            chain_id: chain_id.into(),
            protocol_version,
            from: from.address(),
            pubkey: from.public(),
            to,
            amount,
            fee,
            nonce,
            signature: [0u8; 64],
        };
        tx.signature = from.sign(&tx.signing_bytes());
        Transaction::Transfer(tx)
    }

    pub fn coinbase(
        chain_id: impl Into<String>,
        protocol_version: u32,
        height: u64,
        to: Address,
        amount: u64,
    ) -> Self {
        Transaction::Coinbase(CoinbaseTx {
            chain_id: chain_id.into(),
            protocol_version,
            height,
            to,
            amount,
        })
    }

    pub fn genesis(to: Address, amount: u64) -> Self {
        Transaction::Genesis(GenesisTx { to, amount })
    }

    pub fn kind(&self) -> u8 {
        match self {
            Transaction::Transfer(_) => KIND_TRANSFER,
            Transaction::Coinbase(_) => KIND_COINBASE,
            Transaction::Genesis(_) => KIND_GENESIS,
        }
    }

    pub fn as_transfer(&self) -> Option<&TransferTx> {
        match self {
            Transaction::Transfer(tx) => Some(tx),
            _ => None,
        }
    }

    pub fn sender(&self) -> Option<Address> {
        self.as_transfer().map(|tx| tx.from)
    }

    /// Bytes covered by the signature. Genesis is unsigned; its canonical body is returned.
    pub fn signing_bytes(&self) -> Vec<u8> {
        match self {
            Transaction::Transfer(tx) => tx.signing_bytes(),
            Transaction::Coinbase(tx) => tx.body(),
            Transaction::Genesis(tx) => tx.body(),
        }
    }

    /// Coinbase and Genesis carry no signature and never verify.
    pub fn verify_signature(&self) -> bool {
        match self {
            Transaction::Transfer(tx) => tx.verify_signature(),
            Transaction::Coinbase(_) | Transaction::Genesis(_) => false,
        }
    }

    pub fn hash(&self) -> [u8; 32] {
        match self {
            Transaction::Transfer(tx) => tx.hash(),
            Transaction::Coinbase(tx) => tx.hash(),
            Transaction::Genesis(tx) => tx.hash(),
        }
    }
}

mod hex_64 {
    use serde::{Deserialize, Deserializer, Serializer};

    pub fn serialize<S: Serializer>(v: &[u8; 64], s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(&hex::encode(v))
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(d: D) -> Result<[u8; 64], D::Error> {
        let s = String::deserialize(d)?;
        let bytes = hex::decode(&s).map_err(serde::de::Error::custom)?;
        if bytes.len() != 64 {
            return Err(serde::de::Error::custom("expected 64 bytes"));
        }
        let mut out = [0u8; 64];
        out.copy_from_slice(&bytes);
        Ok(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::block::merkle_root;
    use serde_json::Value;

    fn vectors() -> Value {
        let path = concat!(env!("CARGO_MANIFEST_DIR"), "/tests/vectors/tx-v2.json");
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    fn arr32(v: &Value) -> [u8; 32] {
        hex::decode(v.as_str().unwrap())
            .unwrap()
            .try_into()
            .unwrap()
    }

    fn num(v: &Value) -> u64 {
        v.as_str().unwrap().parse().unwrap()
    }

    fn transfer_from(v: &Value) -> Transaction {
        assert_eq!(v["type"], "transfer");
        Transaction::Transfer(TransferTx {
            chain_id: v["chain_id"].as_str().unwrap().to_string(),
            protocol_version: v["protocol_version"].as_u64().unwrap() as u32,
            from: arr32(&v["from"]),
            pubkey: arr32(&v["pubkey"]),
            to: arr32(&v["to"]),
            amount: num(&v["amount"]),
            fee: num(&v["fee"]),
            nonce: num(&v["nonce"]),
            signature: hex::decode(v["signature"].as_str().unwrap())
                .unwrap()
                .try_into()
                .unwrap(),
        })
    }

    fn genesis_from(v: &Value) -> Transaction {
        assert_eq!(v["type"], "genesis");
        Transaction::genesis(arr32(&v["to"]), num(&v["amount"]))
    }

    fn coinbase_from(v: &Value) -> Transaction {
        assert_eq!(v["type"], "coinbase");
        Transaction::coinbase(
            v["chain_id"].as_str().unwrap(),
            v["protocol_version"].as_u64().unwrap() as u32,
            num(&v["height"]),
            arr32(&v["to"]),
            num(&v["amount"]),
        )
    }

    fn named_transfers(v: &Value) -> Vec<(String, Transaction)> {
        v["transfers"]
            .as_array()
            .unwrap()
            .iter()
            .map(|t| {
                (
                    t["name"].as_str().unwrap().to_string(),
                    transfer_from(&t["tx"]),
                )
            })
            .collect()
    }

    #[test]
    fn kind_constants_match_vectors() {
        let v = vectors();
        assert_eq!(v["kinds"]["transfer"], KIND_TRANSFER);
        assert_eq!(v["kinds"]["coinbase"], KIND_COINBASE);
        assert_eq!(v["kinds"]["genesis"], KIND_GENESIS);
    }

    #[test]
    fn transfer_vectors_match_reference() {
        let v = vectors();
        let alice = Keypair::from_seed([v["keys"]["alice_seed_byte"].as_u64().unwrap() as u8; 32]);
        let bob = Keypair::from_seed([v["keys"]["bob_seed_byte"].as_u64().unwrap() as u8; 32]);
        assert_eq!(hex::encode(alice.address()), v["keys"]["alice_address"]);
        assert_eq!(hex::encode(bob.address()), v["keys"]["bob_address"]);

        for entry in v["transfers"].as_array().unwrap() {
            let name = entry["name"].as_str().unwrap();
            let tx = transfer_from(&entry["tx"]);
            assert_eq!(
                hex::encode(tx.signing_bytes()),
                entry["signing_bytes"].as_str().unwrap(),
                "{name}: signing_bytes"
            );
            assert_eq!(
                hex::encode(tx.hash()),
                entry["hash"].as_str().unwrap(),
                "{name}: hash"
            );
            assert!(tx.verify_signature(), "{name}: signature");
            assert_eq!(tx.kind(), KIND_TRANSFER);
        }

        // Ed25519 is deterministic: signing again with the vector keys reproduces the signature.
        let t = &v["transfers"][0]["tx"];
        let rebuilt = Transaction::transfer(
            t["chain_id"].as_str().unwrap(),
            PROTOCOL_VERSION,
            &alice,
            bob.address(),
            num(&t["amount"]),
            num(&t["fee"]),
            num(&t["nonce"]),
        );
        assert_eq!(rebuilt, transfer_from(t));
    }

    #[test]
    fn genesis_vector_matches_reference() {
        let v = vectors();
        for entry in v["genesis"].as_array().unwrap() {
            let tx = genesis_from(&entry["tx"]);
            let Transaction::Genesis(g) = &tx else {
                panic!()
            };
            assert_eq!(hex::encode(g.body()), entry["body"].as_str().unwrap());
            assert_eq!(hex::encode(tx.hash()), entry["hash"].as_str().unwrap());
            assert_eq!(tx.kind(), KIND_GENESIS);
            assert!(!tx.verify_signature());
        }
    }

    #[test]
    fn coinbase_vector_matches_reference() {
        let v = vectors();
        for entry in v["coinbase"].as_array().unwrap() {
            let tx = coinbase_from(&entry["tx"]);
            let Transaction::Coinbase(c) = &tx else {
                panic!()
            };
            assert_eq!(hex::encode(c.body()), entry["body"].as_str().unwrap());
            assert_eq!(hex::encode(tx.hash()), entry["hash"].as_str().unwrap());
            assert_eq!(tx.kind(), KIND_COINBASE);
            assert!(!tx.verify_signature());
            let json = serde_json::to_value(&tx).unwrap();
            assert_eq!(json["type"], "coinbase");
            assert_eq!(serde_json::from_value::<Transaction>(json).unwrap(), tx);
        }
    }

    #[test]
    fn merkle_vectors_match_reference() {
        let v = vectors();
        let transfers = named_transfers(&v);
        let genesis = genesis_from(&v["genesis"][0]["tx"]);
        let coinbase = coinbase_from(&v["coinbase"][0]["tx"]);
        for entry in v["merkle"].as_array().unwrap() {
            let name = entry["name"].as_str().unwrap();
            let txs: Vec<Transaction> = match name {
                "empty" => vec![],
                "single_transfer" => vec![transfers[0].1.clone()],
                "coinbase_then_transfers" => {
                    vec![
                        coinbase.clone(),
                        transfers[0].1.clone(),
                        transfers[1].1.clone(),
                    ]
                }
                "genesis_then_transfers_odd" => {
                    vec![
                        genesis.clone(),
                        transfers[0].1.clone(),
                        transfers[1].1.clone(),
                    ]
                }
                other => panic!("unknown merkle vector {other}"),
            };
            let hashes: Vec<String> = txs.iter().map(|t| hex::encode(t.hash())).collect();
            let expected: Vec<String> = entry["hashes"]
                .as_array()
                .unwrap()
                .iter()
                .map(|h| h.as_str().unwrap().to_string())
                .collect();
            assert_eq!(hashes, expected, "{name}: leaf hashes");
            assert_eq!(
                hex::encode(merkle_root(&txs)),
                entry["root"].as_str().unwrap(),
                "{name}: root"
            );
        }
    }

    #[test]
    fn json_roundtrip_uses_type_tag() {
        let v = vectors();
        let tx = transfer_from(&v["transfers"][0]["tx"]);
        let json = serde_json::to_value(&tx).unwrap();
        assert_eq!(json["type"], "transfer");
        assert_eq!(serde_json::from_value::<Transaction>(json).unwrap(), tx);
        let g = genesis_from(&v["genesis"][0]["tx"]);
        let json = serde_json::to_value(&g).unwrap();
        assert_eq!(json["type"], "genesis");
        assert_eq!(serde_json::from_value::<Transaction>(json).unwrap(), g);
    }

    #[test]
    fn unknown_or_missing_type_is_rejected() {
        let v = vectors();
        let mut json = serde_json::to_value(transfer_from(&v["transfers"][0]["tx"])).unwrap();
        json["type"] = Value::from("token_mint");
        assert!(serde_json::from_value::<Transaction>(json.clone()).is_err());
        json["type"] = Value::from("mystery");
        assert!(serde_json::from_value::<Transaction>(json.clone()).is_err());
        json.as_object_mut().unwrap().remove("type");
        assert!(serde_json::from_value::<Transaction>(json).is_err());
    }

    #[test]
    fn changing_kind_byte_invalidates_signature() {
        let v = vectors();
        let Transaction::Transfer(tx) = transfer_from(&v["transfers"][0]["tx"]) else {
            panic!()
        };
        assert!(tx.verify_signature());
        let mut bytes = tx.signing_bytes();
        let kind_offset = TX_DOMAIN.len();
        assert_eq!(bytes[kind_offset], KIND_TRANSFER);
        bytes[kind_offset] = KIND_GENESIS;
        assert!(!verify(&tx.pubkey, &bytes, &tx.signature));
    }
}
