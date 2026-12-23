# ADR-0011: Transfers signed with Ed25519 and ML-DSA-44

- Status: accepted, implemented in protocol version 5
- Date: 2026-12-22

## Context

A large quantum computer could compute an Ed25519 private key from the public key, which every transfer reveals, and spend what the address still holds. No such computer exists today. Changing the signature on a running network would mean moving every user's coins, while before the first testnet it only costs a devnet reset.

## Decision

1. A transfer is valid only with two signatures over the same bytes: Ed25519 and ML-DSA-44 (FIPS 204). Forging one means breaking both, so a flaw in the young ML-DSA code does not expose coins by itself.
2. An address is a hash of both public keys. Both keys come from one 32-byte secret, which is all a wallet has to keep.
3. ML-DSA comes from the `fips204` crate: no unsafe code, builds for WebAssembly, accepts our seeds. The browser runs the same Rust code as the node, and CI checks that the committed module matches the sources.
4. ML-DSA signatures are made without added randomness, so that test vectors are reproducible. FIPS 204 allows this. The randomised form protects better against attacks that measure or disturb the signing device; a hardware wallet should use it, and verification accepts both.
5. A transfer grows from about 0.3 KB to 3.9 KB. Blocks are therefore limited in bytes (`max_block_bytes`, 2 MiB), and storage, peers and the pool file use one binary form.
6. Node identities stay Ed25519 only. They protect connections, not coins.

## Alternatives

- **ML-DSA alone:** 96 bytes and 33 µs less per transfer, but one bug in an unaudited library would expose every coin.
- **An optional second kind of account:** small transfers stay possible, but most users would remain on the unsafe kind.
- **Falcon (FN-DSA):** smaller signatures, but no published NIST standard yet.

## Consequences

- About 530 transfers fit into a block, or 17 per second at 30-second blocks. Full blocks would add about 6 GB a day, which makes pruning matter.
- Checking a full block takes about 60 ms on one core.
- Chains and wallets from before version 5 cannot be continued.
- We found no published audit of `fips204`. It belongs in the scope of the independent audit (roadmap Phase 6).
- The key exchange between peers is still X25519. Peers exchange public data, so this has a lower priority.
