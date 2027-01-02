//! The settings files: how they are read, and which ones are refused.

use std::path::Path;

use coordinator::layer_config::CoordinatorConfig;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const SETTINGS: &str = r#"
# A comment with "quotes" and = signs
[coordinator]
enable_layers = [
    "sui-devnet", # the first
    'private-dev',
]
max_parallel_jobs = 1_000
enable_metrics = false

[sui]
layer_id = "sui-devnet"
rpc_url = "https://example.com:443/#part"
package_id = "0x\u0031"

[[private]]
layer_id = "private-dev"
database_url = """
mysql://\
  example.com"""
jwt_secret = 'made up \n'

[[ethereum]]
layer_id = "anvil"
rpc_url = "http://localhost:8545"
contract_address = "0x1"
private_key_env = "NAME"
gas_price_multiplier = 1.25e0
chain_id = 0x7a69

[[ethereum]]
layer_id = "second"
rpc_url = ""
contract_address = ""
private_key_env = ""
ws_url = "ws://localhost"
"#;

fn read(text: &str) -> anyhow::Result<CoordinatorConfig> {
    let file = tempfile::NamedTempFile::new()?;
    std::fs::write(file.path(), text)?;
    CoordinatorConfig::from_file(file.path().to_str().unwrap_or_default())
}

#[test]
fn all_kinds_of_values_are_read() -> TestResult {
    let settings = read(SETTINGS)?;
    assert_eq!(settings.coordinator.enable_layers, ["sui-devnet", "private-dev"]);
    assert_eq!(settings.coordinator.max_parallel_jobs, 1000);
    assert!(!settings.coordinator.enable_metrics);
    assert_eq!(settings.coordinator.metrics_interval, 60);
    assert_eq!(settings.sui.rpc_url, "https://example.com:443/#part");
    assert_eq!(settings.sui.package_id.as_deref(), Some("0x1"));
    assert_eq!(settings.sui.operation_mode, "multicall");
    let [private] = settings.private.as_slice() else { return Err("not one private layer".into()) };
    assert_eq!((private.database_url.as_str(), private.jwt_secret.as_str()), ("mysql://example.com", r"made up \n"));
    let [first, second] = settings.ethereum.as_slice() else { return Err("not two Ethereum layers".into()) };
    assert_eq!((first.gas_price_multiplier, first.chain_id, first.ws_url.as_deref()), (1.25, Some(31337), None));
    assert_eq!((second.gas_price_multiplier, second.chain_id, second.ws_url.as_deref()), (1.1, None, Some("ws://localhost")));
    Ok(())
}

#[test]
fn wrong_settings_are_refused() -> TestResult {
    for (old, new, expected) in [
        ("max_parallel_jobs = 1_000", "max_parallel_jobs = -1", "max_parallel_jobs"),
        ("max_parallel_jobs = 1_000", "max_parallel_jobs = \"many\"", "max_parallel_jobs"),
        ("enable_metrics = false", "enable_metrics = no", "enable_metrics"),
        ("enable_metrics = false", "enable_metrics = false\nenable_metrics = true", "duplicate key"),
        ("layer_id = \"sui-devnet\"", "", "layer_id"),
        ("[sui]", "[sui]\n[sui]", "duplicate key"),
        ("[[private]]", "[private]", "private"),
        ("'made up \\n'", "'made up", "jwt_secret"),
    ] {
        assert!(SETTINGS.contains(old), "{old}");
        let error = read(&SETTINGS.replacen(old, new, 1)).err().ok_or_else(|| format!("{new:?} was accepted"))?.to_string();
        println!("{new:?}: {error}");
        assert!(error.contains(expected), "{new:?}: {error}");
    }
    Ok(())
}

#[test]
fn the_files_of_this_repository_can_be_read() -> TestResult {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    for name in [
        "coordinator.toml",
        "coordinator.example.toml",
        "docker/coordinator/coordinator.devnet.toml",
        "docker/coordinator/coordinator.testnet.toml",
    ] {
        let path = root.join(name);
        let settings = CoordinatorConfig::from_file(path.to_str().ok_or("the path is no text")?).map_err(|e| format!("{name}: {e}"))?;
        assert!(!settings.sui.layer_id.is_empty(), "{name}");
    }
    Ok(())
}
