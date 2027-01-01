//! The job id must stay the same for the same job.

#[path = "../../../testing/golden.rs"]
mod golden;

use coordinator::{job_id::generate_job_id, state::SharedState};
use golden::{Golden, TestResult};

#[test]
fn job_ids_are_unchanged() -> TestResult {
    // SAFETY: this is the only test of the program and no other thread runs yet.
    unsafe {
        std::env::set_var("SUI_ADDRESS", format!("0x{}", "a1".repeat(32)));
        std::env::set_var("SUI_CHAIN", "devnet");
        std::env::set_var("SILVANA_RPC_SERVER", "http://127.0.0.1:1");
    }
    let mut golden = Golden::default();
    tokio::runtime::Runtime::new()?.block_on(async {
        sui::SharedSuiState::initialize_read_only("http://127.0.0.1:1").await?;
        let state = SharedState::new();
        for (name, instance, sequence, time) in [
            ("first", "0xb2", 1, 1_700_000_000_000),
            ("next_sequence", "0xb2", 2, 1_700_000_000_000),
            ("other_instance", "0xb3", 1, 1_700_000_000_000),
            ("largest", "", u64::MAX, u64::MAX),
        ] {
            let id = generate_job_id(
                &state,
                "dev",
                "agent \"ü\"",
                "prove",
                instance,
                sequence,
                time,
            );
            golden.text(name, id.ok_or("no job id")?)?;
        }
        TestResult::Ok(())
    })?;
    golden.check("job_ids.txt")
}
