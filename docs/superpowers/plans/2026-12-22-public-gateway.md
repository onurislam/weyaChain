# Public Gateway Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Make the gateway safe to put on the internet behind Coolify, with a versioned API, live updates, metrics and a cheap pending-pool file.

**Architecture:** The node keeps chain data and serves an internal RPC. The gateway is the only public process. A shared `http` module replaces the two hand-written request readers. The node publishes chain events over Server-Sent Events (SSE); the gateway holds one such stream and fans it out.

**Tech Stack:** Rust 1.90, blocking threads, existing crates only. Node 22 for scripts. Docker Compose, Coolify.

**Spec:** `docs/superpowers/specs/2026-12-22-public-gateway-design.md`

## Global Constraints

- No new Rust dependencies. The library's WASM build keeps working.
- Protocol version 4 and chain data do not change.
- Unversioned routes keep working on the node and the gateway.
- Work on the current branch, one local commit per task, no push. No personal data in any file.
- Every task ends with `cargo fmt --all`, `cargo clippy --all-targets --locked -- -D warnings`, `cargo test --locked` and `npm test`, all passing.

## Review Focus

- The process dies halfway through a pool append: the next start drops only that record, and later appends are not glued to it. (Task 1)
- A transaction evicted from a full pool does not return after a restart. (Task 1)
- A client sends one byte every few seconds: it is cut off at the total deadline. (Task 2)
- An event client stops reading: it is disconnected and delays nobody else. (Task 4)
- The node restarts while clients are listening: the gateway reconnects and clients get the current tip. (Task 4)

---

### Task 1: Append-only pool file

**Files:** Modify `src/pool.rs`, `src/main.rs`, `src/p2p/mod.rs`, `src/miner.rs` (test fixtures).

**Interfaces, produces:**
- `#[derive(Clone)] pub struct Journal { path: PathBuf, records: usize }`
- `Journal::open(path: &Path, legacy: &Path, chain: &Chain) -> R<(Journal, Vec<Transaction>)>`
- `Journal::append(&mut self, added: &Transaction, evicted: Option<&Transaction>, pool: &[Transaction]) -> R<()>`
- `Journal::rewrite(&mut self, pool: &[Transaction]) -> R<()>`
- `NodeState.pool_path` becomes `journal: Option<Journal>`.

File `<chain>.pending.jsonl`, one record per line: `{"add":<tx>}` or `{"drop":"<hash hex>"}`. Eviction writes both lines in one write. Each append is synced. A failed append truncates the file to its previous length. `append` rewrites instead when `records` exceeds twice `POOL_LIMITS.total`. The legacy `<chain>.pending.json` is read only when the new file is missing, and removed after the new file is safely written. Block handlers call `rewrite` only when the pool changed.

- [ ] **Step 1:** Write failing tests in `src/pool.rs`: `journal_survives_reopen`, `torn_last_record_is_dropped_and_next_append_is_readable`, `corrupt_middle_record_is_an_error`, `evicted_transaction_stays_out_after_reopen`, `legacy_file_is_converted_once`, `long_journal_is_compacted`. Each asserts the reopened pool equals the expected transaction list.
- [ ] **Step 2:** Measure the current cost: an `#[ignore]` test `measure_pool_accept` saves a pool of 10,000 once per accepted transaction and prints the milliseconds. Record the number.
- [ ] **Step 3:** Implement `Journal` and replace every `persist_pool_if_enabled` call.
- [ ] **Step 4:** Run the tests, then `measure_pool_accept` again and record the new number.
- [ ] **Step 5:** Commit `feat: append pending transactions instead of rewriting the pool file`.

### Task 2: Shared HTTP layer, connection limits, CORS and operator token

**Files:** Create `src/http.rs`. Modify `src/gateway.rs`, `src/main.rs`, `src/config.rs`.

**Interfaces, produces:**
- `pub struct Request { method, target, headers: Vec<(String, String)>, body: Vec<u8> }` with `header(&self, name: &str) -> Option<&str>`
- `pub fn read_request(stream: &mut TcpStream, max_body: usize, deadline: Duration) -> Result<Request, ReadError>`; `ReadError::{TooLarge, Malformed, TimedOut, Closed}`
- `pub enum Cors { Any, List(Vec<String>), Off }` with `parse(&str) -> R<Cors>` and `headers(&self, origin: Option<&str>) -> String`
- `pub fn write_response(stream, status: u16, content_type: &str, body: &[u8], extra_headers: &str) -> io::Result<()>`
- `pub struct Slots` with `acquire(&self, client: IpAddr) -> Option<SlotGuard>`; a dropped guard frees the slot.
- `pub fn token_matches(header: Option<&str>, token: &str) -> bool`, constant-time over SHA-256 digests.

Settings: `GATEWAY_CORS_ORIGINS` (comma list or `*`, default `*`), `GATEWAY_MAX_CONNECTIONS` (512), `GATEWAY_MAX_PER_CLIENT` (32), `OPERATOR_TOKEN` (at least 32 characters). Request deadline is 10 s in total. Total cap answers 503, per-client cap 429, deadline 408. The total cap applies before a thread is spawned; the per-client cap after the client address is known. A list answers with the matching origin and `Vary: Origin`; other origins get no CORS header. The node uses `Any` on devnet and `Off` elsewhere.

Operator routes are `/mine`, `/peers`, `/metrics`: 401 for a missing or wrong token, 403 when a testnet or mainnet node has no token, open on a devnet node without one.

