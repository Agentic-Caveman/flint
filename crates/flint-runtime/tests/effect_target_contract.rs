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
    FlintRuntime::builder()
        .policy_engine(Arc::new(DenyBasenamePolicy {
            denied: denied.into(),
            requests,
        }))
        .capability_resolver(Arc::new(NoCapabilities))
        .evidence_sink(Arc::new(NoEvidence))
        .event_sink(Arc::new(NoEvents))
        .mutation_sink(Arc::new(NoMutations))
        .build()
        .unwrap()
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
