//! Replays every recording in `crates/dseg-bench/recordings`: each `NAME.dsegrec` with its
//! script and expected results in `NAME.json`, as `dseg-bench --record` writes them. A
//! recording of a real board pins down what the engine must do with that board's
//! traffic, and its expected reads come from the reference debugger.

use dseg_bench::script::{self, Expectations};
use dseg_engine::Recording;

#[tokio::test]
async fn every_recording_replays() {
    let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("recordings");
    let mut failures = Vec::new();
    let mut count = 0;
    let mut paths: Vec<_> = std::fs::read_dir(&dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|e| e == "dsegrec"))
        .collect();
    paths.sort();
    if paths.is_empty() {
        // Passing here proves nothing about real hardware; say so where the test output
        // shows it, rather than look like a check that ran.
        eprintln!(
            "no recordings in {}: nothing was replayed (see its README to add some)",
            dir.display()
        );
        return;
    }
    for path in paths {
        count += 1;
        let expectations: Expectations = match std::fs::read_to_string(path.with_extension("json"))
            .map_err(|e| e.to_string())
            .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
        {
            Ok(e) => e,
            Err(e) => {
                failures.push(format!("{}: expectations: {e}", path.display()));
                continue;
            }
        };
        let recording = match Recording::load(&path) {
            Ok(r) => r,
            Err(e) => {
                failures.push(format!("{}: {e}", path.display()));
                continue;
            }
        };
        if let Err(e) = script::replay(recording, &expectations).await {
            failures.push(format!("{}: {e}", path.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "{count} recordings, failures:\n{}",
        failures.join("\n")
    );
}
