//! `weyachain-node db <subcommand>`: inspecting, verifying, converting and pruning the chain
//! database. All of them work on the files only; `info`, `verify` and `backup` also work while
//! a node is running, `prune`, `migrate` and `import-json` need the node stopped.

use crate::store::{self, Pruning, R, Store, StoreOptions, VerifyMode};
use std::path::Path;
use weyachain::Chain;

fn arg<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == format!("--{name}"))
        .map(|pair| pair[1].as_str())
}

pub fn run(args: &[String]) -> R<()> {
    let Some((sub, rest)) = args.split_first() else {
        return Err("usage: db info|verify|prune|migrate|import-json|backup [--data PATH]".into());
    };
    let config = crate::config::load(rest)?;
    let path = config.chain_data;
    match sub.as_str() {
        "info" => {
            let info = store::read_info(&path)?;
            println!("Database: {}", store::db_path(&path).display());
            println!("Schema version: {}", info.schema_version);
            println!("Network: {}", info.network);
            println!("Chain ID: {}", info.chain_id);
            println!("Protocol version: {}", info.protocol_version);
            println!("Tip height: {}", info.tip_height);
            println!("Tip hash: {}", info.tip_hash);
            println!("History mode: {}", info.pruning);
            println!("Keep blocks: {}", info.keep_blocks);
            println!("Bodies pruned below height: {}", info.pruned_below);
            println!("Block bodies stored: {}", info.block_bodies);
            println!("Transaction index rows: {}", info.tx_index_rows);
            println!("Address index rows: {}", info.addr_index_rows);
            println!("File size: {} bytes", info.file_bytes);
            Ok(())
        }
        "verify" => {
            let chain = store::load_read_only(&path, VerifyMode::Replay)?;
            println!(
                "Database is consistent: full replay of {} blocks reproduces the stored state",
                chain.headers.len()
            );
            Ok(())
        }
        "prune" => {
            let mode = arg(rest, "mode").ok_or("db prune needs --mode archive|full|pruned")?;
            let keep = arg(rest, "keep-blocks")
                .map(|v| v.parse::<u64>())
                .transpose()
                .map_err(|_| "--keep-blocks must be a number")?;
            let target = Pruning::parse(mode, keep)?;
            let store = Store::open_with(&store::db_path(&path), StoreOptions::default())?;
            store.set_pruning(target)?;
            drop(store);
            let info = store::read_info(&path)?;
            println!(
                "History mode is now '{}' (bodies stored: {}, pruned below height {})",
                info.pruning, info.block_bodies, info.pruned_below
            );
            Ok(())
        }
        "migrate" => {
            let (from, to) = store::migrate(&path)?;
            if from == to {
                println!("Schema is already at version {to}; nothing to do");
            } else {
                println!("Migrated schema {from} -> {to}");
            }
            Ok(())
        }
        "import-json" => {
            let from = arg(rest, "from").ok_or("db import-json needs --from <chain.json>")?;
            let summary = import_json(Path::new(from), &path, config.network.name())?;
            println!("{summary}");
            Ok(())
        }
        "backup" => {
            let to = arg(rest, "to").ok_or("db backup needs --to <path>")?;
            store::backup(&path, Path::new(to))?;
            println!(
                "Copied {} to {}",
                store::db_path(&path).display(),
                store::db_path(Path::new(to)).display()
            );
            Ok(())
        }
        other => Err(format!("unknown db subcommand '{other}'").into()),
    }
}

