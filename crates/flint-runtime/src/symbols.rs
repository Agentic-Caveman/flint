//! Feature-gated project-owned Symbol Intelligence runtime plane.

use crate::host::{EvidenceSink, EventSink, RuntimeEvent};
use crate::project::ProjectLease;
use crate::symbol_host::RuntimeSymbolProcessSupervisor;
use crate::symbol_transaction::{RuntimeSymbolWorkspaceReader, SymbolTransactionMutator};
use async_trait::async_trait;
use flint_core::{CanonicalProjectIdentity, MutationKind, MutationPath, MutationSourceClass, WorkspaceMutationEventV2};
use flint_symbols::{
    detect, BatchResult, ComponentArtifactProvider, DetectionResult, FindReferencesRequest,
    FindSymbolRequest, LanguageKey, LanguageSession, LanguageSessionConfig, LanguageSessionState,
    OverviewRequest, ReferenceLocation, RenameSymbolRequest, SessionServices, SessionTimeouts,
    SymbolApprovalControl, SymbolApprovalRequest, SymbolApprovalRequester, SymbolCancellation,
    SymbolError, SymbolErrorCode, SymbolEventSink, SymbolEvidenceSink, SymbolMutationCommit,
    SymbolOperationEvidence, SymbolRuntimeEvent, SymbolToolEngine, SymbolWorkspaceTreeReader,
    WorkspaceEditPlan,
};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex as StdMutex, Weak};
use std::time::Duration;
use tokio::sync::{broadcast, oneshot, Mutex};

#[async_trait]
pub trait SymbolSessionProvider: Send + Sync {
    /// Embedding hosts supply their controlled process lane here. The default
    /// retains standalone behavior; a harness must override this rather than
    /// launching its servers through standalone OS authority.
    fn process_supervisor(&self) -> Arc<dyn flint_symbols::SymbolProcessSupervisor> {
        Arc::new(RuntimeSymbolProcessSupervisor)
    }

    async fn session_config(
        &self,
        project: &CanonicalProjectIdentity,
        language: LanguageKey,
    ) -> Result<LanguageSessionConfig, SymbolError>;
}

#[async_trait]
pub trait SymbolTrustProvider: Send + Sync {
    async fn is_trusted(&self, project: &CanonicalProjectIdentity) -> bool;
}

struct PendingApproval {
    request: SymbolApprovalRequest,
    response: oneshot::Sender<bool>,
}

pub struct SymbolApprovalBroker {
    pending: Mutex<BTreeMap<String, PendingApproval>>,
    timeout: Duration,
}

impl Default for SymbolApprovalBroker {
    fn default() -> Self {
        Self::new(Duration::from_secs(5 * 60))
    }
}

impl SymbolApprovalBroker {
    pub fn new(timeout: Duration) -> Self {
        Self {
            pending: Mutex::new(BTreeMap::new()),
            timeout,
        }
    }

    pub async fn pending(&self) -> Vec<SymbolApprovalRequest> {
        self.pending.lock().await.values().map(|pending| pending.request.clone()).collect()
    }
}

#[async_trait]
impl SymbolApprovalRequester for SymbolApprovalBroker {
    async fn request_approval(&self, request: SymbolApprovalRequest) -> Result<bool, SymbolError> {
        let (response, receiver) = oneshot::channel();
        let mut pending = self.pending.lock().await;
        if pending.len() >= 16 {
            return Err(SymbolError::new(SymbolErrorCode::ServerBusy, "too many pending symbol approvals"));
        }
        if pending.contains_key(&request.approval_id) {
            return Err(SymbolError::new(SymbolErrorCode::RenameConflict, "approval id is already pending"));
        }
        let approval_id = request.approval_id.clone();
        pending.insert(approval_id.clone(), PendingApproval { request, response });
        drop(pending);
        let decision = tokio::time::timeout(self.timeout, receiver).await;
        self.pending.lock().await.remove(&approval_id);
        match decision {
            Ok(Ok(approved)) => Ok(approved),
            _ => Err(SymbolError::new(SymbolErrorCode::RenameDenied, "rename approval expired")),
        }
    }
}

