//! Read routes for the web apps: lists and pages instead of whole blocks.

use crate::store::{self, BlockSize, HistoryRow, Summary};
use crate::view::View;
use crate::{NodeState, parse_address, query_values, stored_block};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;
use weyachain::block::{BlockHeader, Hash};
use weyachain::transaction::{KIND_COINBASE, KIND_GENESIS, KIND_TRANSFER};
use weyachain::{Block, Chain, Transaction};

const BLOCKS_PER_PAGE: u64 = 50;
const TRANSACTIONS_PER_PAGE: usize = 100;
const HISTORY_PER_PAGE: usize = 50;
/// Pending transfers shown for one address.
const PENDING_PER_ADDRESS: usize = 50;
/// Remembered block sizes, about 5 MiB.
const MAX_SIZES: usize = 100_000;

pub type Answer = (u16, Value);

/// Transaction count and encoded size of blocks, which never change for a hash.
#[derive(Default)]
pub struct Sizes(Mutex<HashMap<Hash, BlockSize>>);

fn error(status: u16, message: impl std::fmt::Display) -> Answer {
    (status, json!({"error": message.to_string()}))
}

pub fn summary_json(summary: &Summary) -> Value {
    let to = hex::encode(summary.to);
    let hash = hex::encode(summary.hash);
    match summary.kind {
        KIND_TRANSFER => json!({
            "hash": hash, "type": "transfer", "from": hex::encode(summary.from), "to": to,
            "amount": summary.amount, "fee": summary.fee, "nonce": summary.nonce,
        }),
        KIND_COINBASE => {
            json!({"hash": hash, "type": "coinbase", "to": to, "amount": summary.amount})
        }
        KIND_GENESIS => {
            json!({"hash": hash, "type": "genesis", "to": to, "amount": summary.amount})
        }
        kind => json!({"hash": hash, "type": format!("unknown {kind}")}),
    }
}

/// Transactions as they are, or without the 8 KiB of keys and signatures each.
pub fn transactions_json(transactions: &[Transaction], signatures: bool) -> Value {
    if signatures {
        json!(transactions)
    } else {
        let row = |tx| summary_json(&Summary::of(tx));
        transactions.iter().map(row).collect()
    }
}

/// `signatures=0|1`, or the default of the route.
pub fn wants_signatures(query: &str, default: bool) -> bool {
    match query_values(query).get("signatures").map(String::as_str) {
        Some("0") => false,
        Some("1") => true,
        _ => default,
    }
}

/// `GET /blocks`: headers from the tip downwards, or from below `before`.
pub fn blocks(state: &Mutex<NodeState>, path: &Path, sizes: &Sizes, query: &str) -> Answer {
    let before = query_values(query).get("before").map(|v| v.parse::<u64>());
    let Ok(before) = before.transpose() else {
        return error(400, "before must be a height");
    };
    let mut page = Vec::new();
    {
        let guard = state.lock().unwrap();
        let end = guard.chain.headers.len().min(before.unwrap_or(u64::MAX));
        for height in (end.saturating_sub(BLOCKS_PER_PAGE)..end).rev() {
            let Some(entry) = guard.chain.headers.get(height) else {
                continue;
            };
            // Blocks in memory may not be on disk yet.
            let size = guard.chain.block(height);
            let size = size.map(|b| (b.transactions.len() as u32, b.encoded_len()));
            page.push((entry.header.clone(), entry.hash, size));
        }
    }
    let next = page
        .last()
        .map(|(header, ..): &(BlockHeader, Hash, _)| header.index)
        .filter(|h| *h > 0);
    let mut rows = Vec::with_capacity(page.len());
    for (header, hash, size) in page {
        let size = match size {
            Some(size) => Some(size),
            None => match size_on_disk(path, sizes, &header, &hash) {
                Ok(size) => size,
                Err(reason) => return error(500, reason),
            },
        };
        rows.push(json!({
            "header": header, "hash": hex::encode(hash),
            "transactions": size.map(|s| s.0), "size": size.map(|s| s.1),
        }));
    }
    (200, json!({"blocks": rows, "next": next}))
}

