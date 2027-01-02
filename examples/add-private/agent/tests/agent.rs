//! The command `agent` against a server that plays the coordinator.

#[path = "../../../../testing/agent.rs"]
mod agent;
#[path = "../../../../testing/golden.rs"]
mod golden;

use golden::{Golden, TestResult};
use tokio::process::Command;

#[tokio::test]
async fn calls_to_the_coordinator_are_unchanged() -> TestResult {
    let mut golden = Golden::default();
    let command = || {
        let mut command = Command::new(env!("CARGO_BIN_EXE_add-private-agent"));
        // The folder with `config.toml`.
        command.arg("agent").env_clear().current_dir(env!("CARGO_MANIFEST_DIR"));
        command
    };
    for (name, calls) in agent::scenarios(command).await? {
        golden.text(name, calls)?;
    }
    golden.check("agent.txt")
}