#[async_trait]
impl SymbolApprovalControl for SymbolApprovalBroker {
    async fn respond(&self, approval_id: &str, approved: bool) -> Result<(), SymbolError> {
        let pending = self
            .pending
            .lock()
            .await
            .remove(approval_id)
            .ok_or_else(|| SymbolError::new(SymbolErrorCode::AddressStale, "approval is not pending"))?;
        pending
            .response
            .send(approved)
            .map_err(|_| SymbolError::new(SymbolErrorCode::AddressStale, "approval requester is gone"))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolsDescription {
    pub available: bool,
    pub symbol_schema_version: u32,
    pub settings_schema_version: u32,
    pub catalog_schema_version: u32,
    pub supported_languages: Vec<LanguageKey>,
    pub max_read_batch: usize,
    pub max_reference_batch: usize,
    pub output_limit_bytes: usize,
    pub rename_resource_operations: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct LanguageRuntimeStatus {
    pub language: LanguageKey,
    pub state: LanguageSessionState,
    pub error: Option<SymbolError>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SymbolsStatus {
    pub project: CanonicalProjectIdentity,
    pub enabled: bool,
    pub selected_languages: Vec<LanguageKey>,
    pub languages: Vec<LanguageRuntimeStatus>,
    pub mutation_epoch: u64,
}

pub(crate) struct SymbolRuntimeManager {
    session_provider: Arc<dyn SymbolSessionProvider>,
    trust: Arc<dyn SymbolTrustProvider>,
    approval: Arc<SymbolApprovalBroker>,
    _artifact_provider: Arc<dyn ComponentArtifactProvider>,
    state_root: PathBuf,
    evidence: Arc<dyn EvidenceSink>,
    events: Arc<dyn EventSink>,
    projects: StdMutex<HashMap<String, Weak<ProjectSymbolState>>>,
}

impl SymbolRuntimeManager {
    pub(crate) fn new(
        session_provider: Arc<dyn SymbolSessionProvider>,
        trust: Arc<dyn SymbolTrustProvider>,
        approval: Arc<SymbolApprovalBroker>,
        artifact_provider: Arc<dyn ComponentArtifactProvider>,
        state_root: PathBuf,
        evidence: Arc<dyn EvidenceSink>,
        events: Arc<dyn EventSink>,
    ) -> Self {
        Self {
            session_provider,
            trust,
            approval,
            _artifact_provider: artifact_provider,
            state_root,
            evidence,
            events,
            projects: StdMutex::new(HashMap::new()),
        }
    }

    pub(crate) fn approval(&self) -> Arc<SymbolApprovalBroker> {
        Arc::clone(&self.approval)
    }

    pub(crate) fn project(&self, lease: &ProjectLease) -> Result<Arc<ProjectSymbolState>, SymbolError> {
        let project_id = lease.identity().project_id.clone();
        if let Some(state) = self.projects.lock().unwrap().get(&project_id).and_then(Weak::upgrade) {
            return Ok(state);
        }
        let project_state_root = self.state_root.join("symbols").join("projects").join(&project_id);
        let state = Arc::new(ProjectSymbolState {
            project: lease.identity().clone(),
            broker: lease.broker_arc(),
            session_provider: Arc::clone(&self.session_provider),
            trust: Arc::clone(&self.trust),
            approval: Arc::clone(&self.approval),
            evidence: Arc::new(RuntimeSymbolEvidenceSink {
                sink: Arc::clone(&self.evidence),
                sequence: AtomicU64::new(0),
            }),
            events: Arc::new(RuntimeSymbolEventSink { sink: Arc::clone(&self.events) }),
            workspace: Arc::new(RuntimeSymbolWorkspaceReader::new(lease.canonical_root())?),
            mutator: Arc::new(SymbolTransactionMutator::open(
                lease.canonical_root(),
                &project_state_root,
                lease.broker_arc(),
            )?),
            activation_path: project_state_root.join("activation-v1.json"),
            enabled: AtomicBool::new(false),
            restored: AtomicBool::new(false),
            selected: Mutex::new(BTreeSet::new()),
            sessions: Mutex::new(BTreeMap::new()),
            tools: Mutex::new(SymbolToolEngine::new()),
            mutations: Mutex::new(lease.broker().subscribe()),
            watcher_task: Mutex::new(None),
            operation: Mutex::new(()),
        });
        self.projects.lock().unwrap().insert(project_id, Arc::downgrade(&state));
        Ok(state)
    }
}

enum SessionEntry {
    Running(Box<LanguageSession>),
    Failed(SymbolError),
}

pub(crate) struct ProjectSymbolState {
    project: CanonicalProjectIdentity,
    broker: Arc<crate::mutation::MutationBroker>,
    session_provider: Arc<dyn SymbolSessionProvider>,
    trust: Arc<dyn SymbolTrustProvider>,
    approval: Arc<SymbolApprovalBroker>,
    evidence: Arc<RuntimeSymbolEvidenceSink>,
    events: Arc<RuntimeSymbolEventSink>,
    workspace: Arc<RuntimeSymbolWorkspaceReader>,
    mutator: Arc<SymbolTransactionMutator>,
    activation_path: PathBuf,
    enabled: AtomicBool,
    restored: AtomicBool,
    selected: Mutex<BTreeSet<LanguageKey>>,
    sessions: Mutex<BTreeMap<LanguageKey, SessionEntry>>,
    tools: Mutex<SymbolToolEngine>,
    mutations: Mutex<broadcast::Receiver<Arc<WorkspaceMutationEventV2>>>,
    watcher_task: Mutex<Option<tokio::task::JoinHandle<()>>>,
    operation: Mutex<()>,
}

impl Drop for ProjectSymbolState {
    fn drop(&mut self) {
        if let Ok(mut watcher) = self.watcher_task.try_lock() {
            if let Some(task) = watcher.take() {
                task.abort();
            }
        }
    }
}

#[derive(Clone)]
pub struct ProjectSymbols {
    state: Option<Arc<ProjectSymbolState>>,
    project: CanonicalProjectIdentity,
}

impl ProjectSymbols {
    pub(crate) fn new(state: Option<Arc<ProjectSymbolState>>, project: CanonicalProjectIdentity) -> Self {
        Self { state, project }
    }
    pub fn describe(&self) -> SymbolsDescription {
        SymbolsDescription {
            available: self.state.is_some(),
            symbol_schema_version: 1,
            settings_schema_version: flint_symbols::SETTINGS_SCHEMA_VERSION,
            catalog_schema_version: flint_symbols::CATALOG_SCHEMA_VERSION,
            supported_languages: vec![LanguageKey::TypeScript, LanguageKey::Python, LanguageKey::Rust, LanguageKey::Go],
            max_read_batch: flint_symbols::limits::MAX_QUERIES_READ,
            max_reference_batch: flint_symbols::limits::MAX_QUERIES_REFERENCES,
            output_limit_bytes: flint_symbols::limits::RESULT_LIMIT_BYTES,
            rename_resource_operations: vec!["create".into()],
        }
    }

    pub async fn detect(&self) -> Result<DetectionResult, SymbolError> {
        self.state()?;
        let reader = RuntimeWorkspaceTreeReader::new(&self.project.canonical_root)?;
        detect(&reader, &self.project).await
    }

    pub async fn activate(&self, languages: Vec<LanguageKey>) -> Result<SymbolsStatus, SymbolError> {
        let state = self.state()?;
        state.activate(languages).await?;
        state.status().await
    }

    pub async fn status(&self) -> Result<SymbolsStatus, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.status().await
    }

    pub async fn overview(
        &self,
        request: OverviewRequest,
        cancellation: SymbolCancellation,
    ) -> Result<BatchResult<flint_symbols::NormalizedSymbol>, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.ensure_enabled()?;
        state.drain_mutations().await?;
        let language = language_for_overview(&request)?;
        let mut sessions = state.sessions.lock().await;
        let session = running_session(&mut sessions, language)?;
        Ok(state.tools.lock().await.overview(session, request, cancellation).await)
    }

    pub async fn find(
        &self,
        request: FindSymbolRequest,
        cancellation: SymbolCancellation,
    ) -> Result<BatchResult<flint_symbols::NormalizedSymbol>, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.ensure_enabled()?;
        state.drain_mutations().await?;
        let language = state.language_for_optional_paths(request.queries.iter().map(|query| query.path.as_deref())).await?;
        let mut sessions = state.sessions.lock().await;
        let session = running_session(&mut sessions, language)?;
        Ok(state.tools.lock().await.find(session, request, cancellation).await)
    }

    /// Search one explicitly selected language in a mixed-language project.
    /// The host chooses the language; this neither activates a server nor
    /// silently searches a different language when a query names a file.
    pub async fn find_in_language(
        &self,
        language: LanguageKey,
        request: FindSymbolRequest,
        cancellation: SymbolCancellation,
    ) -> Result<BatchResult<flint_symbols::NormalizedSymbol>, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.ensure_enabled()?;
        validate_find_language(language, &request)?;
        state.drain_mutations().await?;
        let mut sessions = state.sessions.lock().await;
        let session = running_session(&mut sessions, language)?;
        Ok(state.tools.lock().await.find(session, request, cancellation).await)
    }