fn size_on_disk(
    path: &Path,
    sizes: &Sizes,
    header: &BlockHeader,
    hash: &Hash,
) -> store::R<Option<BlockSize>> {
    if path.as_os_str().is_empty() {
        return Ok(None);
    }
    if let Some(size) = sizes.0.lock().unwrap().get(hash) {
        return Ok(Some(*size));
    }
    let Some((count, bytes)) = store::shared(path)?.body_size(hash)? else {
        return Ok(None);
    };
    let size = (count, header.encode().len() + bytes);
    let mut known = sizes.0.lock().unwrap();
    if known.len() >= MAX_SIZES {
        known.clear();
    }
    known.insert(*hash, size);
    Ok(Some(size))
}

/// `GET /block`: the whole block, or with `offset` a page of it.
pub fn block(state: &Mutex<NodeState>, path: &Path, query: &str) -> Answer {
    let values = query_values(query);
    let guard = state.lock().unwrap();
    let height = match (values.get("height"), values.get("hash")) {
        (Some(height), None) => match height.parse::<u64>() {
            Ok(height) => Some(height).filter(|h| guard.chain.header(*h).is_some()),
            Err(_) => return error(400, "height must be a number"),
        },
        (None, Some(hash)) => match parse_address(hash) {
            Ok(hash) => guard.chain.height_of(&hash),
            Err(_) => return error(400, "hash must be 64 hex characters"),
        },
        _ => return error(400, "height or hash query parameter is required"),
    };
    let offset = values.get("offset").map(|v| v.parse::<usize>());
    let Ok(offset) = offset.transpose() else {
        return error(400, "offset must be a number");
    };
    let Some(height) = height else {
        return error(404, "block not found");
    };
    let tip = guard.chain.height().unwrap_or(height);
    let block = stored_block(&guard.chain, path, height);
    drop(guard);
    match (block, offset) {
        (Err(reason), _) => error(500, reason),
        (Ok(None), _) => error(410, "block body was pruned on this node"),
        (Ok(Some(block)), None) => (200, json!(block)),
        (Ok(Some(block)), Some(offset)) => {
            let signatures = wants_signatures(query, false);
            (
                200,
                block_page(&block, offset, signatures, tip - height + 1),
            )
        }
    }
}

fn block_page(block: &Block, offset: usize, signatures: bool, confirmations: u64) -> Value {
    let total = block.transactions.len();
    let start = offset.min(total);
    let end = total.min(start + TRANSACTIONS_PER_PAGE);
    let mut page = json!({
        "header": block.header,
        "hash": hex::encode(block.header.hash()),
        "confirmations": confirmations,
        "size": block.encoded_len(),
        "total": total,
        "transactions": transactions_json(&block.transactions[start..end], signatures),
        "next": (end < total).then_some(end),
    });
    if offset == 0 {
        // Enough to check the Merkle root without the transactions themselves.
        let hashes = block.transactions.iter().map(|tx| hex::encode(tx.hash()));
        page["transaction_hashes"] = hashes.collect();
    }
    page
}

/// `height-position` of a history row, to continue after it.
fn parse_cursor(text: &str) -> Option<(u64, u32)> {
    let (height, position) = text.split_once('-')?;
    Some((height.parse().ok()?, position.parse().ok()?))
}

/// `GET /address`: balance, nonces, pending transfers and, in archive mode, the history.
pub fn address(state: &Mutex<NodeState>, path: &Path, query: &str) -> Answer {
    let values = query_values(query);
    let Some(address) = values.get("address").and_then(|s| parse_address(s).ok()) else {
        return error(400, "address query parameter must be 64 hex characters");
    };
    let before = values.get("before").map(|text| parse_cursor(text));
    if before == Some(None) {
        return error(400, "before must be the next value of the previous page");
    }
    let mut guard = state.lock().unwrap();
    let nonce = guard.chain.nonce(&address);
    let tip = guard.chain.tip_entry().map_or([0; 32], |entry| entry.hash);
    let mut answer = json!({
        "tip_hash": hex::encode(tip),
        "address": hex::encode(address),
        "balance": guard.chain.balance(&address),
        "immature": guard.chain.immature_balance(&address),
        "nonce": nonce,
        "history": null,
        "next": null,
    });
    // Read under the lock, so that balance and history belong to the same chain.
    let rows = match history(path, &address, before.flatten()) {
        Ok(rows) => rows,
        Err(reason) => return error(500, reason),
    };
    if let Some(mut rows) = rows {
        let more = rows.len() > HISTORY_PER_PAGE;
        rows.truncate(HISTORY_PER_PAGE);
        let last = rows.last().filter(|_| more);
        answer["next"] = json!(last.map(|row| format!("{}-{}", row.height, row.position)));
        answer["history"] = rows
            .iter()
            .map(|row| history_json(&guard.chain, row))
            .collect();
    }
    let view = View::of(&mut guard);
    drop(guard);
    let (own, reserved, touching) = view.pending_of(&address);
    answer["next_nonce"] = json!(nonce + own);
    answer["reserved"] = json!(reserved);
    let newest = touching.iter().rev().take(PENDING_PER_ADDRESS);
    answer["pending"] = newest.map(|tx| summary_json(&Summary::of(tx))).collect();
    (200, answer)
}

