use crate::api::FlintRuntime;
use crate::evidence::EvidenceEvent;
use crate::host::*;
use async_trait::async_trait;
use flint_core::FlintError;
use serde_json::Value;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::Mutex;

pub struct LocalHostOptions {
    pub workspace_root: PathBuf,
    pub state_root: PathBuf,
    pub noninteractive: bool,
}
pub struct LocalHost {
    runtime: FlintRuntime,
}

impl LocalHost {
    pub async fn open(options: LocalHostOptions) -> Result<Self, FlintError> {
        Self::open_inner(options, false).await
    }

    /// C36 ruling: containment is host policy. This variant builds the same
    /// host with a policy that contains file effects to the workspace root,
    /// for contracts that pin fail-closed denial at the HOST layer.
    pub async fn open_contained(options: LocalHostOptions) -> Result<Self, FlintError> {
        Self::open_inner(options, true).await
    }

    async fn open_inner(options: LocalHostOptions, contained: bool) -> Result<Self, FlintError> {
        let workspace = crate::filesystem::canonicalize_or_create(&options.workspace_root)
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        let prospective_state = crate::filesystem::canonicalize_for_create(&options.state_root)
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        if prospective_state.starts_with(&workspace) {
            return Err(FlintError::new(
                flint_core::ErrorCode::InvalidPath,
                "state root cannot be nested in workspace",
            ));
        }
        let state = crate::filesystem::canonicalize_or_create(&options.state_root)
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        if state.starts_with(&workspace) {
            return Err(FlintError::new(
                flint_core::ErrorCode::InvalidPath,
                "state root cannot be nested in workspace",
            ));
        }
        crate::filesystem::create_host_directory(&state.join("evidence"))
            .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
        let capabilities = load_capabilities(&state.join("capabilities-v1.json"))?;
        let evidence = Arc::new(LocalEvidenceSink {
            path: state.join("evidence/events.jsonl"),
            lock: Mutex::new(()),
        });
        let events = Arc::new(LocalEventSink);
        let policy = Arc::new(LocalPolicy {
            workspace: workspace.clone(),
            contained,
        });
        let resolver = Arc::new(LocalCapabilities { capabilities });
        let mutations = Arc::new(LocalMutationSink);
        let runtime = FlintRuntime::builder()
            .policy_engine(policy)
            .capability_resolver(resolver)
            .evidence_sink(evidence)
            .event_sink(events)
            .mutation_sink(mutations)
            // C15: the LocalHost supplies the authoritative workspace root so the
            // project-evidence walk is bounded to it. Standalone expresses no user
            // intent of its own, so that half stays `None` and the canonical
            // preference applies unless the embedding host overrides it.
            .preference(crate::preference::PreferenceContext::none().with_workspace_root(&workspace))
            .build()
            .map_err(|e| {
                FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    format!("missing host services: {:?}", e.missing),
                )
            })?;
        Ok(Self { runtime })
    }
    pub fn runtime(&self) -> &FlintRuntime {
        &self.runtime
    }
}

fn load_capabilities(path: &Path) -> Result<BTreeMap<String, CapabilityGrant>, FlintError> {
    if !path.exists() {
        return Ok(BTreeMap::new());
    }
    let bytes = fs::read(path)
        .map_err(|e| FlintError::new(flint_core::ErrorCode::IoDenied, e.to_string()))?;
    let value: serde_json::Value = serde_json::from_slice(&bytes)
        .map_err(|e| FlintError::new(flint_core::ErrorCode::InternalError, e.to_string()))?;
    let object = value.as_object().ok_or_else(|| {
        FlintError::new(
            flint_core::ErrorCode::InternalError,
            "capability registry must be an object",
        )
    })?;
    if object
        .keys()
        .any(|key| key != "schemaVersion" && key != "commands")
    {
        return Err(FlintError::new(
            flint_core::ErrorCode::InternalError,
            "unknown capability registry field",
        ));
    }
    if object.get("schemaVersion").and_then(Value::as_u64) != Some(1) {
        return Err(FlintError::new(
            flint_core::ErrorCode::InternalError,
            "unsupported capability schema",
        ));
    }
    let commands = object
        .get("commands")
        .and_then(Value::as_object)
        .ok_or_else(|| FlintError::new(flint_core::ErrorCode::InternalError, "capability commands must be an object"))?;
    let mut result = BTreeMap::new();
    for (name, item) in commands {
            let item = item.as_object().ok_or_else(|| {
                FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    "capability entry must be an object",
                )
            })?;
            if item
                .keys()
                .any(|key| key != "executable" && key != "sha256" && key != "environment")
            {
                return Err(FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    "unknown capability field",
                ));
            }
            let executable = PathBuf::from(
                item.get("executable")
                    .and_then(Value::as_str)
                    .ok_or_else(|| {
                        FlintError::new(
                            flint_core::ErrorCode::InternalError,
                            "capability executable missing",
                        )
                    })?,
            );
            if !executable.is_absolute() {
                return Err(FlintError::new(
                    flint_core::ErrorCode::InvalidPath,
                    "capability executable must be absolute",
                ));
            }
            let sha256 = item
                .get("sha256")
                .and_then(Value::as_str)
                .ok_or_else(|| {
                    FlintError::new(
                        flint_core::ErrorCode::InternalError,
                        "capability digest missing",
                    )
                })?
                .to_string();
            if sha256.len() != 64
                || !sha256
                    .bytes()
                    .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
            {
                return Err(FlintError::new(
                    flint_core::ErrorCode::InternalError,
                    "capability digest must be lowercase SHA-256",
                ));
            }
            let environment = match item.get("environment") {
                None => BTreeMap::new(),
                Some(Value::Object(values)) => values
                    .iter()
                    .map(|(key, value)| {
                        value
                            .as_str()
                            .map(|value| (key.clone(), value.to_string()))
                            .ok_or_else(|| {
                                FlintError::new(
                                    flint_core::ErrorCode::InternalError,
                                    "capability environment values must be strings",
                                )
                            })
                    })
                    .collect::<Result<_, _>>()?,
                Some(_) => {
                    return Err(FlintError::new(
                        flint_core::ErrorCode::InternalError,
                        "capability environment must be an object",
                    ))
                }
            };
            result.insert(
                name.clone(),
                CapabilityGrant {
                    command: name.clone(),
                    executable,
                    sha256,
                    environment,
                },
            );
    }
    Ok(result)
}