    pub async fn references(
        &self,
        request: FindReferencesRequest,
        cancellation: SymbolCancellation,
    ) -> Result<BatchResult<ReferenceLocation>, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.ensure_enabled()?;
        state.drain_mutations().await?;
        let language = state
            .language_for_optional_targets(request.queries.iter().map(|query| &query.target))
            .await?;
        let mut sessions = state.sessions.lock().await;
        let session = running_session(&mut sessions, language)?;
        Ok(state.tools.lock().await.references(session, request, cancellation).await)
    }

    pub async fn prepare_rename(
        &self,
        request: RenameSymbolRequest,
        cancellation: SymbolCancellation,
    ) -> Result<WorkspaceEditPlan, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.ensure_enabled()?;
        state.drain_mutations().await?;
        // Resolve lazily: a position or name-path target names its own file, so
        // the multi-language fallback must not run (and must not fail) first.
        let language = match target_language(&request.target) {
            Some(language) => language,
            None => state.single_language().await?,
        };
        let mut sessions = state.sessions.lock().await;
        let session = running_session(&mut sessions, language)?;
        state.tools.lock().await.prepare_rename(session, request, cancellation).await
    }

    pub async fn apply_rename(&self, plan_id: &str) -> Result<SymbolMutationCommit, SymbolError> {
        let state = self.state()?;
        state.restore_if_needed().await?;
        state.ensure_enabled()?;
        let commit = state
            .tools
            .lock()
            .await
            .apply_rename(plan_id, state.approval.as_ref(), state.mutator.as_ref())
            .await?;
        state.drain_mutations().await?;
        Ok(commit)
    }

    pub async fn deactivate(&self) -> Result<SymbolsStatus, SymbolError> {
        let state = self.state()?;
        state.deactivate().await?;
        state.status().await
    }

    fn state(&self) -> Result<&Arc<ProjectSymbolState>, SymbolError> {
        self.state.as_ref().ok_or_else(|| SymbolError::new(SymbolErrorCode::ComponentMissing, "symbol runtime host services are unavailable"))
    }
}

