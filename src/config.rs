//! Node configuration: networks, data layout and the sources that can set them.
//!
//! Precedence, highest first: command-line flag, environment variable, configuration file
//! (JSON), the network preset. Existing environment variable names keep working.
//!
//! Networks (`devnet`, `testnet`, `mainnet`) have their own genesis and chain ID. Testnet and
//! mainnet genesis files are embedded in the binary and pinned by hash: a custom genesis is
//! refused there, so two operators on "testnet" can never end up on different chains by accident.

use crate::store::{Pruning, VerifyMode};
use serde::Deserialize;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use weyachain::chain::GenesisConfig;

pub type R<T> = Result<T, Box<dyn std::error::Error>>;

pub const TESTNET_GENESIS_JSON: &str = include_str!("../networks/testnet.json");
pub const MAINNET_GENESIS_JSON: &str = include_str!("../networks/mainnet.json");
/// Pinned genesis block hashes of the embedded networks. A change to a genesis file (or to the
/// consensus encoding it is built with) is a new chain and must be a conscious edit here.
pub const TESTNET_GENESIS_HASH: &str =
    "0000b848b5417f4c19cfe954b491522ea1f8113bc2de8fb8899dc8f350da1f57";
pub const MAINNET_GENESIS_HASH: &str =
    "00000483cf25a1d016885df5199123ab47d261bcfd4da12f2b4c31c25b101a1c";

pub const DEFAULT_KEEP_BLOCKS: u64 = 2880;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Network {
    Devnet,
    Testnet,
    Mainnet,
}

impl Network {
    pub fn parse(name: &str) -> R<Network> {
        match name {
            "devnet" => Ok(Network::Devnet),
            "testnet" => Ok(Network::Testnet),
            "mainnet" => Ok(Network::Mainnet),
            other => Err(format!("unknown network '{other}' (devnet, testnet or mainnet)").into()),
        }
    }

    pub fn name(&self) -> &'static str {
        match self {
            Network::Devnet => "devnet",
            Network::Testnet => "testnet",
            Network::Mainnet => "mainnet",
        }
    }

    /// Placeholder ports until the project name (and with it the port plan) is decided.
    fn default_ports(&self) -> (u16, u16) {
        match self {
            Network::Devnet => (9090, 8081),
            Network::Testnet => (19090, 18081),
            Network::Mainnet => (29090, 28081),
        }
    }

    /// Embedded genesis JSON and its pinned block hash; `None` for devnet (any genesis file).
    pub fn embedded_genesis(&self) -> Option<(&'static str, &'static str)> {
        match self {
            Network::Devnet => None,
            Network::Testnet => Some((TESTNET_GENESIS_JSON, TESTNET_GENESIS_HASH)),
            Network::Mainnet => Some((MAINNET_GENESIS_JSON, MAINNET_GENESIS_HASH)),
        }
    }

    /// Names that lead to nodes of the network, as `host:port`. The public networks get theirs
    /// with their domain; until then `DNS_SEEDS` or `PEER_SEEDS` is needed.
    fn dns_seeds(&self) -> &'static [&'static str] {
        match self {
            Network::Devnet | Network::Testnet | Network::Mainnet => &[],
        }
    }

    fn mine_endpoint_default(&self) -> bool {
        matches!(self, Network::Devnet)
    }
}

/// `<prefix>-<network>-<generation>` for testnet and mainnet, e.g. `weya-testnet-1`. The
/// generation goes up when a network is reset, which invalidates every old signed transaction.
pub fn valid_chain_id(network: Network, chain_id: &str) -> bool {
    if network == Network::Devnet {
        return !chain_id.trim().is_empty();
    }
    let parts: Vec<&str> = chain_id.split('-').collect();
    parts.len() >= 3
        && parts[parts.len() - 2] == network.name()
        && !parts[parts.len() - 1].is_empty()
        && parts[parts.len() - 1].chars().all(|c| c.is_ascii_digit())
        && parts[..parts.len() - 2].iter().all(|p| {
            !p.is_empty()
                && p.chars()
                    .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        })
}

