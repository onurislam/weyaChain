use ed25519_dalek::{Signer, SigningKey, VerifyingKey};
use sha2::{Digest, Sha256};

pub fn sha256(data: &[u8]) -> [u8; 32] {
    let mut h = Sha256::new();
    h.update(data);
    let out = h.finalize();
    let mut a = [0u8; 32];
    a.copy_from_slice(&out);
    a
}

#[derive(Clone)]
pub struct Keypair {
    signing: SigningKey,
}

impl Keypair {
    #[cfg(not(target_arch = "wasm32"))]
    pub fn generate() -> Self {
        let mut csprng = rand::rngs::OsRng;
        let signing = SigningKey::generate(&mut csprng);
        Self { signing }
    }

    pub fn from_seed(seed: [u8; 32]) -> Self {
        Self {
            signing: SigningKey::from_bytes(&seed),
        }
    }

    pub fn public(&self) -> [u8; 32] {
        self.signing.verifying_key().to_bytes()
    }

    pub fn address(&self) -> Address {
        address_from_pubkey(&self.public())
    }

    pub fn sign(&self, msg: &[u8]) -> [u8; 64] {
        self.signing.sign(msg).to_bytes()
    }
}

pub type Address = [u8; 32];

pub fn address_from_pubkey(pubkey: &[u8; 32]) -> Address {
    sha256(pubkey)
}

pub fn verify(pubkey: &[u8; 32], msg: &[u8], sig: &[u8; 64]) -> bool {
    let vk = match VerifyingKey::from_bytes(pubkey) {
        Ok(v) => v,
        Err(_) => return false,
    };
    let s = ed25519_dalek::Signature::from_bytes(sig);
    // verify_strict also rejects small-order keys/nonces, so a signature cannot be
    // reshaped into another valid encoding (tx hashes include the signature bytes).
    vk.verify_strict(msg, &s).is_ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_honest_signature() {
        let key = Keypair::from_seed([7; 32]);
        let sig = key.sign(b"message");
        assert!(verify(&key.public(), b"message", &sig));
        assert!(!verify(&key.public(), b"other", &sig));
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
        assert!(!verify(&identity, b"anything", &sig));
        assert!(!verify(&identity, b"something else", &sig));
    }

    #[test]
    fn rejects_non_canonical_s() {
        // S + L encodes the same scalar but a different signature.
        const L: [u8; 32] = [
            0xed, 0xd3, 0xf5, 0x5c, 0x1a, 0x63, 0x12, 0x58, 0xd6, 0x9c, 0xf7, 0xa2, 0xde, 0xf9,
            0xde, 0x14, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x10,
        ];
        let key = Keypair::from_seed([9; 32]);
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
        assert!(verify(&key.public(), b"malleable", &sig));
        assert!(!verify(&key.public(), b"malleable", &forged));
    }
}