impl ProjectSymbolState {
    async fn restore_if_needed(&self) -> Result<(), SymbolError> {
        if self
            .restored
            .compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire)
            .is_err()
        {
            return Ok(());
        }
        let Some(bytes) = crate::filesystem::read_host_bytes(&self.activation_path)
            .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.to_string()))?
        else {
            return Ok(());
        };
        let record: ActivationRecord = serde_json::from_slice(&bytes)
            .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, format!("invalid activation record: {error}")))?;
        if record.schema_version != 1 || record.project_id != self.project.project_id {
            return Err(SymbolError::new(SymbolErrorCode::InternalError, "activation record identity mismatch"));
        }
        if record.enabled {
            self.activate(record.languages).await?;
        }
        Ok(())
    }

    fn ensure_enabled(&self) -> Result<(), SymbolError> {
        if self.enabled.load(Ordering::Acquire) {
            Ok(())
        } else {
            Err(SymbolError::new(SymbolErrorCode::ToolsDisabled, "symbol tools are disabled"))
        }
    }

    async fn activate(&self, languages: Vec<LanguageKey>) -> Result<(), SymbolError> {
        self.restored.store(true, Ordering::Release);
        let _operation = self.operation.lock().await;
        if !self.trust.is_trusted(&self.project).await {
            return Err(SymbolError::new(SymbolErrorCode::ToolsDisabled, "project is not trusted for symbol activation"));
        }
        let selected = languages.into_iter().collect::<BTreeSet<_>>();
        if selected.is_empty() {
            return Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "activation requires a language"));
        }
        self.deactivate_locked().await?;
        let process = self.session_provider.process_supervisor();
        let workspace: Arc<dyn flint_symbols::SymbolWorkspaceReader> = self.workspace.clone();
        let events: Arc<dyn SymbolEventSink> = self.events.clone();
        let evidence: Arc<dyn SymbolEvidenceSink> = self.evidence.clone();
        let services = SessionServices { process, workspace, events, evidence };
        let mut started = BTreeMap::new();
        for language in &selected {
            let config = self.session_provider.session_config(&self.project, *language).await?;
            if config.project != self.project || config.language != *language {
                return Err(SymbolError::new(SymbolErrorCode::ComponentDrift, "session provider returned the wrong project/language"));
            }
            match LanguageSession::start(config, services.clone(), SessionTimeouts::default()).await {
                Ok(mut session) => {
                    session.set_initial_epoch(self.broker.epoch());
                    started.insert(*language, SessionEntry::Running(Box::new(session)));
                }
                Err(error) => {
                    started.insert(*language, SessionEntry::Failed(error));
                }
            }
        }
        if started.values().all(|entry| matches!(entry, SessionEntry::Failed(_))) {
            let failures = started.iter().filter_map(|(language, entry)| match entry {
                SessionEntry::Failed(error) => Some(format!("{language:?}: {}", error.message)),
                _ => None,
            }).collect::<Vec<_>>().join("; ");
            return Err(SymbolError::new(SymbolErrorCode::ServerInitializationFailed, format!("no selected language session became usable: {failures}")));
        }
        *self.sessions.lock().await = started;
        *self.selected.lock().await = selected;
        self.enabled.store(true, Ordering::Release);
        self.persist_activation(true).await?;
        let lease_watcher = RuntimeWatcherLease {
            project: self.project.clone(),
            broker: Arc::clone(&self.broker),
        };
        let watcher = crate::symbol_watcher::RuntimeSymbolWatcher::start_parts(
            &lease_watcher.project,
            &lease_watcher.project.canonical_root,
            lease_watcher.broker,
        )
        .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.to_string()))?;
        *self.watcher_task.lock().await = Some(tokio::spawn(async move {
            let mut watcher = watcher;
            while watcher.next_event().await.is_some() {}
        }));
        Ok(())
    }

    async fn deactivate(&self) -> Result<(), SymbolError> {
        self.restored.store(true, Ordering::Release);
        let _operation = self.operation.lock().await;
        self.deactivate_locked().await?;
        self.persist_activation(false).await
    }

    async fn deactivate_locked(&self) -> Result<(), SymbolError> {
        self.enabled.store(false, Ordering::Release);
        if let Some(task) = self.watcher_task.lock().await.take() {
            task.abort();
        }
        let mut sessions = self.sessions.lock().await;
        let old = std::mem::take(&mut *sessions);
        drop(sessions);
        for (_, entry) in old {
            if let SessionEntry::Running(mut session) = entry {
                let _ = session.shutdown().await;
            }
        }
        self.selected.lock().await.clear();
        *self.tools.lock().await = SymbolToolEngine::new();
        Ok(())
    }

    async fn persist_activation(&self, enabled: bool) -> Result<(), SymbolError> {
        let languages = self.selected.lock().await.iter().copied().collect::<Vec<_>>();
        let bytes = serde_json::to_vec(&serde_json::json!({
            "schemaVersion": 1,
            "projectId": self.project.project_id,
            "enabled": enabled,
            "languages": languages,
        }))
        .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.to_string()))?;
        crate::filesystem::write_host_atomic(&self.activation_path, &bytes)
            .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.to_string()))
    }

    async fn status(&self) -> Result<SymbolsStatus, SymbolError> {
        self.drain_mutations().await?;
        let selected_languages = self.selected.lock().await.iter().copied().collect::<Vec<_>>();
        let sessions = self.sessions.lock().await;
        let languages = sessions
            .iter()
            .map(|(language, entry)| match entry {
                SessionEntry::Running(session) => LanguageRuntimeStatus {
                    language: *language,
                    state: session.state(),
                    error: None,
                },
                SessionEntry::Failed(error) => LanguageRuntimeStatus {
                    language: *language,
                    state: LanguageSessionState::Crashed,
                    error: Some(error.clone()),
                },
            })
            .collect();
        Ok(SymbolsStatus {
            project: self.project.clone(),
            enabled: self.enabled.load(Ordering::Acquire),
            selected_languages,
            languages,
            mutation_epoch: self.broker.epoch(),
        })
    }

    async fn drain_mutations(&self) -> Result<(), SymbolError> {
        let mut events = Vec::new();
        let mut receiver = self.mutations.lock().await;
        loop {
            match receiver.try_recv() {
                Ok(event) => events.push((*event).clone()),
                Err(broadcast::error::TryRecvError::Empty) => break,
                Err(broadcast::error::TryRecvError::Lagged(_)) => events.push(WorkspaceMutationEventV2 {
                    schema_version: 2,
                    project: self.project.clone(),
                    epoch: self.broker.epoch(),
                    operation_id: "symbol-mutation-coverage-lost".into(),
                    source_class: MutationSourceClass::Watcher,
                    paths: vec![MutationPath {
                        path: PathBuf::new(),
                        kind: MutationKind::CoverageLost,
                        before: None,
                        after: None,
                        renamed_from: None,
                    }],
                    transaction_id: None,
                    complete: false,
                }),
                Err(broadcast::error::TryRecvError::Closed) => break,
            }
        }
        drop(receiver);
        for event in events {
            let mut sessions = self.sessions.lock().await;
            for entry in sessions.values_mut() {
                if let SessionEntry::Running(session) = entry {
                    if event.epoch > session.mutation_epoch() {
                        session.synchronize(&event).await?;
                    }
                }
            }
            drop(sessions);
            self.tools.lock().await.apply_mutation(&event);
        }
        Ok(())
    }

    async fn single_language(&self) -> Result<LanguageKey, SymbolError> {
        let selected = self.selected.lock().await;
        match selected.iter().copied().collect::<Vec<_>>().as_slice() {
            [language] => Ok(*language),
            [] => Err(SymbolError::new(SymbolErrorCode::ToolsDisabled, "symbol tools are disabled")),
            _ => Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "request must identify one selected language")),
        }
    }

    async fn language_for_optional_paths<'a>(
        &self,
        paths: impl Iterator<Item = Option<&'a Path>>,
    ) -> Result<LanguageKey, SymbolError> {
        let inferred = paths.filter_map(|path| path.and_then(language_for_path)).collect::<BTreeSet<_>>();
        match inferred.iter().copied().collect::<Vec<_>>().as_slice() {
            [language] => Ok(*language),
            [] => self.single_language().await,
            _ => Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "batch spans multiple language sessions")),
        }
    }

    /// A position or name-path target names its own file, so it identifies the
    /// language exactly as a query path does. Only a target that carries no
    /// path (a symbol id) falls back to the single selected language.
    async fn language_for_optional_targets<'a>(
        &self,
        targets: impl Iterator<Item = &'a flint_symbols::SymbolTarget>,
    ) -> Result<LanguageKey, SymbolError> {
        let inferred = targets.filter_map(target_language).collect::<BTreeSet<_>>();
        match inferred.iter().copied().collect::<Vec<_>>().as_slice() {
            [language] => Ok(*language),
            [] => self.single_language().await,
            _ => Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "batch spans multiple language sessions")),
        }
    }
}

