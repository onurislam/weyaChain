# Package B1: post-quantum signatures

Status: approved. Date: 2026-12-22.

## Why

Transfers are signed with Ed25519. A large enough quantum computer could compute the private key from a public key, which every transfer reveals, and then spend whatever that address still holds. No such computer exists today, but changing the signature later means moving every user's coins. Before the first testnet it only costs a devnet reset.

## Goals

1. A transfer is valid only with two signatures over the same bytes: Ed25519 and ML-DSA-44 (FIPS 204).
2. An address commits to both public keys.
3. A wallet needs one 32-byte secret, from which both keys are derived. The recovery phrase in package B2 will encode the same secret.
4. The browser wallet creates keys and signs with the same Rust code as the node, compiled to WebAssembly.
5. Blocks and transactions are stored and sent between nodes in a compact binary form.
6. Limits count bytes, not only transactions, so large signatures cannot exhaust memory, disk or the 8 MiB message cap.

## Non-goals

The recovery phrase and the new web apps (B2), post-quantum key exchange between peers, migrating old chains or wallets, smart accounts, signature aggregation.

## What was measured

`fips204` 0.5.2, release build, on the development machine:

| | Ed25519 | ML-DSA-44 |
| --- | --- | --- |
| Public key and signature | 96 bytes | 3,732 bytes |
| Verify | 33 µs | 75 µs |
| Sign | not measured | 0.28 ms |
| Create key, sign and verify in WebAssembly (Node.js) | not measured | 0.84 ms |

A block of 1,000 transfers therefore takes about 0.11 s to verify on one core and about 3.9 MB in binary form. The WebAssembly test module is 76 KB, or 28 KB compressed.

## Approaches

**Signatures**

| Option | Trade-off |
| --- | --- |
| Both signatures required (proposed) | An attacker must break both. Protects against a quantum computer and against a flaw in the young ML-DSA code. Costs 96 bytes and 33 µs more than ML-DSA alone. |
| ML-DSA only | Simpler, but a bug in one unaudited library would expose every coin. |
| ML-DSA as an optional second kind of account | Keeps small transfers, but most users would stay on the unsafe kind. |

**ML-DSA library**

| Option | Trade-off |
| --- | --- |
| `fips204` (proposed) | No unsafe code, builds for WebAssembly, accepts our seeds, works with Rust 1.90, tested against the NIST and Wycheproof vectors. Its page makes no statement about an audit. |
| `ml-dsa` (RustCrypto) | More widely used. States that it was never independently audited. |

Falcon signatures are smaller, but NIST has not published the standard yet.

## Design

- **Protocol version 5.** Nodes refuse version 4 data with a clear message. Compose uses new volume names; old volumes are not deleted.
- **Keys.** `ed25519_seed = SHA256("WEYACHAIN-KEY-ED25519\0" || secret)` and `mldsa_seed = SHA256("WEYACHAIN-KEY-MLDSA44\0" || secret)`.
- **Address.** `SHA256("WEYACHAIN-ADDRESS\0" || ed25519_public || mldsa_public)`, still 32 bytes.
- **Transfer.** Carries both public keys and both signatures. Both cover the existing signing bytes, extended by the second public key. ML-DSA also uses the context string `WEYACHAIN-TX`. The cheap checks (size, address, nonce, balance, Ed25519) run before ML-DSA.
- **Binary form.** One canonical encoding for transactions, blocks and headers, used by the database, P2P and the pool file. Decoding rejects trailing bytes, so an object has exactly one encoding. The HTTP API stays JSON, with keys and signatures as hexadecimal text.
- **Block size.** A new genesis parameter `max_block_bytes`, 2 MiB. That is about 530 transfers per block, or 17 per second at 30-second blocks. `max_block_transactions` stays.
- **P2P.** A block response stops before it reaches the message cap instead of always holding 8 blocks.
- **Pool.** At most 32 MiB in addition to the existing limits. The fee rule becomes fee per transfer at equal size, which is unchanged, because all transfers are nearly the same size.
- **API.** `/pending` returns at most 100 transactions with a cursor, because a full pool would exceed the response limit. `/nonce` also returns the next nonce after the sender's pending transfers, so the wallet no longer downloads the pool to count them. `openapi.json` describes both.
- **Browser.** The library is built to WebAssembly and committed with a script that reproduces it; CI checks that the two match. The content security policy gains `'wasm-unsafe-eval'`, which allows WebAssembly but not `eval`. Wallet backups hold the 32-byte secret, still encrypted with the password. Old backups are refused with an explanation.

## Risks

- Neither ML-DSA library has a published audit that we found. Requiring Ed25519 as well limits the damage.
- The chain grows faster: full 2 MiB blocks would add about 6 GB a day. Pruned nodes keep only recent blocks, and package C automates pruning.
- Proof of work and hashes rely on SHA-256, which quantum computers weaken but do not break in any practical way known today.

## Done when

- A transfer with either signature missing, wrong or swapped is rejected by the pool, by block validation and over P2P.
- Rust and the browser module produce identical keys, addresses, signatures and hashes for the published test vectors.
- A full 2 MiB block is mined, sent to a peer, stored, reloaded and served by the API.
- Every canonical encoding round-trips, and changed or truncated bytes never cause a panic.
- All unit, web and live tests pass on a clean devnet, including a wallet transfer in a headless browser.