- [ ] **Step 1:** Write failing tests: `slow_request_hits_total_deadline`, `slots_limit_total_and_per_client_and_release`, `cors_list_echoes_only_listed_origins`, `operator_routes_need_the_token`, `testnet_without_token_refuses_operator_routes`, `short_operator_token_is_a_config_error`, `gateway_never_forwards_operator_routes`.
- [ ] **Step 2:** Implement, moving both servers onto `http.rs`. Existing HTTP tests pass unchanged.
- [ ] **Step 3:** Commit `feat: limit connections, restrict origins and protect operator routes`.

### Task 3: `/v1` routes and OpenAPI description

**Files:** Create `src/openapi.json`. Modify `src/gateway.rs`.

**Interfaces, produces:** `const PUBLIC_ROUTES: &[(&str, &str, bool)]` (method, route, mining only), used by `route_allowed`; `fn unversioned(route: &str) -> &str`.

The gateway strips `/v1` before forwarding. `/v1/openapi.json` is OpenAPI 3.1, served by the gateway itself through `include_str!`, and describes parameters, bodies, responses and the error shape `{"error": string}`.

- [ ] **Step 1:** Write failing tests: `versioned_and_plain_routes_reach_the_same_upstream_route`, `openapi_lists_exactly_the_public_routes` (compares both directions), `v1_does_not_expose_operator_routes`, `double_v1_prefix_is_not_found`.
- [ ] **Step 2:** Implement and commit `feat: version the public API and describe it with OpenAPI`.

### Task 4: Live events

**Files:** Create `src/events.rs`. Modify `src/main.rs`, `src/p2p/mod.rs`, `src/gateway.rs`, `src/openapi.json`.

**Interfaces, produces:**
- `pub enum Event { Block { height: u64, hash: String }, Reorg { fork_height: u64, depth: u64, height: u64, hash: String } }`
- `pub struct Hub` with `publish(&self, Event)` and `subscribe(&self) -> Option<Receiver<Event>>`
- `pub fn between(old: &Chain, new: &Chain) -> Option<Event>`: `Reorg` when the old tip is not on the new chain, `Block` when the tip advanced, otherwise `None`.

Each subscriber has a bounded queue of 64; a full queue drops the subscriber. The node serves `/events` (8 streams at most) and sends the current tip first. A `block` event means "this is the tip now", so a long sync sends one event per installed stage. The gateway serves `/v1/events` with a heartbeat comment every 15 s, 256 streams in total and 8 per client, counted apart from normal connections. It reconnects to the node with 1 s to 30 s backoff.

With `?tx=<64 hex>` the gateway also sends `transaction` events carrying the `/transaction` response: at once, then on each chain event or heartbeat when it changed. It stops checking once `confirmations_required` is reached.

- [ ] **Step 1:** Write failing tests: `between_reports_block_reorg_and_nothing`, `full_subscriber_is_dropped_and_others_continue`, `stream_starts_with_current_tip`, `gateway_reconnects_after_node_restart`, `transaction_events_follow_status_changes`, `invalid_tx_parameter_is_400`, `event_streams_do_not_use_request_slots`.
- [ ] **Step 2:** Implement, publishing at the five places that change the chain (three in `main.rs`, two in `p2p/mod.rs`). Commit `feat: stream blocks, reorgs and transaction status`.

### Task 5: Metrics and alerts

**Files:** Create `src/metrics.rs`, `ops/prometheus.yml`, `ops/alerts.yml`. Modify `src/main.rs`, `src/gateway.rs`, `src/p2p/mod.rs`.

Node `/metrics` (operator route): `weya_height`, `weya_tip_timestamp_seconds`, `weya_peers{direction}`, `weya_pool_transactions`, `weya_reorgs_total`, `weya_last_reorg_depth`. Gateway metrics have their own listener, `GATEWAY_METRICS_BIND`, off by default: `weya_gateway_requests_total{route,status}`, `weya_gateway_rate_limited_total`, `weya_gateway_connections`, `weya_gateway_event_streams`. Unknown routes share the label `other`, so clients cannot create labels.

Alerts, all placeholder thresholds until measured: no new block for 10 minutes, fewer than 2 peers for 10 minutes, reorg depth of 6 or more, target down for 2 minutes.

- [ ] **Step 1:** Write failing tests: `node_metrics_report_height_peers_and_pool`, `unknown_routes_share_one_label`, `gateway_public_port_has_no_metrics`.
- [ ] **Step 2:** Implement. Validate the rules with `promtool check rules` from the official Prometheus image. Commit `feat: add metrics and alert rules`.

### Task 6: Coolify deployment, live check and documentation

**Files:** Create `compose.coolify.yaml`, `scripts/live-gateway-smoke.cjs`, `docs/DEPLOY.md`. Modify `compose.yaml`, `README.md`, `docs/DEVNET.md`, `docs/ROADMAP.md`, `SECURITY.md`.

`compose.coolify.yaml` runs `node` and `gateway` from the repository's Dockerfile, both without nginx. Only P2P port 9090 is published. The gateway has a health check and `GATEWAY_TRUST_PROXY=1`. `OPERATOR_TOKEN` and `GATEWAY_CORS_ORIGINS` are required variables. Check Coolify's current documentation for how a compose service gets its domain.

- [ ] **Step 1:** Write `live-gateway-smoke.cjs`: open `/v1/events?tx=`, send a transfer through `/v1/transactions`, mine, and expect a `transaction` event with status `confirmed`. Also assert that a foreign origin gets no CORS header and that `/v1/peers` is 404.
- [ ] **Step 2:** Run it against `compose.coolify.yaml` on a clean devnet chain with a local port override. Run the existing live smoke tests. Stop the containers afterwards.
- [ ] **Step 3:** Write the deployment guide, update the roadmap markers, commit `feat: deploy the node and gateway with Coolify`.

After Task 6: report. The single review runs right before a push. Installing on the server waits for the user.