struct RuntimeWatcherLease {
    project: CanonicalProjectIdentity,
    broker: Arc<crate::mutation::MutationBroker>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ActivationRecord {
    schema_version: u32,
    project_id: String,
    enabled: bool,
    languages: Vec<LanguageKey>,
}

struct RuntimeSymbolEvidenceSink {
    sink: Arc<dyn EvidenceSink>,
    sequence: AtomicU64,
}

#[async_trait]
impl SymbolEvidenceSink for RuntimeSymbolEvidenceSink {
    async fn record(&self, evidence: SymbolOperationEvidence) -> Result<(), SymbolError> {
        let sequence = self.sequence.fetch_add(1, Ordering::AcqRel) + 1;
        let fields = serde_json::to_value(&evidence)
            .ok()
            .and_then(|value| value.as_object().cloned())
            .unwrap_or_default()
            .into_iter()
            .collect();
        self.sink
            .append(crate::evidence::EvidenceEvent {
                execution_id: evidence.operation_id,
                sequence,
                kind: "symbol_operation".into(),
                fields,
            })
            .await
            .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.message))
    }
}

struct RuntimeSymbolEventSink {
    sink: Arc<dyn EventSink>,
}

#[async_trait]
impl SymbolEventSink for RuntimeSymbolEventSink {
    async fn emit(&self, event: SymbolRuntimeEvent) -> Result<(), SymbolError> {
        self.sink
            .emit(RuntimeEvent::Symbol(event))
            .await
            .map_err(|error| SymbolError::new(SymbolErrorCode::InternalError, error.message))
    }
}

