//! Wallet functions for the browser, called from `apps/wallet/weya-core.js`.
//!
//! WebAssembly functions exchange only numbers, so bytes travel through two buffers: JavaScript
//! asks for an input buffer, fills it, calls a function and reads that many bytes of output.

use crate::crypto::Keypair;
use crate::transaction::Transaction;

/// `secret (32)` → `address (32) || Ed25519 public key (32) || ML-DSA public key (1312)`.
pub fn account(input: &[u8]) -> Option<Vec<u8>> {
    let key = Keypair::from_seed(input.try_into().ok()?);
    let public = key.public();
    Some([&key.address()[..], &public.ed25519, &public.mldsa[..]].concat())
}

/// `secret (32) || to (32) || amount u64 || fee u64 || nonce u64 || protocol version u32 ||
/// chain id` (numbers little-endian) → `transaction hash (32) || transaction as JSON`.
pub fn sign_transfer(input: &[u8]) -> Option<Vec<u8>> {
    let (secret, rest) = input.split_first_chunk::<32>()?;
    let (to, rest) = rest.split_first_chunk::<32>()?;
    let (amount, rest) = rest.split_first_chunk()?;
    let (fee, rest) = rest.split_first_chunk()?;
    let (nonce, rest) = rest.split_first_chunk()?;
    let (version, chain_id) = rest.split_first_chunk()?;
    let tx = Transaction::transfer(
        std::str::from_utf8(chain_id).ok()?,
        u32::from_le_bytes(*version),
        &Keypair::from_seed(*secret),
        *to,
        u64::from_le_bytes(*amount),
        u64::from_le_bytes(*fee),
        u64::from_le_bytes(*nonce),
    );
    let mut out = tx.hash().to_vec();
    serde_json::to_writer(&mut out, &tx).ok()?;
    Some(out)
}

#[cfg(all(target_arch = "wasm32", feature = "wallet-module"))]
mod exports {
    use std::sync::Mutex;

    static INPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());
    static OUTPUT: Mutex<Vec<u8>> = Mutex::new(Vec::new());

    #[unsafe(no_mangle)]
    extern "C" fn weya_input(len: usize) -> *mut u8 {
        let mut input = INPUT.lock().unwrap();
        *input = vec![0; len];
        input.as_mut_ptr()
    }

    #[unsafe(no_mangle)]
    extern "C" fn weya_output() -> *const u8 {
        OUTPUT.lock().unwrap().as_ptr()
    }

    /// Length of the output, or -1 if the input makes no sense.
    fn run(function: fn(&[u8]) -> Option<Vec<u8>>) -> i32 {
        let mut input = INPUT.lock().unwrap();
        let result = function(&input);
        // It held the wallet's secret.
        input.fill(0);
        std::hint::black_box(&input);
        let Some(result) = result else { return -1 };
        let len = result.len() as i32;
        *OUTPUT.lock().unwrap() = result;
        len
    }

    #[unsafe(no_mangle)]
    extern "C" fn weya_account() -> i32 {
        run(super::account)
    }

    #[unsafe(no_mangle)]
    extern "C" fn weya_sign_transfer() -> i32 {
        run(super::sign_transfer)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signed_transfer_is_what_the_node_accepts() {
        let mut input = vec![7u8; 32];
        input.extend([9; 32]);
        for value in [u64::MAX, 2, 3] {
            input.extend(value.to_le_bytes());
        }
        input.extend(crate::PROTOCOL_VERSION.to_le_bytes());
        input.extend(b"chain");
        let out = sign_transfer(&input).unwrap();
        let tx: Transaction = serde_json::from_slice(&out[32..]).unwrap();
        assert!(tx.verify_signature());
        assert_eq!(out[..32], tx.hash());
        let tx = tx.as_transfer().unwrap().clone();
        assert_eq!((tx.amount, tx.fee, tx.nonce), (u64::MAX, 2, 3));
        assert_eq!(tx.from[..], account(&[7; 32]).unwrap()[..32]);
    }

    #[test]
    fn incomplete_input_is_refused() {
        assert!(account(&[1; 31]).is_none());
        assert!(sign_transfer(&[1; 91]).is_none());
        assert!(sign_transfer(&[0xff; 100]).is_none(), "chain id not UTF-8");
    }
}
