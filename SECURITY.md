# Security Policy

WeyaChain is an early prototype. It has not been audited, the coin has no value, and there is no public network yet. Even so, security reports are taken seriously: consensus, signature and P2P bugs found now are far cheaper to fix than after a testnet launch.

## Reporting a vulnerability

Please **do not open a public issue** for a security problem.

Report it privately through GitHub instead: open the repository's **Security** tab and choose **Report a vulnerability**, or go directly to <https://github.com/onurislam/weyaChain/security/advisories/new>.

A useful report includes:

- what is affected (file, function, endpoint or message type),
- how to reproduce it, ideally with a failing test or a minimal script,
- what an attacker gains (for example: a chain split, accepting an invalid block, stealing or freezing funds, crashing a node remotely).

You can expect an acknowledgement within a week. Once the issue is confirmed, the fix is developed in a private advisory and you will be credited in it unless you prefer otherwise. There is no bug bounty at this stage.

## Scope

In scope:

- consensus rules: block, transaction and state-root validation, difficulty, fork choice, reorg handling;
- cryptography: signatures, hashing, domain separation, the P2P handshake;
- remote denial of service against a node or the gateway;
- the browser wallet's key handling and encrypted backup;
- the testnet faucet paying more than its limits allow, or giving away its key.

Out of scope:

- the devnet faucet seed in `genesis.json` and the docs, which is public on purpose;
- the HTTP API being reachable without authentication when you deliberately bind it to a public address (`ALLOW_REMOTE_API=1`), except for the operator routes, which need a token on testnet and mainnet; the `gateway` process is the intended public entry point;
- placeholder values in the testnet and mainnet genesis files;
- findings that need a 51% hash-power majority, which proof of work cannot prevent by design.

## Supported versions

Only the latest commit on `main` is supported. There are no releases yet.