struct RuntimeWorkspaceTreeReader {
    filesystem: crate::filesystem::FileSystem,
}

impl RuntimeWorkspaceTreeReader {
    fn new(root: &Path) -> Result<Self, SymbolError> {
        Ok(Self {
            filesystem: crate::filesystem::FileSystem::new(root)
                .map_err(|error| SymbolError::new(SymbolErrorCode::SourceUnreadable, error.message))?,
        })
    }
}

#[async_trait]
impl SymbolWorkspaceTreeReader for RuntimeWorkspaceTreeReader {
    async fn list_dir(&self, path: &Path) -> Result<Vec<(PathBuf, bool)>, SymbolError> {
        let mut entries = Vec::new();
        for entry in self
            .filesystem
            .read_dir(self.filesystem.root(), path)
            .map_err(|error| SymbolError::new(SymbolErrorCode::SourceUnreadable, error.message))?
        {
            let is_dir = self
                .filesystem
                .entry_metadata(self.filesystem.root(), &entry)
                .map_err(|error| SymbolError::new(SymbolErrorCode::SourceUnreadable, error.message))?
                .is_dir();
            entries.push((entry, is_dir));
        }
        Ok(entries)
    }

    async fn read_capped(&self, path: &Path, max_bytes: usize) -> Result<Vec<u8>, SymbolError> {
        let mut bytes = self
            .filesystem
            .read(self.filesystem.root(), path)
            .map_err(|error| SymbolError::new(SymbolErrorCode::SourceUnreadable, error.message))?;
        bytes.truncate(max_bytes);
        Ok(bytes)
    }
}