struct LocalPolicy {
    workspace: PathBuf,
    /// C36 ruling: containment is host policy. `open` builds a permissive
    /// reference host (declared effects allowed anywhere); `open_contained`
    /// builds a host that contains file effects to the workspace root.
    contained: bool,
}
#[async_trait]
impl PolicyEngine for LocalPolicy {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        let is_network = matches!(&request, AuthorizationRequest::NetworkConnect { .. });
        let allowed = match request {
            // C36 ruling (2026-10-13): containment is host policy, not a
            // runtime rule. The runtime authorizes the exact operand path a
            // command declares and its filesystem enforces exactly those
            // granted effect boundaries; undeclared effects still refuse as
            // IoDenied. `open` builds this permissive reference host (CD WS-0
            // parity); `open_contained` builds a containing host for callers
            // that require the workspace boundary at the host layer.
            AuthorizationRequest::FileRead { path, .. }
            | AuthorizationRequest::FileWrite { path, .. }
            | AuthorizationRequest::FileDelete { path, .. } => {
                !self.contained
                    || path == Path::new("NUL")
                    || crate::policy::allows_workspace(&self.workspace, &path)
            }
            AuthorizationRequest::ArchiveExpand {
                source,
                destination,
                ..
            } => {
                crate::policy::allows_workspace(&self.workspace, &source)
                    && crate::policy::allows_workspace(&self.workspace, &destination)
            }
            AuthorizationRequest::NetworkConnect { url, .. } => url::Url::parse(&url)
                .ok()
                .and_then(|url| url.host_str().map(str::to_owned))
                .map(|host| {
                    host.eq_ignore_ascii_case("localhost")
                        || host
                            .parse::<std::net::IpAddr>()
                            .map(|address| address.is_loopback())
                            .unwrap_or(false)
                })
                .unwrap_or(false),
            AuthorizationRequest::ExternalProcess { cwd, .. } => {
                crate::policy::allows_workspace(&self.workspace, &cwd)
            }
        };
        if allowed {
            Ok(PolicyDecision::Allow)
        } else {
            Ok(PolicyDecision::Deny {
                code: if is_network {
                    flint_core::ErrorCode::NetworkDenied
                } else {
                    flint_core::ErrorCode::PolicyDenied
                },
                reason: "effect is outside the standalone local policy".into(),
                steer: Some(flint_core::Steer::new("use_local_workspace_or_loopback")),
            })
        }
    }
}
struct LocalCapabilities {
    capabilities: BTreeMap<String, CapabilityGrant>,
}
#[async_trait]
impl CapabilityResolver for LocalCapabilities {
    async fn resolve(&self, request: CapabilityRequest) -> Result<CapabilityResolution, HostError> {
        Ok(self
            .capabilities
            .get(&request.command)
            .cloned()
            .map(CapabilityResolution::Granted)
            .unwrap_or(CapabilityResolution::Unknown))
    }

    /// C15: a plain map lookup, used to decide whether a preference row's
    /// destination is actionable without recording a capability request.
    fn probe(&self, command: &str) -> CapabilityProbe {
        if self.capabilities.contains_key(command) {
            CapabilityProbe::Granted
        } else {
            CapabilityProbe::Unknown
        }
    }
}
struct LocalEvidenceSink {
    path: PathBuf,
    lock: Mutex<()>,
}
#[async_trait]
impl EvidenceSink for LocalEvidenceSink {
    async fn append(&self, event: EvidenceEvent) -> Result<(), HostError> {
        let _guard = self.lock.lock().await;
        let line = serde_json::to_string(&event).map_err(|e| HostError {
            code: "internal_error".into(),
            message: e.to_string(),
        })?;
        crate::filesystem::append_host_line(&self.path, &line)
            .map_err(|e| HostError {
                code: "io_denied".into(),
                message: e.to_string(),
            })
    }
}
struct LocalEventSink;
#[async_trait]
impl EventSink for LocalEventSink {
    async fn emit(&self, _event: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}
struct LocalMutationSink;
#[async_trait]
impl WorkspaceMutationSink for LocalMutationSink {
    async fn append(&self, _event: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}
