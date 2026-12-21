use flint_core::ErrorCode;
use flint_runtime::{
    ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions,
};
use std::collections::BTreeMap;

fn unhex(hex: &str) -> Vec<u8> {
    hex.as_bytes()
        .chunks_exact(2)
        .map(|pair| u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap())
        .collect()
}

#[tokio::test]
async fn p207_standalone_native_sort_matches_pinned_gnu() {
    let cwd = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: cwd.path().to_owned(),
        state_root: state.path().to_owned(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let data: serde_json::Value = serde_json::from_str(include_str!("p207_sort_gnu.json")).unwrap();
    for row in data["cases"].as_array().unwrap() {
        let argv = row["argv"].as_str().unwrap();
        let id = row["id"].as_str().unwrap();
        std::fs::write(
            cwd.path().join("feed"),
            unhex(row["input"].as_str().unwrap()),
        )
        .unwrap();
        for script in [
            format!("sort {argv} < feed"),
            format!("cat feed | sort {argv}"),
        ] {
            let r = host
                .runtime()
                .execute(ExecutionRequest {
                    script,
                    cwd: cwd.path().to_owned(),
                    state_root: state.path().to_owned(),
                    environment: BTreeMap::new(),
                    limits: ExecutionLimits::default(),
                    correlation: BTreeMap::new(),
                })
                .await
                .unwrap();
            assert_eq!(
                r.stdout.retained,
                unhex(row["stdout_gnu"].as_str().unwrap()),
                "{id}"
            );
            if row["group"] == "invalid" {
                assert_ne!(r.outcome, ExecutionOutcome::Completed, "{id}");
                assert_eq!(
                    r.runtime_error.as_ref().map(|error| error.code.clone()),
                    Some(ErrorCode::UnsupportedConstruct),
                    "{id}"
                );
            } else {
                assert_eq!(r.outcome, ExecutionOutcome::Completed, "{id}");
                assert_eq!(
                    r.shell_exit_code.map(i64::from),
                    row["gnu_code"].as_i64(),
                    "{id}"
                );
                assert_eq!(
                    !r.stderr.retained.is_empty(),
                    row["group"] == "io-error",
                    "{id}"
                );
            }
        }
    }
}