// ---- file format -------------------------------------------------------------------------------

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FileConfig {
    pub network: Option<String>,
    pub data_dir: Option<String>,
    /// Explicit chain data path; overrides the `<data_dir>/<network>/` layout.
    pub chain_data: Option<String>,
    pub genesis_config: Option<String>,
    pub checkpoints_file: Option<String>,
    pub p2p: FileP2p,
    pub rpc: FileRpc,
    pub storage: FileStorage,
    pub mining: FileMining,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FileP2p {
    pub bind: Option<String>,
    pub advertise: Option<String>,
    pub seeds: Option<Vec<String>>,
    /// Replaces the built-in names; an empty list turns them off.
    pub dns_seeds: Option<Vec<String>>,
    pub max_inbound: Option<usize>,
    pub max_outbound: Option<usize>,
    pub max_per_subnet: Option<usize>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FileRpc {
    pub bind: Option<String>,
    pub allow_remote: Option<bool>,
    pub enable_mine_endpoint: Option<bool>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FileStorage {
    pub pruning: Option<String>,
    pub keep_blocks: Option<u64>,
    pub startup_verify: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields, default)]
pub struct FileMining {
    pub address: Option<String>,
}

// ---- resolved configuration ----------------------------------------------------------------------

#[derive(Clone, Debug)]
pub struct NodeConfig {
    pub network: Network,
    pub chain_data: PathBuf,
    pub genesis_config: Option<PathBuf>,
    pub checkpoints_file: Option<PathBuf>,
    pub p2p_bind: SocketAddr,
    pub p2p_advertise: Option<String>,
    pub seeds: Vec<String>,
    pub dns_seeds: Vec<String>,
    pub max_inbound: Option<usize>,
    pub max_outbound: Option<usize>,
    pub max_per_subnet: Option<usize>,
    pub rpc_bind: SocketAddr,
    pub allow_remote_api: bool,
    pub enable_mine_endpoint: bool,
    pub pruning: Pruning,
    pub startup_verify: VerifyMode,
    pub miner_address: Option<String>,
    /// Bearer token for the operator routes, from the environment only.
    pub operator_token: Option<String>,
    /// MMDB file with the places of IP addresses, for the public list of nodes.
    pub places_db: Option<PathBuf>,
}

pub fn read_file_config(path: &Path) -> R<FileConfig> {
    let text = std::fs::read_to_string(path)
        .map_err(|e| format!("cannot read config file {}: {e}", path.display()))?;
    serde_json::from_str(&text)
        .map_err(|e| format!("invalid config file {}: {e}", path.display()).into())
}

fn cli_value<'a>(args: &'a [String], name: &str) -> Option<&'a str> {
    args.windows(2)
        .find(|pair| pair[0] == format!("--{name}"))
        .map(|pair| pair[1].as_str())
}

fn flag(value: &str) -> bool {
    matches!(value.trim(), "1" | "true" | "yes" | "on")
}

