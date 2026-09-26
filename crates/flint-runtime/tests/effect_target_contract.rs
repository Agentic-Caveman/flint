use async_trait::async_trait;
use flint_core::ErrorCode;
use flint_runtime::evidence::EvidenceEvent;
use flint_runtime::{
    AuthorizationRequest, CapabilityRequest, CapabilityResolution, CapabilityResolver,
    EventSink, EvidenceSink, ExecutionLimits, ExecutionOutcome, ExecutionRequest, FlintRuntime,
    HostError, PolicyDecision, PolicyEngine, RuntimeEvent, WorkspaceMutationEvent,
    WorkspaceMutationSink,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

fn request(script: &str, cwd: &Path, state_root: &Path) -> ExecutionRequest {
    ExecutionRequest {
        script: script.into(),
        cwd: cwd.into(),
        state_root: state_root.into(),
        environment: BTreeMap::new(),
        limits: ExecutionLimits::default(),
        correlation: BTreeMap::new(),
    }
}

struct DenyBasenamePolicy {
    denied: String,
    requests: Arc<Mutex<Vec<AuthorizationRequest>>>,
}

#[async_trait]
impl PolicyEngine for DenyBasenamePolicy {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        let denied = matches!(
            &request,
            AuthorizationRequest::FileRead { path, .. }
                | AuthorizationRequest::FileWrite { path, .. }
                if path.file_name().and_then(|name| name.to_str()) == Some(self.denied.as_str())
        );
        self.requests.lock().unwrap().push(request);
        if denied {
            Ok(PolicyDecision::Deny {
                code: ErrorCode::PolicyDenied,
                reason: format!("read denied for {}", self.denied),
                steer: None,
            })
        } else {
            Ok(PolicyDecision::Allow)
        }
    }
}

struct NoCapabilities;

#[async_trait]
impl CapabilityResolver for NoCapabilities {
    async fn resolve(
        &self,
        request: CapabilityRequest,
    ) -> Result<CapabilityResolution, HostError> {
        Ok(CapabilityResolution::KnownUnavailable(request))
    }
}

struct NoEvidence;

#[async_trait]
impl EvidenceSink for NoEvidence {
    async fn append(&self, _event: EvidenceEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoEvents;

#[async_trait]
impl EventSink for NoEvents {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}

struct NoMutations;

#[async_trait]
impl WorkspaceMutationSink for NoMutations {
    async fn append(&self, _event: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}

fn runtime(
    denied: &str,
    requests: Arc<Mutex<Vec<AuthorizationRequest>>>,
) -> FlintRuntime {
    runtime_with_policy(Arc::new(DenyBasenamePolicy {
        denied: denied.into(),
        requests,
    }))
}

fn runtime_with_policy(policy: Arc<dyn PolicyEngine>) -> FlintRuntime {
    FlintRuntime::builder()
        .policy_engine(policy)
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(NoEvidence))
        .event_sink(Arc::new(NoEvents))
        .mutation_sink(Arc::new(NoMutations))
        .build()
        .unwrap()
}

struct MutateOnReadPolicy {
    trigger: String,
    target: PathBuf,
    replacement: &'static [u8],
    requests: Arc<Mutex<Vec<AuthorizationRequest>>>,
    mutated: AtomicBool,
}

#[async_trait]
impl PolicyEngine for MutateOnReadPolicy {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        let should_mutate = matches!(
            &request,
            AuthorizationRequest::FileRead { path, .. }
                if path.file_name().and_then(|name| name.to_str()) == Some(self.trigger.as_str())
        );
        self.requests.lock().unwrap().push(request);
        if should_mutate && !self.mutated.swap(true, Ordering::Relaxed) {
            std::fs::write(&self.target, self.replacement).map_err(|error| HostError {
                code: "test_mutation_failed".into(),
                message: error.to_string(),
            })?;
        }
        Ok(PolicyDecision::Allow)
    }
}

fn file_read_paths(requests: &[AuthorizationRequest]) -> Vec<PathBuf> {
    requests
        .iter()
        .filter_map(|request| match request {
            AuthorizationRequest::FileRead { path, .. } => Some(path.clone()),
            _ => None,
        })
        .collect()
}

#[tokio::test]
async fn ls_double_dash_target_is_authorized_before_execution() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("-secret"), b"secret").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));

    let result = runtime("-secret", requests.clone())
        .execute(request("ls -- -secret", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&ErrorCode::PolicyDenied)
    );
    assert!(result.stdout.retained.is_empty());
    assert!(
        file_read_paths(&requests.lock().unwrap())
            .iter()
            .any(|path| path.file_name().and_then(|name| name.to_str()) == Some("-secret")),
        "the target after -- must be present in the authorization set"
    );
}