fn running_session(
    sessions: &mut BTreeMap<LanguageKey, SessionEntry>,
    language: LanguageKey,
) -> Result<&mut LanguageSession, SymbolError> {
    match sessions.get_mut(&language) {
        Some(SessionEntry::Running(session)) => Ok(session.as_mut()),
        Some(SessionEntry::Failed(error)) => Err(error.clone()),
        None => Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "language is not selected")),
    }
}

fn language_for_overview(request: &OverviewRequest) -> Result<LanguageKey, SymbolError> {
    let languages = request.queries.iter().filter_map(|query| language_for_path(&query.path)).collect::<BTreeSet<_>>();
    match languages.iter().copied().collect::<Vec<_>>().as_slice() {
        [language] => Ok(*language),
        _ => Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "overview batch must identify one language")),
    }
}

fn target_language(target: &flint_symbols::SymbolTarget) -> Option<LanguageKey> {
    match target {
        flint_symbols::SymbolTarget::Position { path, .. }
        | flint_symbols::SymbolTarget::NamePath { path, .. } => language_for_path(path),
        flint_symbols::SymbolTarget::SymbolId { .. } => None,
    }
}

fn validate_find_language(language: LanguageKey, request: &FindSymbolRequest) -> Result<(), SymbolError> {
    if request.queries.iter().filter_map(|query| query.path.as_deref().and_then(language_for_path))
        .any(|inferred| inferred != language)
    {
        return Err(SymbolError::new(SymbolErrorCode::LanguageNotSelected, "query path conflicts with selected language"));
    }
    Ok(())
}

