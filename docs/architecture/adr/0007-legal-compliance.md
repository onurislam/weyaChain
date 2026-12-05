# ADR-0007: Legal and Compliance Risk Register

- Status: Proposed (revised per ADR-0009 on 2026-12-04; pending project owner approval)
- Tarih: 2026-12-03
- Source: `docs/ROADMAP.md` Phase 0/Phase 9, `docs/PROTOCOL.md`, `docs/DEVNET.md`, `docs/architecture/adr/0010-p2p-connectivity.md`, `genesis.json`, `src/main.rs`, `web/`, ADR-0001, ADR-0009

> **This document is not legal advice.** The risk areas and review items are intended to prepare for assessment by qualified counsel; it reaches no legal conclusion and makes no exemption or licensing decision for any jurisdiction.

## Context

The public network includes native-asset issuance (genesis), fee/reward economics, a test faucet, node/miner operations, and a browser wallet. `genesis.json` currently assigns `1000000` smallest units to one faucet address; `docs/DEVNET.md` says this key is for throwaway local testing and real funds must not be sent to it. `docs/PROTOCOL.md` records that the wallet backup is encrypted with the user's password using PBKDF2-SHA-256 (310,000 iterations) and AES-256-GCM and cannot be recovered if the password is forgotten. `docs/architecture/adr/0010-p2p-connectivity.md` says the HTTP API is a local development interface and should not be exposed publicly; `src/main.rs` defaults to loopback and requires `ALLOW_REMOTE_API=1` opt-in, but provides no auth/TLS. ADR-0005 proposed mainnet genesis allocation, issuance, fees, and vesting, but was superseded by ADR-0009; the current decision is rewards and fees using a worthless test coin (decision 5), with numeric parameters to be set after measurement.


> **ADR-0009 revision (2026-12-04):** This ADR was updated to match the accepted decision package in ADR-0009 (PoW, probabilistic finality, no PoS/PoA, worthless test coin). The risk register remains valid; only PoS/validator/ADR-0005 references were updated to ADR-0009.

**Scope note:** ADR-0009 defines the network as a test/showcase network with no real monetary value (A-1). Under this assumption, not every review in this ADR is required; only the subset needed for an open testnet (risk disclosure and "worthless coin" label, terms of use, data protection/logging policy, faucet abuse controls, wallet and key security, dependency audit) is mandatory. The full list (token classification, licensing, KYC/AML, tax) applies if the coin gains real value or a mainnet is planned; that also reopens the consensus decision under ADR-0010.

## Options

### Option 1 — Mainnet Without Review (simplest option)

No risk register; take the "open-source code, user is responsible" approach.

- Pro: Fastest path.
- Con: Token issuance, KYC/AML, licensing, and regional restrictions are not assessed.
- Con: Critical findings discovered after mainnet cannot be undone.

### Option 2 — Risk Register + Targeted Review (RECOMMENDED)

Create a risk register for the transfer-only scope; conduct jurisdiction-specific legal reviews for the native asset, faucet, node/API operations, and wallet. Tokens/DEX/smart contracts require separate review in a later phase.

- Pro: Compatible with ADR-0001; review is manageable because the scope is narrow.
- Pro: Adds a concrete "review complete" item to mainnet exit criteria.
- Con: Counsel and registration costs may arise in some jurisdictions.
- Con: Testnet incentives/faucet distribution may require KYC/sanctions processes.

### Option 3 — Regulated Product Scope

Design licensing, KYC/AML, and reporting processes from the outset for a product that issues DEX/tokens or provides custody or payment services.

- Pro: May be necessary for a broader product and institutional integration.
- Con: Does not match the first-release scope in ADR-0001.
- Con: Highest time and cost; this ADR does not select it.

## Comparison

| Criterion | Option 1 | Option 2 | Option 3 |
| --- | --- | --- | --- |
| Mainnet risk | High | Medium | Low (after review) |
| Scope/compliance | Fast | Medium | Slow |
| Alignment with ADR-0001 | Weak | Strong | Weak |
| Audit trail | None | Yes | Yes |

## Recommendation