/// One row more than a page if there are more; `None` on a node without address history.
fn history(
    path: &Path,
    address: &[u8; 32],
    before: Option<(u64, u32)>,
) -> store::R<Option<Vec<HistoryRow>>> {
    if path.as_os_str().is_empty() {
        return Ok(None);
    }
    let store = store::shared(path)?;
    if !store.keeps_address_history() {
        return Ok(None);
    }
    let rows = store.address_history(address, before, HISTORY_PER_PAGE + 1)?;
    Ok(Some(rows))
}

fn history_json(chain: &Chain, row: &HistoryRow) -> Value {
    let mut out = summary_json(&row.summary);
    out["height"] = json!(row.height);
    out["position"] = json!(row.position);
    out["timestamp"] = json!(chain.header(row.height).map(|header| header.timestamp));
    out
}

/// `GET /transaction`: where it stands and the transaction itself. A pruned node knows only the
/// transactions of the blocks it keeps.
pub fn transaction(state: &Mutex<NodeState>, path: &Path, query: &str) -> Answer {
    let values = query_values(query);
    let Some(hash) = values.get("hash").and_then(|s| parse_address(s).ok()) else {
        return error(400, "hash query parameter must be 64 hex characters");
    };
    match find_transaction(state, path, &hash) {
        Ok(answer) => answer,
        Err(reason) => error(500, reason),
    }
}

fn find_transaction(state: &Mutex<NodeState>, path: &Path, hash: &Hash) -> store::R<Answer> {
    let id = hex::encode(hash);
    let mut state = state.lock().unwrap();
    let found = if path.as_os_str().is_empty() {
        None
    } else {
        store::shared(path)?.find_tx(hash)?
    };
    if let Some((height, position)) = found
        && let Some(entry) = state.chain.headers.get(height)
    {
        let mut answer = json!({
            "hash": id,
            "status": "confirmed",
            "height": height,
            "block_hash": hex::encode(entry.hash),
            "timestamp": entry.header.timestamp,
            "confirmations": state.chain.height()? - height + 1,
        });
        let block = stored_block(&state.chain, path, height)?;
        if let Some(tx) = block
            .as_ref()
            .and_then(|b| b.transactions.get(position as usize))
        {
            answer["transaction"] = json!(tx);
        }
        return Ok((200, answer));
    }
    let view = View::of(&mut state);
    drop(state);
    Ok(match view.pending(hash) {
        Some(tx) => (
            200,
            json!({"hash": id, "status": "pending", "transaction": tx}),
        ),
        None => (404, json!({"hash": id, "status": "unknown"})),
    })
}