#[tokio::test]
async fn head_authorizes_the_same_operand_that_execution_reads() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    std::fs::write(workspace.path().join("denied.txt"), b"secret\n").unwrap();
    std::fs::write(workspace.path().join("allowed.txt"), b"allowed\n").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));

    let result = runtime("denied.txt", requests.clone())
        .execute(request(
            "head denied.txt allowed.txt",
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&ErrorCode::PolicyDenied)
    );
    assert!(result.stdout.retained.is_empty());
    assert!(
        file_read_paths(&requests.lock().unwrap())
            .iter()
            .any(|path| path.file_name().and_then(|name| name.to_str()) == Some("denied.txt")),
        "the first operand read by head must be authorized"
    );
}

#[tokio::test]
async fn wc_and_sort_authorize_the_same_first_operand_that_execution_reads() {
    for command in ["wc denied.txt allowed.txt", "sort denied.txt allowed.txt"] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        std::fs::write(workspace.path().join("denied.txt"), b"secret\n").unwrap();
        std::fs::write(workspace.path().join("allowed.txt"), b"allowed\n").unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));

        let result = runtime("denied.txt", requests.clone())
            .execute(request(command, workspace.path(), state.path()))
            .await
            .unwrap();

        assert_eq!(result.outcome, ExecutionOutcome::Denied, "command: {command}");
        assert_eq!(
            result.runtime_error.as_ref().map(|error| &error.code),
            Some(&ErrorCode::PolicyDenied),
            "command: {command}"
        );
        assert!(result.stdout.retained.is_empty(), "command: {command}");
        assert!(
            file_read_paths(&requests.lock().unwrap())
                .iter()
                .any(|path| path.file_name().and_then(|name| name.to_str()) == Some("denied.txt")),
            "the first operand must be authorized for {command}"
        );
    }
}

#[tokio::test]
async fn fetch_authorizes_the_output_target_that_execution_writes() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let address = listener.local_addr().unwrap();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let mut request = [0; 512];
        let _ = stream.read(&mut request).await.unwrap();
        stream
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\n\r\nFlint")
            .await
            .unwrap();
    });
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));

    let result = runtime("denied.txt", requests.clone())
        .execute(request(
            &format!(
                "fetch http://{address}/body -o allowed.txt -o denied.txt"
            ),
            workspace.path(),
            state.path(),
        ))
        .await
        .unwrap();
    server.abort();
    let _ = server.await;

    assert_eq!(result.outcome, ExecutionOutcome::Denied);
    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&ErrorCode::PolicyDenied)
    );
    assert!(!workspace.path().join("denied.txt").exists());
    assert!(
        requests.lock().unwrap().iter().any(|request| matches!(
            request,
            AuthorizationRequest::FileWrite { path, .. }
                if path.file_name().and_then(|name| name.to_str()) == Some("denied.txt")
        )),
        "the final fetch output target must be authorized"
    );
}

#[tokio::test]
async fn archive_creation_authorizes_descendants_before_reading_them() {
    for command in ["zip bundle.zip sources", "tar -cf bundle.tar sources"] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let sources = workspace.path().join("sources");
        std::fs::create_dir(&sources).unwrap();
        std::fs::write(sources.join("denied.txt"), b"secret").unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));

        let result = runtime("denied.txt", requests.clone())
            .execute(request(command, workspace.path(), state.path()))
            .await
            .unwrap();

        assert_eq!(result.outcome, ExecutionOutcome::Denied, "command: {command}");
        assert_eq!(
            result.runtime_error.as_ref().map(|error| &error.code),
            Some(&ErrorCode::PolicyDenied),
            "command: {command}"
        );
        assert!(
            !workspace.path().join(if command.starts_with("zip") { "bundle.zip" } else { "bundle.tar" }).exists(),
            "command: {command}"
        );
        assert!(
            requests.lock().unwrap().iter().any(|request| matches!(
                request,
                AuthorizationRequest::FileRead { path, .. }
                    if path.file_name().and_then(|name| name.to_str()) == Some("denied.txt")
            )),
            "the archive descendant must be authorized before it is read: {command}"
        );
    }
}