fn list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Builds the configuration. `env` is injected so tests do not touch the process environment.
pub fn resolve(
    file: Option<FileConfig>,
    env: &dyn Fn(&str) -> Option<String>,
    args: &[String],
) -> R<NodeConfig> {
    let file = file.unwrap_or_default();
    // For each setting: CLI flag, then environment, then file.
    let pick = |flag_name: Option<&str>, env_names: &[&str], from_file: Option<String>| {
        flag_name
            .and_then(|n| cli_value(args, n).map(str::to_owned))
            .or_else(|| {
                env_names
                    .iter()
                    .find_map(|n| env(n).filter(|v| !v.is_empty()))
            })
            .or(from_file)
    };
    let network = Network::parse(
        &pick(Some("network"), &["NETWORK"], file.network.clone())
            .unwrap_or_else(|| "devnet".to_owned()),
    )?;
    let (p2p_port, rpc_port) = network.default_ports();
    let loopback = |port: u16| SocketAddr::from(([127, 0, 0, 1], port));

    let chain_data = match pick(Some("data"), &["CHAIN_DATA"], file.chain_data.clone()) {
        Some(path) => PathBuf::from(path),
        None => match pick(None, &["DATA_DIR"], file.data_dir.clone()) {
            Some(dir) => Path::new(&dir).join(network.name()).join("chain.json"),
            None if network == Network::Devnet => PathBuf::from("/data/chain.json"),
            None => Path::new("/data").join(network.name()).join("chain.json"),
        },
    };
    let genesis_config =
        pick(None, &["GENESIS_CONFIG"], file.genesis_config.clone()).map(PathBuf::from);
    if network != Network::Devnet && genesis_config.is_some() {
        return Err(format!(
            "a custom genesis is not allowed on {}: its genesis is built into the binary",
            network.name()
        )
        .into());
    }
    let p2p_bind = match pick(Some("p2p-bind"), &["PEER_BIND"], file.p2p.bind.clone()) {
        Some(addr) => addr
            .parse()
            .map_err(|e| format!("invalid P2P bind address: {e}"))?,
        None => loopback(p2p_port),
    };
    let rpc_bind = match pick(Some("bind"), &["RPC_BIND"], file.rpc.bind.clone()) {
        Some(addr) => addr
            .parse()
            .map_err(|e| format!("invalid RPC bind address: {e}"))?,
        None => loopback(rpc_port),
    };
    let mut seeds: Vec<String> = Vec::new();
    // PEER_SEEDS is the name; PEER_ADDRESS is the single-seed alias from the prototype.
    let env_seeds: Vec<String> = ["PEER_SEEDS", "PEER_ADDRESS"]
        .iter()
        .filter_map(|n| env(n))
        .flat_map(|v| list(&v))
        .collect();
    seeds.extend(if env_seeds.is_empty() {
        file.p2p.seeds.clone().unwrap_or_default()
    } else {
        env_seeds
    });
    // Unlike elsewhere, an empty value counts: it turns the built-in names off.
    let dns_seeds = match env("DNS_SEEDS") {
        Some(names) => list(&names),
        None => file.p2p.dns_seeds.clone().unwrap_or_else(|| {
            let built_in = network.dns_seeds().iter();
            built_in.map(|name| name.to_string()).collect()
        }),
    };
    let number = |name: &str, from_file: Option<usize>| -> R<Option<usize>> {
        match env(name).filter(|v| !v.is_empty()) {
            Some(v) => Ok(Some(
                v.parse().map_err(|_| format!("{name} must be a number"))?,
            )),
            None => Ok(from_file),
        }
    };
    let allow_remote_api = match env("ALLOW_REMOTE_API").filter(|v| !v.is_empty()) {
        Some(v) => flag(&v),
        None => file.rpc.allow_remote.unwrap_or(false),
    };
    let enable_mine_endpoint = match env("ENABLE_MINE_ENDPOINT").filter(|v| !v.is_empty()) {
        Some(v) => flag(&v),
        None => file
            .rpc
            .enable_mine_endpoint
            .unwrap_or_else(|| network.mine_endpoint_default()),
    };
    if enable_mine_endpoint && network != Network::Devnet {
        return Err(format!(
            "the /mine endpoint is a devnet tool and cannot be enabled on {}",
            network.name()
        )
        .into());
    }
    let keep_blocks = match pick(
        Some("keep-blocks"),
        &["KEEP_BLOCKS"],
        file.storage.keep_blocks.map(|k| k.to_string()),
    ) {
        Some(v) => Some(
            v.parse::<u64>()
                .map_err(|_| "keep_blocks must be a number")?,
        ),
        None => None,
    };
    let pruning = Pruning::parse(
        &pick(Some("pruning"), &["PRUNING"], file.storage.pruning.clone())
            .unwrap_or_else(|| "full".to_owned()),
        Some(keep_blocks.unwrap_or(DEFAULT_KEEP_BLOCKS)),
    )?;
    let startup_verify = VerifyMode::from_env_value(
        pick(
            Some("verify"),
            &["STARTUP_VERIFY"],
            file.storage.startup_verify.clone(),
        )
        .as_deref(),
    )?;
    let operator_token = env("OPERATOR_TOKEN").filter(|v| !v.is_empty());
    if operator_token
        .as_ref()
        .is_some_and(|token| token.len() < 32)
    {
        return Err("OPERATOR_TOKEN must have at least 32 characters".into());
    }
    Ok(NodeConfig {
        network,
        chain_data,
        genesis_config,
        checkpoints_file: pick(None, &["CHECKPOINTS"], file.checkpoints_file.clone())
            .map(PathBuf::from),
        p2p_bind,
        p2p_advertise: pick(None, &["PEER_ADVERTISE"], file.p2p.advertise.clone()),
        seeds,
        dns_seeds,
        max_inbound: number("PEER_MAX_INBOUND", file.p2p.max_inbound)?,
        max_outbound: number("PEER_MAX_OUTBOUND", file.p2p.max_outbound)?,
        max_per_subnet: number("PEER_MAX_PER_SUBNET", file.p2p.max_per_subnet)?,
        rpc_bind,
        allow_remote_api,
        enable_mine_endpoint,
        pruning,
        startup_verify,
        miner_address: pick(
            Some("miner-address"),
            &["MINER_ADDRESS"],
            file.mining.address.clone(),
        ),
        operator_token,
        places_db: pick(None, &["PLACES_DB"], None).map(PathBuf::from),
    })
}

