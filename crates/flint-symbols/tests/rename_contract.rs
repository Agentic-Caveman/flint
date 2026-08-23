use async_trait::async_trait;
use flint_core::CanonicalProjectIdentity;
use flint_symbols::{
    CommittedFileIdentity, LanguageKey, PositionEncoding, SemanticContext,
    SemanticDocumentResponse, ServerIdentity, SymbolApprovalRequest, SymbolApprovalRequester,
    SymbolCancellation, SymbolError, SymbolErrorCode, SymbolMutationCommit,
    SymbolMutationTransaction, SymbolSemanticBackend, SymbolTarget, SymbolToolEngine,
    SymbolWorkspaceMutator, VersionedFile,
};
use lsp_types::Position;
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

struct RenameBackend {
    context: SemanticContext,
    files: Arc<Mutex<BTreeMap<PathBuf, VersionedFile>>>,
    prepare: Value,
    rename: Value,
}

#[async_trait]
impl SymbolSemanticBackend for RenameBackend {
    fn context(&self) -> SemanticContext {
        self.context.clone()
    }

    async fn document_symbols(
        &mut self,
        _path: &Path,
        _cancellation: &SymbolCancellation,
    ) -> Result<SemanticDocumentResponse, SymbolError> {
        Err(SymbolError::new(SymbolErrorCode::OperationUnsupported, "not used"))
    }

    async fn workspace_symbols(
        &mut self,
        _query: &str,
        _cancellation: &SymbolCancellation,
    ) -> Result<Value, SymbolError> {
        Ok(json!([]))
    }

    async fn references(
        &mut self,
        _path: &Path,
        _position: Position,
        _include_declaration: bool,
        _cancellation: &SymbolCancellation,
    ) -> Result<Value, SymbolError> {
        Ok(json!([]))
    }

    async fn read_versioned(
        &mut self,
        path: &Path,
        _cancellation: &SymbolCancellation,
    ) -> Result<VersionedFile, SymbolError> {
        self.files
            .lock()
            .unwrap()
            .get(path)
            .cloned()
            .ok_or_else(|| SymbolError::new(SymbolErrorCode::SourceUnreadable, "missing rename file"))
    }

    async fn prepare_rename(
        &mut self,
        _path: &Path,
        _position: Position,
        _cancellation: &SymbolCancellation,
    ) -> Result<Value, SymbolError> {
        Ok(self.prepare.clone())
    }

    async fn rename(
        &mut self,
        _path: &Path,
        _position: Position,
        _new_name: &str,
        _cancellation: &SymbolCancellation,
    ) -> Result<Value, SymbolError> {
        Ok(self.rename.clone())
    }
}

struct Approval {
    approved: bool,
    requests: Mutex<Vec<SymbolApprovalRequest>>,
}

#[async_trait]
impl SymbolApprovalRequester for Approval {
    async fn request_approval(&self, request: SymbolApprovalRequest) -> Result<bool, SymbolError> {
        self.requests.lock().unwrap().push(request);
        Ok(self.approved)
    }
}

struct InMemoryMutator {
    files: Arc<Mutex<BTreeMap<PathBuf, VersionedFile>>>,
    commits: Mutex<Vec<SymbolMutationTransaction>>,
}

#[async_trait]
impl SymbolWorkspaceMutator for InMemoryMutator {
    async fn commit(&self, transaction: SymbolMutationTransaction) -> Result<SymbolMutationCommit, SymbolError> {
        let mut files = self.files.lock().unwrap();
        for change in &transaction.files {
            match (&change.expected_identity, files.get(&change.path)) {
                (Some(expected), Some(current)) if expected == &current.identity => {}
                (None, None) if change.created => {}
                _ => return Err(SymbolError::new(SymbolErrorCode::RenameConflict, "stale base")),
            }
        }
        let mut committed = Vec::new();
        for change in &transaction.files {
            let before = files.get(&change.path).map(|file| file.identity.clone());
            let after = VersionedFile::from_bytes(change.output.clone(), Some("committed".into()));
            committed.push(CommittedFileIdentity {
                path: change.path.clone(),
                before,
                after: after.identity.clone(),
            });
            files.insert(change.path.clone(), after);
        }
        self.commits.lock().unwrap().push(transaction.clone());
        Ok(SymbolMutationCommit {
            transaction_id: transaction.transaction_id,
            mutation_epoch: transaction.expected_epoch + 1,
            files: committed,
        })
    }
}