#[tokio::test]
async fn archive_creation_preserves_nested_members_for_zip_and_tar() {
    let workspace = tempfile::tempdir().unwrap();
    let sources = workspace.path().join("sources/nested/deeper");
    std::fs::create_dir_all(&sources).unwrap();
    std::fs::write(sources.join("allowed.txt"), b"nested payload").unwrap();

    for (create, extract, member) in [
        (
            "zip bundle.zip sources",
            "unzip bundle.zip -d zip-output",
            "zip-output/sources/nested/deeper/allowed.txt",
        ),
        (
            "tar -cf bundle.tar sources",
            "tar -xf bundle.tar -C tar-output",
            "tar-output/sources/nested/deeper/allowed.txt",
        ),
    ] {
        let state = tempfile::tempdir().unwrap();
        let requests = Arc::new(Mutex::new(Vec::new()));
        let result = runtime("never-denied.txt", requests.clone())
            .execute(request(create, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "command: {create}");

        let result = runtime("never-denied.txt", requests)
            .execute(request(extract, workspace.path(), state.path()))
            .await
            .unwrap();
        assert_eq!(result.outcome, ExecutionOutcome::Completed, "command: {extract}");
        assert_eq!(
            std::fs::read(workspace.path().join(member)).unwrap(),
            b"nested payload",
            "archive member: {member}"
        );
    }
}

#[tokio::test]
async fn archive_creation_rejects_entries_inserted_after_authorization() {
    let workspace = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let sources = workspace.path().join("sources");
    std::fs::create_dir(&sources).unwrap();
    let inserted = sources.join("inserted.txt");
    std::fs::write(sources.join("allowed.txt"), b"allowed").unwrap();
    let requests = Arc::new(Mutex::new(Vec::new()));
    let policy = Arc::new(MutateOnReadPolicy {
        trigger: "allowed.txt".into(),
        target: inserted.clone(),
        replacement: b"inserted after authorization",
        requests: requests.clone(),
        mutated: AtomicBool::new(false),
    });

    let result = runtime_with_policy(policy)
        .execute(request("zip bundle.zip sources", workspace.path(), state.path()))
        .await
        .unwrap();

    assert_eq!(result.outcome, ExecutionOutcome::Failed);
    assert_eq!(
        result.runtime_error.as_ref().map(|error| &error.code),
        Some(&ErrorCode::IoDenied)
    );
    assert!(!workspace.path().join("bundle.zip").exists());
    assert!(inserted.exists());
    assert!(!file_read_paths(&requests.lock().unwrap()).contains(&inserted));
}

/// Windows junctions are reparse points that must be detected by attribute,
/// not by `file_type().is_symlink()` alone: whether a junction reports as an
/// ordinary symlink is toolchain-dependent, and non-symlink reparse types
/// never report as one. The shared reparse check is the same detection the
/// `du` traversal was converged onto. A collector relying on `is_symlink()`
/// alone would follow an unapproved junction wherever it reports as a plain
/// directory: the archive would gain aliased members read through a path no
/// authorization step had examined.
#[cfg(windows)]
#[tokio::test]
async fn archive_creation_refuses_windows_junction_descendants() {
    for command in ["zip bundle.zip sources", "tar -cf bundle.tar sources"] {
        let workspace = tempfile::tempdir().unwrap();
        let state = tempfile::tempdir().unwrap();
        let sources = workspace.path().join("sources");
        let real = sources.join("real");
        std::fs::create_dir_all(&real).unwrap();
        std::fs::write(real.join("data.bin"), vec![b'x'; 1024]).unwrap();
        let junction = sources.join("junction");
        let junction_arg = junction.to_string_lossy().into_owned();
        let target_arg = real.to_string_lossy().into_owned();
        let output = std::process::Command::new("cmd")
            .args(["/c", "mklink", "/J", &junction_arg, &target_arg])
            .output()
            .unwrap();
        assert!(
            output.status.success(),
            "could not create test junction: {}",
            String::from_utf8_lossy(&output.stdout)
        );
        let requests = Arc::new(Mutex::new(Vec::new()));

        let result = runtime("never-denied.bin", requests)
            .execute(request(command, workspace.path(), state.path()))
            .await
            .unwrap();

        assert_eq!(result.outcome, ExecutionOutcome::Failed, "command: {command}");
        let error = result.runtime_error.expect("a failed archive must carry its error");
        assert_eq!(error.code, ErrorCode::IoDenied, "command: {command}");
        assert!(
            error.message.contains("junction"),
            "the refusal must name the junction, got: {} ({command})",
            error.message
        );
        assert!(
            !workspace.path().join(if command.starts_with("zip") { "bundle.zip" } else { "bundle.tar" }).exists(),
            "no archive may be written from a tree containing an unapproved junction: {command}"
        );
    }
}