/// Loads the config file named by `--config` / `CONFIG_FILE` (if any) and resolves.
pub fn load(args: &[String]) -> R<NodeConfig> {
    let env = |name: &str| std::env::var(name).ok();
    let file = cli_value(args, "config")
        .map(str::to_owned)
        .or_else(|| env("CONFIG_FILE").filter(|v| !v.is_empty()))
        .map(|path| read_file_config(Path::new(&path)))
        .transpose()?;
    resolve(file, &env, args)
}

/// The genesis of a network: embedded and hash-pinned for testnet/mainnet, a file for devnet.
pub fn genesis_for(config: &NodeConfig) -> R<GenesisConfig> {
    match config.network.embedded_genesis() {
        Some((json, _)) => Ok(serde_json::from_str(json)?),
        None => {
            let path = config.genesis_config.clone().unwrap_or_else(|| {
                // the container ships it at /app, a checkout has it in the working directory
                let shipped = PathBuf::from("/app/genesis.json");
                if shipped.is_file() {
                    shipped
                } else {
                    PathBuf::from("genesis.json")
                }
            });
            Ok(GenesisConfig::from_json_file(path)?)
        }
    }
}

/// Builds the network's genesis chain and checks the network rules (chain ID format, pinned hash).
pub fn build_genesis_chain(config: &NodeConfig) -> R<weyachain::Chain> {
    let genesis = genesis_for(config)?;
    if !valid_chain_id(config.network, &genesis.chain_id) {
        return Err(format!(
            "chain id '{}' is not valid for {} (expected <prefix>-{}-<generation>)",
            genesis.chain_id,
            config.network.name(),
            config.network.name()
        )
        .into());
    }
    let chain = genesis.build_chain()?;
    check_pinned_genesis(config.network, &chain)?;
    Ok(chain)
}