/// Converts a legacy `chain.json` snapshot into a database: the snapshot is replay-validated
/// (every block, signature and state root), written in one go, then re-read and compared. The
/// source file is not modified. Refuses to overwrite an existing database.
pub fn import_json(from: &Path, to: &Path, network: &str) -> R<String> {
    let target = store::db_path(to);
    if target.exists() {
        return Err(format!("{} already exists; refusing to overwrite", target.display()).into());
    }
    let text = std::fs::read_to_string(from)
        .map_err(|e| format!("cannot read {}: {e}", from.display()))?;
    // Validation happens before any file is created.
    let chain = Chain::from_json(&text)?;
    let tip = chain.tip()?.header.hash();
    let result = (|| -> R<()> {
        let options = StoreOptions {
            network: network.to_owned(),
            ..StoreOptions::default()
        };
        let store = Store::open_with(&target, options)?;
        store.save(&chain)?;
        let back = store.load(VerifyMode::Replay)?;
        if back.tip()?.header.hash() != tip || back.state_root() != chain.state_root() {
            return Err("the stored copy differs from the snapshot".into());
        }
        Ok(())
    })();
    if let Err(error) = result {
        std::fs::remove_file(&target).ok();
        return Err(error);
    }
    Ok(format!(
        "Imported {} blocks (tip {}) from {} into {}",
        chain.headers.len(),
        hex::encode(tip),
        from.display(),
        target.display()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use weyachain::chain::{ChainParams, CoinMetadata, genesis_block};
    use weyachain::{Keypair, Transaction};

    const PARAMS: ChainParams = ChainParams {
        block_reward: 50,
        min_fee: 0,
        coinbase_maturity: 2,
        target_block_time: 30,
        retarget_interval: 0,
        max_block_transactions: 100,
        max_block_bytes: 2 * 1024 * 1024,
        max_reorg_depth: 5,
    };

    fn legacy_chain(blocks: usize) -> (Chain, Keypair) {
        let coin = CoinMetadata {
            name: "Migration Coin".into(),
            symbol: "MGC".into(),
            decimals: 2,
        };
        let funded = Keypair::from_seed([81; 32]);
        let genesis = genesis_block(0, vec![(funded.address(), 100_000)], &coin, PARAMS).unwrap();
        let mut chain = Chain::new_with_coin(
            "migration-test".into(),
            weyachain::PROTOCOL_VERSION,
            genesis,
            coin,
            PARAMS,
        )
        .unwrap();
        for i in 0..blocks {
            let tx = Transaction::transfer(
                "migration-test",
                weyachain::PROTOCOL_VERSION,
                &funded,
                [(i % 200) as u8 + 5; 32],
                3,
                0,
                i as u64,
            );
            let block = crate::make_block(&chain, [1; 32], vec![tx]).unwrap();
            chain.add_block(block).unwrap();
        }
        (chain, funded)
    }

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("bc-dbcmd-{name}-{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_json_snapshot_is_migrated_into_the_database_and_nothing_is_lost() {
        let dir = scratch("import");
        let (chain, funded) = legacy_chain(25);
        let json_path = dir.join("chain.json");
        std::fs::write(&json_path, chain.to_json().unwrap()).unwrap();
        let before = std::fs::read(&json_path).unwrap();

        let summary = import_json(&json_path, &json_path, "devnet").unwrap();
        assert!(summary.contains("Imported 26 blocks"), "{summary}");
        assert_eq!(
            std::fs::read(&json_path).unwrap(),
            before,
            "the snapshot is left untouched"
        );

        // the database reproduces the snapshot exactly and passes a full replay
        let loaded = store::load_read_only(&json_path, VerifyMode::Replay).unwrap();
        assert_eq!(
            loaded.tip().unwrap().header.hash(),
            chain.tip().unwrap().header.hash()
        );
        assert_eq!(loaded.state_root(), chain.state_root());
        assert_eq!(
            loaded.balance(&funded.address()),
            chain.balance(&funded.address())
        );
        assert_eq!(loaded.nonce(&funded.address()), 25);
        for height in 0..=25 {
            let expected = chain.block(height).unwrap();
            let stored = crate::stored_block(&loaded, &json_path, height)
                .unwrap()
                .unwrap();
            assert_eq!(stored.header.hash(), expected.header.hash());
            assert_eq!(stored.transactions, expected.transactions);
        }
        // the transaction index was built from the history
        let info = store::read_info(&json_path).unwrap();
        assert_eq!(info.tip_height, 25);
        assert!(info.tx_index_rows >= 25);
        // importing again is refused, the existing database is not touched
        let error = import_json(&json_path, &json_path, "devnet")
            .unwrap_err()
            .to_string();
        assert!(error.contains("already exists"), "{error}");
    }

    #[test]
    fn a_damaged_or_foreign_snapshot_is_rejected_and_leaves_no_database_behind() {
        let dir = scratch("import-bad");
        let (chain, _) = legacy_chain(6);
        // tampered balance
        let mut value: serde_json::Value = serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        value["balances"][0][1] = serde_json::json!(999_999_999u64);
        let tampered = dir.join("tampered.json");
        std::fs::write(&tampered, value.to_string()).unwrap();
        assert!(import_json(&tampered, &tampered, "devnet").is_err());
        assert!(!store::exists(&tampered));
        // not JSON at all, and a missing file
        let garbage = dir.join("garbage.json");
        std::fs::write(&garbage, "{{{").unwrap();
        assert!(import_json(&garbage, &garbage, "devnet").is_err());
        assert!(!store::exists(&garbage));
        assert!(import_json(&dir.join("absent.json"), &dir.join("absent.json"), "devnet").is_err());
        // a snapshot of the old protocol (v2, no state root) is refused with a clear error
        let mut old: serde_json::Value = serde_json::from_str(&chain.to_json().unwrap()).unwrap();
        old["protocol_version"] = serde_json::json!(2);
        let legacy = dir.join("legacy.json");
        std::fs::write(&legacy, old.to_string()).unwrap();
        assert!(import_json(&legacy, &legacy, "devnet").is_err());
        assert!(!store::exists(&legacy));
    }

    #[test]
    fn db_subcommands_info_verify_prune_backup_and_migrate_work_on_a_real_database() {
        let dir = scratch("commands");
        let (chain, _) = legacy_chain(40);
        let path = dir.join("chain.json");
        std::fs::write(&path, chain.to_json().unwrap()).unwrap();
        let data = path.to_string_lossy().to_string();
        let a = |list: &[&str]| -> Vec<String> { list.iter().map(|s| s.to_string()).collect() };
        run(&a(&["import-json", "--from", &data, "--data", &data])).unwrap();
        run(&a(&["info", "--data", &data])).unwrap();
        run(&a(&["verify", "--data", &data])).unwrap();
        run(&a(&["migrate", "--data", &data])).unwrap();
        // backup into a second file, then prune the copy, never the original
        let copy = dir.join("copy.json").to_string_lossy().to_string();
        run(&a(&["backup", "--data", &data, "--to", &copy])).unwrap();
        assert!(
            run(&a(&["backup", "--data", &data, "--to", &copy])).is_err(),
            "no overwrite"
        );
        // the copy holds every block, including those a node does not keep in memory
        run(&a(&["verify", "--data", &copy])).unwrap();
        let copied = store::read_info(Path::new(&copy)).unwrap();
        assert_eq!(copied.block_bodies, 41);
        assert_eq!(
            copied.tx_index_rows,
            store::read_info(&path).unwrap().tx_index_rows
        );
        run(&a(&[
            "prune",
            "--data",
            &copy,
            "--mode",
            "pruned",
            "--keep-blocks",
            "22",
        ]))
        .unwrap();
        let pruned = store::read_info(Path::new(&copy)).unwrap();
        assert_eq!(pruned.pruning, "pruned");
        assert_eq!(pruned.pruned_below, 40 - 22);
        let original = store::read_info(&path).unwrap();
        assert_eq!(original.pruning, "full");
        assert_eq!(original.pruned_below, 0);
        // the pruned copy still loads, with the same state, but cannot be fully replayed
        let loaded = store::load_read_only(Path::new(&copy), VerifyMode::Normal).unwrap();
        assert_eq!(loaded.state_root(), chain.state_root());
        assert!(run(&a(&["verify", "--data", &copy])).is_err());
        // pruning mode cannot be reversed, and bad usage is reported
        assert!(run(&a(&["prune", "--data", &copy, "--mode", "full"])).is_err());
        assert!(
            run(&a(&["prune", "--data", &data, "--mode", "pruned"])).is_err(),
            "needs --keep-blocks"
        );
        assert!(
            run(&a(&[
                "prune",
                "--data",
                &data,
                "--mode",
                "pruned",
                "--keep-blocks",
                "3"
            ]))
            .is_err()
        );
        assert!(run(&a(&["frobnicate"])).is_err());
        assert!(run(&[]).is_err());
    }
}
