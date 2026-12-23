//! Hashing and signatures.
//!
//! A wallet signs with two algorithms at once: Ed25519, which is proven in practice, and
//! ML-DSA-44 (FIPS 204), which a quantum computer cannot break as far as anyone knows. Both
//! signatures are required, so forging a transfer means breaking both.

use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use fips204::ml_dsa_44::{self, KG, PK_LEN, SIG_LEN};
use fips204::traits::{KeyGen, SerDes, Signer as _, Verifier as _};
use sha2::{Digest, Sha256};
use std::sync::Arc;

pub const MLDSA_PUBLIC_BYTES: usize = PK_LEN;
pub const MLDSA_SIGNATURE_BYTES: usize = SIG_LEN;

const ED25519_KEY_DOMAIN: &[u8] = b"WEYACHAIN-KEY-ED25519\0";
const MLDSA_KEY_DOMAIN: &[u8] = b"WEYACHAIN-KEY-MLDSA44\0";
const ADDRESS_DOMAIN: &[u8] = b"WEYACHAIN-ADDRESS\0";
/// FIPS 204 context string: a signature made for another purpose never verifies here.
const MLDSA_CONTEXT: &[u8] = b"WEYACHAIN-TX";

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut a = [0u8; 32];
    a.copy_from_slice(&out);
    a
}

/// Both public keys of a wallet.
#[derive(Clone, PartialEq, Eq)]
pub struct PublicKeys {
    pub ed25519: [u8; 32],
    pub mldsa: Arc<[u8; MLDSA_PUBLIC_BYTES]>,
}

/// Both signatures over one message.
#[derive(Clone, PartialEq, Eq)]
pub struct Signatures {
    pub ed25519: [u8; 64],
    pub mldsa: Arc<[u8; MLDSA_SIGNATURE_BYTES]>,
}

/// The keys of a wallet, both derived from one 32-byte secret.
#[derive(Clone)]
pub struct Keypair {
    ed25519: SigningKey,
    mldsa: Box<ml_dsa_44::PrivateKey>,
    public: PublicKeys,
}

impl Keypair {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn generate() -> Self {
        Self::from_seed(rand::random())
    }

    /// `secret` is all a wallet has to keep.
    pub fn from_seed(secret: [u8; 32]) -> Self {
        let seed = |domain: &[u8]| sha256(&[domain, &secret].concat());
        let ed25519 = SigningKey::from_bytes(&seed(ED25519_KEY_DOMAIN));
        let (mldsa_public, mldsa) = KG::keygen_from_seed(&seed(MLDSA_KEY_DOMAIN));
        let public = PublicKeys {
            ed25519: ed25519.verifying_key().to_bytes(),
            mldsa: Arc::new(mldsa_public.into_bytes()),
        };
        Self {
            ed25519,
            mldsa: Box::new(mldsa),
            public,
        }
    }

    pub fn public(&self) -> &PublicKeys {
        &self.public
    }

    pub fn address(&self) -> Address {
        self.public.address()
    }

    /// Deterministic: the same key and message always give the same signatures.
    pub fn sign(&self, msg: &[u8]) -> Signatures {
        let mldsa = self
            .mldsa
            .try_sign_with_seed(&[0; 32], msg, MLDSA_CONTEXT)
            .expect("signing fails only for a context over 255 bytes");
        Signatures {
            ed25519: self.ed25519.sign(msg).to_bytes(),
            mldsa: Arc::new(mldsa),
        }
    }
}

pub type Address = [u8; 32];

impl PublicKeys {
    pub fn address(&self) -> Address {
        address_of(&self.ed25519, &self.mldsa)
    }
}

/// An address commits to both public keys, so neither can be exchanged.
pub fn address_of(ed25519: &[u8; 32], mldsa: &[u8; MLDSA_PUBLIC_BYTES]) -> Address {
    sha256(&[ADDRESS_DOMAIN, ed25519, mldsa].concat())
}

/// The Ed25519 key a node identifies itself with to its peers. It never holds coins.
#[derive(Clone)]
pub struct NodeKey(SigningKey);

impl NodeKey {
    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self(SigningKey::from_bytes(&seed))
    }

    pub fn public(&self) -> [u8; 32] {
        self.0.verifying_key().to_bytes()
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.0.sign(msg).to_bytes()
    }
}