/// `GET /network`: the nodes connected to this one, without anything that identifies them.
pub fn network(state: &Mutex<NodeState>) -> Answer {
    let (tip, height) = {
        let guard = state.lock().unwrap();
        let tip = guard.chain.tip_entry().map_or([0; 32], |entry| entry.hash);
        (tip, guard.chain.height().unwrap_or(0))
    };
    (200, crate::p2p::public_view(&tip, height))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Pruning;
    use crate::store::tests::{grow, options, prune_chain, temp_db};
    use std::path::PathBuf;
    use weyachain::Keypair;

    /// A chain of `blocks` blocks with one transfer each, saved and mostly out of memory.
    fn served(name: &str, blocks: usize, pruning: Pruning) -> (Mutex<NodeState>, PathBuf, Chain) {
        let mut chain = prune_chain(name, &funded());
        for _ in 0..blocks {
            grow(&mut chain, &funded(), 1);
        }
        let whole = chain.clone();
        let db = temp_db(name);
        let path = db.with_extension("json");
        store::open_shared(&path, options(pruning)).unwrap();
        crate::save_chain(&mut chain, &path).unwrap();
        chain.release_saved_bodies();
        let state = Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        });
        (state, path, whole)
    }

    fn funded() -> Keypair {
        Keypair::from_seed([61; 32])
    }

    #[test]
    fn blocks_are_listed_in_pages_without_bodies() {
        let (state, path, chain) = served("list-blocks", 60, Pruning::Archive);
        let sizes = Sizes::default();
        let (status, first) = blocks(&state, &path, &sizes, "");
        assert_eq!(status, 200);
        let rows = first["blocks"].as_array().unwrap();
        assert_eq!((rows.len(), &first["next"]), (50, &json!(11)));
        let (_, second) = blocks(&state, &path, &sizes, "before=11");
        assert_eq!(second["next"], Value::Null);
        let all: Vec<&Value> = rows
            .iter()
            .chain(second["blocks"].as_array().unwrap())
            .collect();
        assert_eq!(all.len(), 61);
        for (row, height) in all.iter().zip((0..=60).rev()) {
            let block = chain.block(height).unwrap();
            assert_eq!(row["hash"], hex::encode(block.header.hash()));
            assert_eq!(row["header"], json!(block.header));
            assert_eq!(row["transactions"], block.transactions.len());
            assert_eq!(row["size"], block.encoded_len(), "block {height}");
        }
        assert_eq!(blocks(&state, &path, &sizes, "").1, first, "from memory");
        assert_eq!(blocks(&state, &path, &sizes, "before=x").0, 400);
        let empty = json!({"blocks": [], "next": null});
        assert_eq!(blocks(&state, &path, &sizes, "before=0"), (200, empty));
    }

    #[test]
    fn a_pruned_block_is_listed_without_a_size() {
        let pruning = Pruning::Pruned { keep_blocks: 22 };
        let (state, path, _) = served("list-pruned", 60, pruning);
        let (_, page) = blocks(&state, &path, &Sizes::default(), "before=12");
        assert_eq!(page["blocks"][0]["header"]["index"], 11);
        assert_eq!(page["blocks"][0]["transactions"], Value::Null);
        assert_eq!(page["blocks"][0]["size"], Value::Null);
        assert_eq!(block(&state, &path, "height=11&offset=0").0, 410);
    }

    #[test]
    fn a_block_is_served_in_pages_by_hash() {
        let mut chain = prune_chain("block-pages", &funded());
        let payments = (0..250).map(|nonce| {
            let version = weyachain::PROTOCOL_VERSION;
            Transaction::transfer("block-pages", version, &funded(), [9; 32], 1, 0, nonce)
        });
        let transactions = [
            vec![Transaction::coinbase("c", 5, 1, [1; 32], 50)],
            payments.collect(),
        ];
        let block_of_251 = Block {
            header: chain.header(0).unwrap().clone(),
            transactions: transactions.concat(),
        };
        let mut listed = Vec::new();
        let mut offset = Some(0);
        while let Some(at) = offset {
            let page = block_page(&block_of_251, at, false, 3);
            assert_eq!(page["total"], 251);
            assert_eq!(page.get("transaction_hashes").is_some(), at == 0);
            let rows = page["transactions"].as_array().unwrap().clone();
            assert!(rows.len() <= 100 && page.to_string().len() < 80_000);
            listed.extend(rows);
            offset = page["next"].as_u64().map(|n| n as usize);
        }
        let hashes: Vec<Value> = listed.iter().map(|tx| tx["hash"].clone()).collect();
        let first = block_page(&block_of_251, 0, false, 3);
        assert_eq!(json!(hashes), first["transaction_hashes"]);
        assert_eq!(listed[1]["from"], hex::encode(funded().address()));
        assert_eq!(listed[250]["nonce"], 249);
        assert!(listed[1].get("signature").is_none());
        let full = block_page(&block_of_251, 200, true, 3);
        assert_eq!(
            full["transactions"],
            json!(block_of_251.transactions[200..])
        );

        grow(&mut chain, &funded(), 1);
        let hash = hex::encode(chain.tip().unwrap().header.hash());
        let state = Mutex::new(NodeState {
            chain,
            pool: Vec::new(),
            journal: None,
            events: Default::default(),
            view: None,
        });
        let get = |query: &str| block(&state, Path::new(""), query);
        let (status, page) = get(&format!("hash={hash}&offset=0"));
        assert_eq!((status, &page["hash"]), (200, &json!(hash)));
        assert_eq!(page["confirmations"], 1);
        assert_eq!(get("height=1").1, get(&format!("hash={hash}")).1);
        assert_eq!(get("height=1&offset=900").1["transactions"], json!([]));
        assert_eq!(get(&format!("hash={}", "ab".repeat(32))).0, 404);
        assert_eq!(get("height=2").0, 404);
        for bad in ["", "height=x", "hash=12", "height=1&offset=-1"] {
            assert_eq!(get(bad).0, 400, "{bad}");
        }
    }

    #[test]
    fn an_address_shows_balance_pending_and_history() {
        let (state, path, chain) = served("address-page", 60, Pruning::Archive);
        let version = weyachain::PROTOCOL_VERSION;
        let next = chain.nonce(&funded().address());
        for nonce in [next, next + 1] {
            let tx =
                Transaction::transfer("address-page", version, &funded(), [9; 32], 4, 1, nonce);
            state.lock().unwrap().pool.push(tx);
        }
        let own = hex::encode(funded().address());
        let get = |query: &str| address(&state, &path, query);
        let (status, page) = get(&format!("address={own}"));
        assert_eq!(status, 200);
        assert_eq!(page["balance"], chain.balance(&funded().address()));
        assert_eq!(
            (&page["nonce"], &page["next_nonce"]),
            (&json!(60), &json!(62))
        );
        assert_eq!(page["reserved"], 10, "two times amount and fee");
        let tip = hex::encode(chain.tip_entry().unwrap().hash);
        assert_eq!(page["tip_hash"], tip);
        assert_eq!(page["pending"][0]["nonce"], 61, "newest first");
        assert_eq!(page["history"].as_array().unwrap().len(), 50);
        assert_eq!(page["history"][0]["height"], 60);
        assert_eq!(
            page["history"][0]["timestamp"],
            chain.header(60).unwrap().timestamp
        );
        let cursor = page["next"].as_str().unwrap();
        let (_, rest) = get(&format!("address={own}&before={cursor}"));
        let rows = rest["history"].as_array().unwrap();
        assert_eq!((rows.len(), &rest["next"]), (11, &Value::Null));
        assert_eq!(rows[0]["height"], 10);
        assert_eq!(rows[10]["type"], "genesis");
        // the receiver sees the pending transfers too, without them counting for its nonce
        let (_, other) = get(&format!("address={}", "09".repeat(32)));
        assert_eq!(other["pending"].as_array().unwrap().len(), 2);
        assert_eq!(
            (&other["next_nonce"], &other["reserved"]),
            (&json!(0), &json!(0))
        );
        let (_, unknown) = get(&format!("address={}", "ee".repeat(32)));
        assert_eq!(
            (&unknown["balance"], &unknown["history"]),
            (&json!(0), &json!([]))
        );
        for bad in ["", "address=12", &format!("address={own}&before=7")] {
            assert_eq!(get(bad).0, 400, "{bad}");
        }
    }

    #[test]
    fn a_full_node_says_it_has_no_history() {
        let (state, path, _) = served("address-full", 3, Pruning::Full);
        let own = hex::encode(funded().address());
        let (status, page) = address(&state, &path, &format!("address={own}"));
        assert_eq!((status, &page["history"]), (200, &Value::Null));
        assert_eq!(page["nonce"], 3);
    }

    #[test]
    fn a_transaction_comes_with_its_content() {
        let (state, path, chain) = served("tx-content", 30, Pruning::Full);
        let tx = chain.block(5).unwrap().transactions[1].clone();
        let query = format!("hash={}", hex::encode(tx.hash()));
        let (status, answer) = transaction(&state, &path, &query);
        assert_eq!((status, &answer["transaction"]), (200, &json!(tx)));
        assert_eq!(answer["timestamp"], chain.header(5).unwrap().timestamp);
    }
}
