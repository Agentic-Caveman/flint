use flint_core::ErrorCode;
use flint_runtime::{ExecutionLimits, ExecutionOutcome, ExecutionRequest, LocalHost, LocalHostOptions};
use async_trait::async_trait;
use flint_runtime::{
    AuthorizationRequest, CapabilityRequest, CapabilityResolution, CapabilityResolver,
    EventSink, EvidenceSink, FlintRuntime, HostError, PolicyDecision,
    PolicyEngine, RuntimeEvent, WorkspaceMutationEvent, WorkspaceMutationSink,
};
use flint_runtime::evidence::EvidenceEvent;
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::{Arc, Mutex};

fn request(script: &str, cwd: &Path, state: &Path) -> ExecutionRequest {
    ExecutionRequest { script: script.into(), cwd: cwd.into(), state_root: state.into(), environment: BTreeMap::new(), limits: ExecutionLimits::default(), correlation: BTreeMap::new() }
}

#[tokio::test]
async fn filesystem_builtins_redirections_globs_and_search_are_governed() {
    let workspace = tempfile::tempdir().unwrap(); let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("a.rs"), "Flint\n").unwrap();
    std::fs::write(workspace.path().join("b.rs"), "Runtime\n").unwrap();
    let host = LocalHost::open(LocalHostOptions { workspace_root: workspace.path().into(), state_root: state.path().into(), noninteractive: true }).await.unwrap();

    let result = host.runtime().execute(request("cat *.rs | sort > combined.txt; cp combined.txt copy.txt; mv copy.txt moved.txt; find . -name '*.txt' -type f", workspace.path(), state.path())).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(std::fs::read(workspace.path().join("combined.txt")).unwrap(), b"Flint\nRuntime\n");
    assert!(workspace.path().join("moved.txt").is_file());
    assert_eq!(String::from_utf8(result.stdout.retained).unwrap(), "./combined.txt\n./moved.txt\n");

    let result = host.runtime().execute(request("rm moved.txt; test -e moved.txt", workspace.path(), state.path())).await.unwrap();
    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    assert_eq!(result.shell_exit_code, Some(1));
    assert!(!workspace.path().join("moved.txt").exists());
}