**Option 2 is RECOMMENDED:** Create a risk register for the transfer-only scope in ADR-0001 and complete the reviews below before mainnet go/no-go. If tokens/DEX or smart contracts are added, update ADR-0007 and reconsider Option 3.

## Risk Register

| Risk area | Trigger | Current code | Required review |
| --- | --- | --- | --- |
| Token / native asset classification | Genesis allocation, issuance, vesting, genesis distribution | `genesis.json` has a single faucet allocation; ADR-0009 decides on a worthless test coin and rewards; mainnet supply/vesting are out of scope. | Legal opinion on asset classification and issuance in target jurisdictions; consistency with the whitepaper/economic model. |
| KYC / AML and sanctions screening | Faucet, testnet incentives, miner/seed operators, large genesis allocation | `DEV_FAUCET_SEED` is a local-test marker; testnet faucet is planned in `docs/ROADMAP.md` Phase 4. | KYC/AML policy, sanctions-list screening, faucet abuse controls, test-incentive participation rules. |
| Licensing and regulatory regimes | Public node operations, fees, payment/transfer services | HTTP API has no auth/TLS; separating public RPC is Phase 4 work. | Determine applicability of payment/VASP/EMI and similar regimes in relevant jurisdictions; document the basis for any exemption. |
| Regional restrictions | User and operator geography, hosted UI/API | Static UI and reverse proxy in `web/` run in local Compose. | Regions to serve/restrict, DNS/hosting and app-store restrictions, language and warning text. |
| Consumer protection and risk disclosure | Wallet, mining UI, user fund loss | Backup cannot be recovered if password is forgotten; ADR-0009 decision 4: probabilistic finality; confirmation count K set by measurement. | Terms of use, risk disclosures, loss scenarios, explanation of finality/wait times. |
| Data protection | Wallet backups, API logs, operator records, telemetry | PBKDF2/AES-GCM backup; API logs and public RPC plan. | Data inventory, retention period, DPIA/impact assessment, and log redaction for KVKK/GDPR and similar laws. |
| Custody and key management | Faucet seed, seed/checkpoint signing keys, release signing | Faucet seed is visible in local environment; Phase 7 HSM/KMS plan exists. | Key classification, HSM/KMS, rotation, backups, separation of duties, incident response. |
| Tax and accounting | Rewards, fees, genesis allocation, vesting | ADR-0009 decides rewards and fees; current code has no accounting. | Accounting and tax treatment of rewards/fees, reporting format, treasury policy. |
| Competition / market conduct | MEV, front-running, price manipulation if token/DEX is added | No DEX/contracts today, fee=0; `valid_pool_prefix` gives ordering authority (ADR-0002). | Measure ordering/censorship for transfer-only; analyze flash loans/front-running and price manipulation if DEX is added. |
| Cybersecurity obligations | Public API, P2P, wallet dependencies | API has no auth/TLS, TCP/JSON is unauthenticated, CORS `*` (`src/main.rs`). | Security audit, dependency audit (`cargo audit`/`cargo deny`), SBOM, bug bounty, responsible disclosure policy. |

## Required Reviews

1. List target jurisdictions and the asset/licensing scope note for each.
2. Native asset issuance memo: genesis allocation table, issuance, burn, vesting, transferability.
3. KYC/AML and sanctions policy: faucet, test incentives, miner/seed operators.
4. Terms of use, risk disclosure, privacy notice, and loss/finality warnings.
5. Wallet security review: key derivation, backup/restore, CSP, dependency pinning.
6. Data protection inventory and log/telemetry retention policy.
7. Key management and emergency authority: faucet, seed, checkpoint, release signing.
8. Tax/accounting opinion: issuance, reward, fee, treasury, and vesting events.
9. Independent security audit and evidence that findings are closed.
10. Reopen this ADR and obtain additional legal advice if tokens/DEX/smart contracts are added.

## Consequences and Open Work

- ADR-0008 mainnet exit criteria require all reviews in this list to be complete.
- Set numeric economic parameters (supply, rewards) from ADR-0009 decision 5 in the genesis file after measurement and, where needed, legal advice.
- ADR-0006 governance process includes decisions documenting who owns licensing/compliance responsibilities.
- This ADR makes no "legal/illegal" determination for any jurisdiction; it only lists questions to ask.