pub fn verify_ed25519(pubkey: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let vk = match VerifyingKey::from_bytes(pubkey) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let s = ed25519_dalek::Signature::from_bytes(sig);
    // verify_strict also rejects small-order keys/nonces, so a signature cannot be
    // reshaped into another valid encoding (tx hashes include the signature bytes).
    vk.verify_strict(msg, &s).is_ok()
}

pub fn verify_mldsa(
    pubkey: &[u8; MLDSA_PUBLIC_BYTES],
    msg: &[u8],
    sig: &[u8; MLDSA_SIGNATURE_BYTES],
) -> bool {
    ml_dsa_44::PublicKey::try_from_bytes(*pubkey)
        .is_ok_and(|key| key.verify(msg, sig, MLDSA_CONTEXT))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_honest_signature() {
        let key = NodeKey::from_seed([7; 32]);
        let sig = key.sign(b"message");
        assert!(verify_ed25519(&key.public(), b"message", &sig));
        assert!(!verify_ed25519(&key.public(), b"other", &sig));
    }

    #[test]
    fn rejects_small_order_key_signature_that_lenient_verify_accepts() {
        // Identity point as public key and as R with S = 0 satisfies the plain
        // verification equation for every message; verify_strict must refuse it.
        let mut identity = [0u8; 32];
        identity[0] = 1;
        let mut sig = [0u8; 64];
        sig[..32].copy_from_slice(&identity);
        let vk = VerifyingKey::from_bytes(&identity).unwrap();
        let parsed = ed25519_dalek::Signature::from_bytes(&sig);
        assert!(ed25519_dalek::Verifier::verify(&vk, b"anything", &parsed).is_ok());
        assert!(!verify_ed25519(&identity, b"anything", &sig));
        assert!(!verify_ed25519(&identity, b"something else", &sig));
    }

    #[test]
    fn rejects_non_canonical_s() {
        // S + L encodes the same scalar but a different signature.
        const L: [u8; 32] = [
            0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9,
            0xde, 0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
        ];
        let key = NodeKey::from_seed([9; 32]);
        let sig = key.sign(b"malleable");
        let mut carry = 0u16;
        let mut forged = sig;
        for i in 0..32 {
            let sum = sig[32 + i] as u16 + L[i] as u16 + carry;
            forged[32 + i] = sum as u8;
            carry = sum >> 8;
        }
        assert_eq!(carry, 0, "S + L must still fit in 32 bytes");
        assert_ne!(forged, sig);
        assert!(verify_ed25519(&key.public(), b"malleable", &sig));
        assert!(!verify_ed25519(&key.public(), b"malleable", &forged));
    }

    #[test]
    fn both_keys_come_from_one_secret() {
        let key = Keypair::from_seed([7; 32]);
        let again = Keypair::from_seed([7; 32]);
        assert!(key.public() == again.public());
        assert_eq!(key.address(), again.address());
        // Neither key is the secret itself, so publishing one algorithm's seed reveals no other.
        assert_ne!(key.public().ed25519, NodeKey::from_seed([7; 32]).public());
    }

    #[test]
    fn address_commits_to_both_keys() {
        let (a, b) = (Keypair::from_seed([1; 32]), Keypair::from_seed([2; 32]));
        let mixed = [
            address_of(&a.public().ed25519, &b.public().mldsa),
            address_of(&b.public().ed25519, &a.public().mldsa),
        ];
        assert!(!mixed.contains(&a.address()));
        assert!(!mixed.contains(&b.address()));
    }

    #[test]
    fn mldsa_signature_needs_the_context() {
        let key = Keypair::from_seed([7; 32]);
        let sig = key.sign(b"message");
        assert!(sig == key.sign(b"message"));
        assert!(verify_mldsa(&key.public().mldsa, b"message", &sig.mldsa));
        assert!(!verify_mldsa(&key.public().mldsa, b"other", &sig.mldsa));
        let bare = key.mldsa.try_sign_with_seed(&[0; 32], b"message", b"");
        assert!(!verify_mldsa(
            &key.public().mldsa,
            b"message",
            &bare.unwrap()
        ));
    }
}