#[tokio::test]
async fn diff_two_files_preserves_normal_output_and_exit_convention() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("same-a.txt"), "same\n").unwrap();
    std::fs::write(workspace.path().join("same-b.txt"), "same\n").unwrap();
    std::fs::write(workspace.path().join("before.txt"), "before\n").unwrap();
    std::fs::write(workspace.path().join("after.txt"), "after\n").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let same = host
        .runtime()
        .execute(request("diff same-a.txt same-b.txt", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(same.outcome, ExecutionOutcome::Completed, "{same:?}");
    assert_eq!(same.shell_exit_code, Some(0));
    assert!(same.stdout.retained.is_empty());
    assert!(same.stderr.retained.is_empty());

    let different = host
        .runtime()
        .execute(request("diff before.txt after.txt", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(different.outcome, ExecutionOutcome::Completed, "{different:?}");
    assert_eq!(different.shell_exit_code, Some(1));
    assert_eq!(different.stdout.retained, b"1c1\n< before\n---\n> after\n");
    assert!(different.stderr.retained.is_empty());
}

#[tokio::test]
async fn diff_two_files_emits_separate_normal_diff_hunks() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("before.txt"), "a\nb\nc\nd\ne\n").unwrap();
    std::fs::write(workspace.path().join("after.txt"), "a\nB\nc\nD\ne\n").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let result = host
        .runtime()
        .execute(request("diff before.txt after.txt", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(1));
    assert_eq!(
        result.stdout.retained,
        b"2c2\n< b\n---\n> B\n4c4\n< d\n---\n> D\n"
    );
    assert!(result.stderr.retained.is_empty());
}

#[tokio::test]
async fn diff_read_error_returns_shell_error_status_and_deterministic_stderr() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("present.txt"), "present\n").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let result = host
        .runtime()
        .execute(request("diff present.txt missing.txt", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(2));
    assert!(result.stdout.retained.is_empty());
    assert_eq!(result.stderr.retained, b"diff: missing.txt: unable to read\n");
}

#[tokio::test]
async fn du_sh_reports_recursive_workspace_size_in_human_readable_form() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("one.bin"), vec![b'a'; 1024]).unwrap();
    std::fs::create_dir(workspace.path().join("nested")).unwrap();
    std::fs::write(workspace.path().join("nested/two.bin"), vec![b'b'; 512]).unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let result = host
        .runtime()
        .execute(request("du -sh .", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"1.5K\t.\n");
    assert!(result.stderr.retained.is_empty());

    let small = host
        .runtime()
        .execute(request("du -sh nested/two.bin", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(small.outcome, ExecutionOutcome::Completed, "{small:?}");
    assert_eq!(small.shell_exit_code, Some(0));
    assert_eq!(small.stdout.retained, b"512\tnested/two.bin\n");
    assert!(small.stderr.retained.is_empty());
}

#[tokio::test]
async fn workspace_escape_fails_closed_with_a_steer() {
    let parent = tempfile::tempdir().unwrap();
    let workspace = parent.path().join("workspace"); let state = parent.path().join("state");
    std::fs::create_dir_all(&workspace).unwrap(); std::fs::create_dir_all(&state).unwrap();
    std::fs::write(parent.path().join("secret.txt"), "secret").unwrap();
    let host = LocalHost::open(LocalHostOptions { workspace_root: workspace.clone(), state_root: state.clone(), noninteractive: true }).await.unwrap();

    let result = host.runtime().execute(request("cat ../secret.txt", &workspace, &state)).await.unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    let error = result.runtime_error.unwrap();
    assert!(matches!(error.code, ErrorCode::PolicyDenied | ErrorCode::IoDenied));
    assert!(error.steer.is_some());
}

#[test]
fn workspace_policy_compares_canonical_forms() {
    let parent = tempfile::tempdir().unwrap();
    let workspace = parent.path().join("workspace");
    let outside = parent.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let canonical_workspace = workspace.canonicalize().unwrap();

    assert!(flint_runtime::policy::allows_workspace(
        &canonical_workspace,
        &workspace.join("new.txt")
    ));
    assert!(!flint_runtime::policy::allows_workspace(
        &canonical_workspace,
        &outside.join("new.txt")
    ));
}

#[cfg(windows)]
#[tokio::test]
async fn windows_native_mixed_and_reused_search_paths_stay_inside_workspace() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let source = workspace.path().join("src");
    std::fs::create_dir(&source).unwrap();
    let file = source.join("main.rs");
    std::fs::write(&file, "Flint\n").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().canonicalize().unwrap(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();
    let native_file = file.to_string_lossy();
    let slash_file = native_file.replace('\\', "/");
    let native_source = source.to_string_lossy();
    let script = format!(
        "grep -n Flint {native_file}; grep -n Flint {slash_file}; find {native_source} -name '*.rs' | xargs grep -n Flint"
    );

    let result = host
        .runtime()
        .execute(request(&script, workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.stdout.retained, b"1:Flint\n1:Flint\n1:Flint\n");
}

struct Allow;
#[async_trait]
impl PolicyEngine for Allow {
    async fn evaluate(&self, _request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        Ok(PolicyDecision::Allow)
    }
}
struct NoCapabilities;
#[async_trait]
impl CapabilityResolver for NoCapabilities {
    async fn resolve(&self, request: CapabilityRequest) -> Result<CapabilityResolution, HostError> {
        Ok(CapabilityResolution::KnownUnavailable(request))
    }
}
struct NoopEvidence;
#[async_trait]
impl EvidenceSink for NoopEvidence {
    async fn append(&self, _event: EvidenceEvent) -> Result<(), HostError> { Ok(()) }
}
struct NoopEvents;
#[async_trait]
impl EventSink for NoopEvents {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> { Ok(()) }
}
struct MutationRecorder(Arc<Mutex<Vec<WorkspaceMutationEvent>>>);
#[async_trait]
impl WorkspaceMutationSink for MutationRecorder {
    async fn append(&self, event: WorkspaceMutationEvent) -> Result<(), HostError> {
        self.0.lock().unwrap().push(event);
        Ok(())
    }
}

#[tokio::test]
async fn mutations_are_reported_in_complete_monotonic_operations() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let recorded = Arc::new(Mutex::new(Vec::new()));
    let runtime = FlintRuntime::builder()
        .policy_engine(Arc::new(Allow))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(NoopEvidence))
        .event_sink(Arc::new(NoopEvents))
        .mutation_sink(Arc::new(MutationRecorder(recorded.clone())))
        .build()
        .unwrap();

    let result = runtime
        .execute(request("touch one.txt; echo Flint > two.txt", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed);
    let events = recorded.lock().unwrap();
    assert_eq!(events.len(), 2);
    assert_eq!(events[0].epoch, 1);
    assert_eq!(events[1].epoch, 2);
    assert!(events.iter().all(|event| event.complete));
    let canonical_workspace = workspace.path().canonicalize().unwrap();
    assert!(events.iter().all(|event| event.project_root == canonical_workspace));
    assert!(events
        .iter()
        .flat_map(|event| event.paths.iter())
        .all(|path| path.starts_with(&canonical_workspace)));
}

#[cfg(unix)]
#[tokio::test]
async fn recursive_operations_never_follow_directory_symlinks() {
    use std::os::unix::fs::symlink;

    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("real")).unwrap();
    std::fs::write(workspace.path().join("real/secret.txt"), "safe").unwrap();
    symlink("real", workspace.path().join("link")).unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let found = host
        .runtime()
        .execute(request("find . -name secret.txt", workspace.path(), state.path()))
        .await
        .unwrap();
    assert_eq!(found.stdout.retained, b"real/secret.txt\n");
    host.runtime()
        .execute(request("rm -rf link", workspace.path(), state.path()))
        .await
        .unwrap();
    assert!(!workspace.path().join("link").exists());
    assert_eq!(std::fs::read(workspace.path().join("real/secret.txt")).unwrap(), b"safe");
}

#[cfg(windows)]
#[tokio::test]
async fn glob_expansion_renders_windows_paths_with_shell_slashes() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let directory = workspace.path().join("CaseDir");
    std::fs::create_dir(&directory).unwrap();
    std::fs::write(directory.join("Inside.txt"), "inside").unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let result = host
        .runtime()
        .execute(request("echo CaseDir/*.txt", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(result.stdout.retained, b"CaseDir/Inside.txt\n");

    let result = host
        .runtime()
        .execute(request("echo CaseDir/./*.txt", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.stdout.retained, b"CaseDir/./Inside.txt\n");

    let absolute_workspace = workspace.path().to_string_lossy().replace('\\', "/");
    let result = host
        .runtime()
        .execute(
            request(
                &format!("echo \"{absolute_workspace}/CaseDir/\"*.txt"),
                workspace.path(),
                state.path(),
            ),
        )
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.stdout.retained, format!("{absolute_workspace}/CaseDir/Inside.txt\n").as_bytes());
}

#[tokio::test]
async fn glob_with_missing_parent_preserves_pattern_and_continues() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::create_dir(workspace.path().join("CaseDir")).unwrap();
    let host = LocalHost::open(LocalHostOptions {
        workspace_root: workspace.path().into(),
        state_root: state.path().into(),
        noninteractive: true,
    })
    .await
    .unwrap();

    let result = host
        .runtime()
        .execute(request(
            "printf '<%s>\\n' MissingDir/*.RS; printf '<%s>\\n' CaseDir/MissingDir/*.RS; echo survived",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Completed, "{result:?}");
    assert_eq!(result.shell_exit_code, Some(0));
    assert_eq!(
        result.stdout.retained,
        b"<MissingDir/*.RS>\n<CaseDir/MissingDir/*.RS>\nsurvived\n"
    );
    assert!(result.stderr.retained.is_empty());
}

#[cfg(windows)]
#[test]
fn glob_with_missing_tail_through_outside_junction_is_denied() {
    use std::process::Command;

    let parent = tempfile::tempdir().unwrap();
    let workspace = parent.path().join("workspace");
    let outside = parent.path().join("outside");
    std::fs::create_dir_all(&workspace).unwrap();
    std::fs::create_dir_all(&outside).unwrap();
    let junction = workspace.join("Escape");
    let junction_arg = junction.to_string_lossy().into_owned();
    let outside_arg = outside.to_string_lossy().into_owned();
    let output = Command::new("cmd")
        .args(["/c", "mklink", "/J", &junction_arg, &outside_arg])
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "could not create test junction: {}",
        String::from_utf8_lossy(&output.stdout)
    );

    let filesystem = flint_runtime::filesystem::FileSystem::new(&workspace).unwrap();
    let error = filesystem
        .glob(&workspace, "Escape/MissingDir/*.RS")
        .unwrap_err();

    assert_eq!(error.code, ErrorCode::PolicyDenied, "{error:?}");
}