/// For testnet/mainnet the genesis block hash must equal the one pinned in this binary.
pub fn check_pinned_genesis(network: Network, chain: &weyachain::Chain) -> R<()> {
    if let Some((_, pinned)) = network.embedded_genesis() {
        let actual = hex::encode(chain.genesis_hash());
        if actual != pinned {
            return Err(format!(
                "genesis hash {actual} does not match the one pinned for {} ({pinned}); wrong data directory or a different network",
                network.name()
            )
            .into());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;

    fn env_of(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        let map: HashMap<String, String> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name: &str| map.get(name).cloned()
    }

    fn args(list: &[&str]) -> Vec<String> {
        list.iter().map(|s| s.to_string()).collect()
    }

    fn file(json: &str) -> FileConfig {
        serde_json::from_str(json).unwrap()
    }

    #[test]
    fn defaults_keep_the_prototype_behaviour_for_devnet() {
        let c = resolve(None, &env_of(&[]), &[]).unwrap();
        assert_eq!(c.network, Network::Devnet);
        assert_eq!(c.chain_data, PathBuf::from("/data/chain.json"));
        assert_eq!(c.p2p_bind, "127.0.0.1:9090".parse().unwrap());
        assert_eq!(c.rpc_bind, "127.0.0.1:8081".parse().unwrap());
        assert!(c.enable_mine_endpoint);
        assert_eq!(c.pruning, Pruning::Full);
        assert_eq!(c.startup_verify, VerifyMode::Normal);
    }

    #[test]
    fn precedence_is_flag_then_env_then_file_then_preset() {
        let f = file(
            r#"{"p2p":{"bind":"127.0.0.1:1111","max_inbound":5},
                "rpc":{"bind":"127.0.0.1:2222"},
                "storage":{"pruning":"archive"}}"#,
        );
        let c = resolve(Some(f), &env_of(&[]), &[]).unwrap();
        assert_eq!(c.p2p_bind.port(), 1111);
        assert_eq!(c.rpc_bind.port(), 2222);
        assert_eq!(c.max_inbound, Some(5));
        assert_eq!(c.pruning, Pruning::Archive);
        // env beats file
        let f = file(
            r#"{"p2p":{"bind":"127.0.0.1:1111","max_inbound":5},"storage":{"pruning":"archive"}}"#,
        );
        let c = resolve(
            Some(f),
            &env_of(&[
                ("PEER_BIND", "127.0.0.1:3333"),
                ("PEER_MAX_INBOUND", "9"),
                ("PRUNING", "full"),
            ]),
            &[],
        )
        .unwrap();
        assert_eq!(
            (c.p2p_bind.port(), c.max_inbound, c.pruning),
            (3333, Some(9), Pruning::Full)
        );
        // flag beats env
        let c = resolve(
            None,
            &env_of(&[
                ("PEER_BIND", "127.0.0.1:3333"),
                ("RPC_BIND", "127.0.0.1:4444"),
            ]),
            &args(&["--p2p-bind", "127.0.0.1:5555", "--bind", "127.0.0.1:6666"]),
        )
        .unwrap();
        assert_eq!((c.p2p_bind.port(), c.rpc_bind.port()), (5555, 6666));
    }

    #[test]
    fn network_presets_and_data_layout_keep_networks_apart() {
        let t = resolve(
            None,
            &env_of(&[("NETWORK", "testnet"), ("DATA_DIR", "/var/lib/node")]),
            &[],
        )
        .unwrap();
        assert_eq!(
            t.chain_data,
            Path::new("/var/lib/node")
                .join("testnet")
                .join("chain.json")
        );
        assert_eq!((t.p2p_bind.port(), t.rpc_bind.port()), (19090, 18081));
        assert!(!t.enable_mine_endpoint);
        let m = resolve(None, &env_of(&[]), &args(&["--network", "mainnet"])).unwrap();
        assert_eq!(
            m.chain_data,
            Path::new("/data").join("mainnet").join("chain.json")
        );
        assert_eq!((m.p2p_bind.port(), m.rpc_bind.port()), (29090, 28081));
        // an explicit data path wins over the layout (and keeps the old CHAIN_DATA working)
        let c = resolve(
            None,
            &env_of(&[("CHAIN_DATA", "/somewhere/chain.json"), ("DATA_DIR", "/x")]),
            &[],
        )
        .unwrap();
        assert_eq!(c.chain_data, PathBuf::from("/somewhere/chain.json"));
        assert!(Network::parse("stagenet").is_err());
    }

    #[test]
    fn forbidden_combinations_are_refused() {
        // custom genesis on a public network
        for network in ["testnet", "mainnet"] {
            let error = resolve(
                None,
                &env_of(&[("NETWORK", network), ("GENESIS_CONFIG", "/tmp/g.json")]),
                &[],
            )
            .unwrap_err()
            .to_string();
            assert!(error.contains("custom genesis"), "{error}");
        }
        // the devnet-only mining endpoint
        let error = resolve(
            None,
            &env_of(&[("NETWORK", "testnet"), ("ENABLE_MINE_ENDPOINT", "1")]),
            &[],
        )
        .unwrap_err()
        .to_string();
        assert!(error.contains("/mine"), "{error}");
        // pruned needs keep_blocks; unknown values fail loudly
        assert!(resolve(None, &env_of(&[("PRUNING", "everything")]), &[]).is_err());
        assert!(resolve(None, &env_of(&[("PEER_MAX_INBOUND", "many")]), &[]).is_err());
        assert!(resolve(None, &env_of(&[("PEER_BIND", "not-an-address")]), &[]).is_err());
    }

    #[test]
    fn config_files_reject_unknown_keys_and_old_env_aliases_work() {
        assert!(serde_json::from_str::<FileConfig>(r#"{"netwrok":"devnet"}"#).is_err());
        assert!(serde_json::from_str::<FileConfig>(r#"{"p2p":{"bnd":"x"}}"#).is_err());
        let c = resolve(
            None,
            &env_of(&[
                ("PEER_ADDRESS", "a:1"),
                ("PEER_SEEDS", "b:2, c:3"),
                ("MINER_ADDRESS", "ab"),
            ]),
            &[],
        )
        .unwrap();
        assert_eq!(c.seeds, vec!["b:2", "c:3", "a:1"]);
        assert_eq!(c.miner_address.as_deref(), Some("ab"));
        let c = resolve(
            Some(file(r#"{"p2p":{"seeds":["s:1"]}}"#)),
            &env_of(&[]),
            &[],
        )
        .unwrap();
        assert_eq!(c.seeds, vec!["s:1"]);
        let named = || Some(file(r#"{"p2p":{"dns_seeds":["f:1"]}}"#));
        let names = |env| resolve(named(), &env_of(env), &[]).unwrap().dns_seeds;
        assert_eq!(names(&[]), ["f:1"]);
        assert_eq!(names(&[("DNS_SEEDS", "a:1, b:2")]), ["a:1", "b:2"]);
        assert!(names(&[("DNS_SEEDS", "")]).is_empty());
        let c = resolve(
            None,
            &env_of(&[("PRUNING", "pruned"), ("KEEP_BLOCKS", "5000")]),
            &[],
        )
        .unwrap();
        assert_eq!(c.pruning, Pruning::Pruned { keep_blocks: 5000 });
    }

    #[test]
    fn config_files_load_from_disk() {
        let dir = std::env::temp_dir().join(format!("bc-config-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("node.json");
        std::fs::write(&path, r#"{"network":"testnet","data_dir":"/srv/chain","storage":{"pruning":"pruned","keep_blocks":4000}}"#).unwrap();
        let c = resolve(Some(read_file_config(&path).unwrap()), &env_of(&[]), &[]).unwrap();
        assert_eq!(c.network, Network::Testnet);
        assert_eq!(
            c.chain_data,
            Path::new("/srv/chain").join("testnet").join("chain.json")
        );
        assert_eq!(c.pruning, Pruning::Pruned { keep_blocks: 4000 });
        std::fs::write(&path, "{not json").unwrap();
        assert!(read_file_config(&path).is_err());
        assert!(read_file_config(&dir.join("missing.json")).is_err());
    }

    #[test]
    fn chain_id_format_distinguishes_networks_and_generations() {
        assert!(valid_chain_id(Network::Testnet, "weya-testnet-1"));
        assert!(valid_chain_id(Network::Testnet, "my-proj-testnet-12"));
        assert!(valid_chain_id(Network::Mainnet, "weya-mainnet-1"));
        assert!(!valid_chain_id(Network::Mainnet, "weya-testnet-1"));
        assert!(!valid_chain_id(Network::Testnet, "weya-testnet"));
        assert!(!valid_chain_id(Network::Testnet, "weya-testnet-x"));
        assert!(!valid_chain_id(Network::Testnet, "WEYA-testnet-1"));
        assert!(valid_chain_id(Network::Devnet, "weya-devnet-1"));
        assert!(!valid_chain_id(Network::Devnet, " "));
    }

    #[test]
    fn embedded_genesis_files_are_distinct_valid_and_pinned() {
        let testnet = resolve(None, &env_of(&[("NETWORK", "testnet")]), &[]).unwrap();
        let mainnet = resolve(None, &env_of(&[("NETWORK", "mainnet")]), &[]).unwrap();
        let t = build_genesis_chain(&testnet).unwrap();
        let m = build_genesis_chain(&mainnet).unwrap();
        assert_eq!(t.chain_id, "weya-testnet-1");
        assert_eq!(m.chain_id, "weya-mainnet-1");
        assert_ne!(t.header(0).unwrap().hash(), m.header(0).unwrap().hash());
        assert_eq!(
            hex::encode(t.header(0).unwrap().hash()),
            TESTNET_GENESIS_HASH
        );
        assert_eq!(
            hex::encode(m.header(0).unwrap().hash()),
            MAINNET_GENESIS_HASH
        );
        for chain in [&t, &m] {
            assert_eq!(chain.coin.name, "Weya");
            assert_eq!(chain.coin.symbol, "WEYA");
            assert_eq!(chain.coin.decimals, 6);
            assert!(
                chain.block(0).unwrap().transactions.is_empty(),
                "public networks start without allocations"
            );
        }
        // a chain from the other network is refused by the pin
        assert!(check_pinned_genesis(Network::Testnet, &m).is_err());
        assert!(check_pinned_genesis(Network::Mainnet, &t).is_err());
        // devnet accepts any genesis
        assert!(check_pinned_genesis(Network::Devnet, &t).is_ok());
        // the repo's devnet genesis still builds under the devnet rules
        let devnet = NodeConfig {
            genesis_config: Some(PathBuf::from(concat!(
                env!("CARGO_MANIFEST_DIR"),
                "/genesis.json"
            ))),
            ..resolve(None, &env_of(&[]), &[]).unwrap()
        };
        assert_eq!(
            build_genesis_chain(&devnet).unwrap().chain_id,
            "weya-devnet-1"
        );
    }

    #[test]
    fn short_operator_token_is_a_config_error() {
        let with = |token: &str| resolve(None, &env_of(&[("OPERATOR_TOKEN", token)]), &[]);
        assert!(with("too-short").is_err());
        assert_eq!(with("").unwrap().operator_token, None);
        let token = "t".repeat(32);
        assert_eq!(with(&token).unwrap().operator_token, Some(token));
    }
}