fn language_for_path(path: &Path) -> Option<LanguageKey> {
    match path.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "ts" | "tsx" | "js" | "jsx" | "mts" | "cts" | "mjs" | "cjs" => Some(LanguageKey::TypeScript),
        "py" | "pyi" => Some(LanguageKey::Python),
        "rs" => Some(LanguageKey::Rust),
        "go" => Some(LanguageKey::Go),
        _ => None,
    }
}

#[cfg(test)]
mod mixed_language_routing_tests {
    use super::*;

    fn request(path: Option<&str>) -> FindSymbolRequest {
        serde_json::from_value(serde_json::json!({
            "queries": [{"namePath": "greeting", "path": path,
                "matchMode": "exact", "depth": 1, "includeBody": false,
                "limit": 20, "cursor": null}]
        })).unwrap()
    }

    #[test]
    fn explicit_workspace_language_accepts_pathless_search() {
        for language in [LanguageKey::Rust, LanguageKey::TypeScript] {
            assert!(validate_find_language(language, &request(None)).is_ok());
        }
    }

    #[test]
    fn explicit_workspace_language_rejects_cross_language_file() {
        for (language, own, other) in [
            (LanguageKey::Rust, "src-tauri/src/lib.rs", "src/main.ts"),
            (LanguageKey::TypeScript, "src/main.ts", "src-tauri/src/lib.rs"),
        ] {
            assert!(validate_find_language(language, &request(Some(own))).is_ok());
            assert_eq!(validate_find_language(language, &request(Some(other))).unwrap_err().code,
                SymbolErrorCode::LanguageNotSelected);
        }
    }
}