fn fixture_backend() -> RenameBackend {
    let files = Arc::new(Mutex::new(BTreeMap::from([
        (
            PathBuf::from("src/a.rs"),
            VersionedFile::from_bytes(b"fn old() {\r\n  old();\r\n}\r\n".to_vec(), Some("a1".into())),
        ),
        (
            PathBuf::from("src/b.rs"),
            VersionedFile::from_bytes(b"fn old() {}\r\n".to_vec(), Some("b1".into())),
        ),
    ])));
    RenameBackend {
        context: SemanticContext {
            project: CanonicalProjectIdentity {
                schema_version: 1,
                project_id: "rename-project".into(),
                canonical_root: PathBuf::from("C:/rename-project"),
            },
            language: LanguageKey::Rust,
            generation: 1,
            epoch: 7,
            adapter_version: 1,
            catalog_version: "catalog-v1".into(),
            policy_fingerprint: "policy-v1".into(),
            settings_fingerprint: "settings-v1".into(),
            position_encoding: PositionEncoding::Utf16,
            server: ServerIdentity {
                component_id: "fixture".into(),
                version: "1".into(),
                entrypoint_sha256: "a".repeat(64),
            },
        },
        files,
        prepare: json!({
            "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}},
            "placeholder": "old"
        }),
        rename: json!({"changes": {
            "file:///C:/rename-project/src/a.rs": [
                {"range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}}, "newText": "new_name"},
                {"range": {"start": {"line": 1, "character": 2}, "end": {"line": 1, "character": 5}}, "newText": "new_name"}
            ],
            "file:///C:/rename-project/src/b.rs": [
                {"range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}}, "newText": "new_name"}
            ]
        }}),
    }
}

fn rename_request() -> flint_symbols::RenameSymbolRequest {
    flint_symbols::RenameSymbolRequest {
        target: SymbolTarget::Position {
            path: PathBuf::from("src/a.rs"),
            line: 1,
            column: 4,
        },
        new_name: "new_name".into(),
        preview_only: false,
    }
}

#[tokio::test]
async fn multi_file_plan_previews_without_authority_then_commits_once() {
    let mut backend = fixture_backend();
    let mut engine = SymbolToolEngine::new();
    let plan = engine
        .prepare_rename(&mut backend, rename_request(), SymbolCancellation::new())
        .await
        .unwrap();
    assert_eq!(plan.files.len(), 2);
    assert_eq!(plan.edit_count, 3);
    assert!(plan.files.iter().all(|file| file.before_preview.contains("old")));

    let approval = Approval { approved: true, requests: Mutex::new(Vec::new()) };
    let mutator = InMemoryMutator { files: Arc::clone(&backend.files), commits: Mutex::new(Vec::new()) };
    let commit = engine.apply_rename(&plan.plan_id, &approval, &mutator).await.unwrap();
    assert_eq!(commit.files.len(), 2);
    assert_eq!(approval.requests.lock().unwrap()[0].plan_hash, plan.plan_hash);
    assert_eq!(mutator.commits.lock().unwrap().len(), 1);
    let files = backend.files.lock().unwrap();
    assert_eq!(files[Path::new("src/a.rs")].bytes, b"fn new_name() {\r\n  new_name();\r\n}\r\n");
    assert_eq!(files[Path::new("src/b.rs")].bytes, b"fn new_name() {}\r\n");
}

#[tokio::test]
async fn denial_and_stale_base_apply_nothing() {
    let mut backend = fixture_backend();
    let mut engine = SymbolToolEngine::new();
    let plan = engine.prepare_rename(&mut backend, rename_request(), SymbolCancellation::new()).await.unwrap();
    let denied = Approval { approved: false, requests: Mutex::new(Vec::new()) };
    let mutator = InMemoryMutator { files: Arc::clone(&backend.files), commits: Mutex::new(Vec::new()) };
    assert_eq!(engine.apply_rename(&plan.plan_id, &denied, &mutator).await.unwrap_err().code, SymbolErrorCode::RenameDenied);
    assert!(mutator.commits.lock().unwrap().is_empty());

    let plan = engine.prepare_rename(&mut backend, rename_request(), SymbolCancellation::new()).await.unwrap();
    backend.files.lock().unwrap().insert(
        PathBuf::from("src/a.rs"),
        VersionedFile::from_bytes(b"fn changed() {}\r\n".to_vec(), Some("a2".into())),
    );
    let allowed = Approval { approved: true, requests: Mutex::new(Vec::new()) };
    assert_eq!(engine.apply_rename(&plan.plan_id, &allowed, &mutator).await.unwrap_err().code, SymbolErrorCode::RenameConflict);
    assert!(mutator.commits.lock().unwrap().is_empty());
}

#[tokio::test]
async fn overlapping_external_and_resource_operations_are_rejected_before_authority() {
    let mut backend = fixture_backend();
    backend.rename = json!({"changes": {
        "file:///C:/rename-project/src/a.rs": [
            {"range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}}, "newText": "one"},
            {"range": {"start": {"line": 0, "character": 4}, "end": {"line": 0, "character": 7}}, "newText": "two"}
        ]
    }});
    let mut engine = SymbolToolEngine::new();
    assert_eq!(engine.prepare_rename(&mut backend, rename_request(), SymbolCancellation::new()).await.unwrap_err().code, SymbolErrorCode::RenameConflict);

    backend.rename = json!({"changes": {
        "file:///C:/outside.rs": [
            {"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 1}}, "newText": "x"}
        ]
    }});
    assert_eq!(engine.prepare_rename(&mut backend, rename_request(), SymbolCancellation::new()).await.unwrap_err().code, SymbolErrorCode::PathOutsideProject);

    backend.rename = json!({"documentChanges": [{
        "kind": "rename",
        "oldUri": "file:///C:/rename-project/src/a.rs",
        "newUri": "file:///C:/rename-project/src/c.rs"
    }]});
    assert_eq!(engine.prepare_rename(&mut backend, rename_request(), SymbolCancellation::new()).await.unwrap_err().code, SymbolErrorCode::RenameResourceOperationUnsupported);
}

#[tokio::test]
async fn latin1_and_crlf_are_preserved_and_unrepresentable_output_is_rejected() {
    let mut backend = fixture_backend();
    backend.files.lock().unwrap().insert(
        PathBuf::from("src/a.rs"),
        VersionedFile::from_bytes(b"fn old() { // caf\xe9 }\r\n".to_vec(), Some("latin1".into())),
    );
    backend.rename = json!({"changes": {
        "file:///C:/rename-project/src/a.rs": [{
            "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}},
            "newText": "café"
        }]
    }});
    let mut request = rename_request();
    request.new_name = "café".into();
    let mut engine = SymbolToolEngine::new();
    let plan = engine.prepare_rename(&mut backend, request, SymbolCancellation::new()).await.unwrap();
    let approval = Approval { approved: true, requests: Mutex::new(Vec::new()) };
    let mutator = InMemoryMutator { files: Arc::clone(&backend.files), commits: Mutex::new(Vec::new()) };
    engine.apply_rename(&plan.plan_id, &approval, &mutator).await.unwrap();
    assert_eq!(backend.files.lock().unwrap()[Path::new("src/a.rs")].bytes, b"fn caf\xe9() { // caf\xe9 }\r\n");

    let mut backend = fixture_backend();
    backend.files.lock().unwrap().insert(
        PathBuf::from("src/a.rs"),
        VersionedFile::from_bytes(b"fn old() { // caf\xe9 }\r\n".to_vec(), Some("latin1".into())),
    );
    backend.rename = json!({"changes": {
        "file:///C:/rename-project/src/a.rs": [{
            "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 6}},
            "newText": "🙂"
        }]
    }});
    let mut request = rename_request();
    request.new_name = "🙂".into();
    let mut engine = SymbolToolEngine::new();
    assert_eq!(
        engine.prepare_rename(&mut backend, request, SymbolCancellation::new()).await.unwrap_err().code,
        SymbolErrorCode::RenameNotValid
    );
}

#[tokio::test]
async fn atomic_file_creation_is_planned_and_committed_but_file_rename_is_not() {
    let mut backend = fixture_backend();
    backend.rename = json!({"documentChanges": [
        {"kind": "create", "uri": "file:///C:/rename-project/src/generated.rs"},
        {"textDocument": {"uri": "file:///C:/rename-project/src/generated.rs", "version": null},
         "edits": [{"range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 0}},
                    "newText": "fn generated() {}\n"}]}
    ]});
    let mut engine = SymbolToolEngine::new();
    let plan = engine.prepare_rename(&mut backend, rename_request(), SymbolCancellation::new()).await.unwrap();
    assert!(plan.files[0].created);
    let approval = Approval { approved: true, requests: Mutex::new(Vec::new()) };
    let mutator = InMemoryMutator { files: Arc::clone(&backend.files), commits: Mutex::new(Vec::new()) };
    engine.apply_rename(&plan.plan_id, &approval, &mutator).await.unwrap();
    assert_eq!(backend.files.lock().unwrap()[Path::new("src/generated.rs")].bytes, b"fn generated() {}\n");
}
