//! Real CLI workflow with a host-configured runtime. The PolicyEngine below
//! belongs only to this test host; production LocalHost policy is untouched.
use async_trait::async_trait;
use flint_cli::symbols_cli::{run_outcome, SymbolsCommand};
use flint_runtime::host::*;
use flint_runtime::symbols::{SymbolApprovalBroker, SymbolSessionProvider, SymbolTrustProvider};
use flint_runtime::FlintRuntime;
use flint_symbols::*;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct TestHost {
    state: PathBuf,
    requests: Mutex<Vec<String>>,
}
#[async_trait]
impl PolicyEngine for TestHost {
    async fn evaluate(&self, request: AuthorizationRequest) -> Result<PolicyDecision, HostError> {
        if let AuthorizationRequest::FileWrite { path, .. } = &request {
            if path == &self.state.join("symbols") {
                return Ok(PolicyDecision::Allow);
            }
        }
        let AuthorizationRequest::NetworkConnect { url, .. } = request else {
            return Ok(PolicyDecision::Deny {
                code: flint_core::ErrorCode::PolicyDenied,
                reason: "test host network service only".into(),
                steer: None,
            });
        };
        self.requests.lock().unwrap().push(url.clone());
        if url.starts_with("https://registry.npmjs.org/") || url.starts_with("https://nodejs.org/")
        {
            Ok(PolicyDecision::Allow)
        } else {
            Ok(PolicyDecision::Deny {
                code: flint_core::ErrorCode::NetworkDenied,
                reason: "not an authorized test origin".into(),
                steer: None,
            })
        }
    }
}
#[async_trait]
impl CapabilityResolver for TestHost {
    async fn resolve(&self, _: CapabilityRequest) -> Result<CapabilityResolution, HostError> {
        Ok(CapabilityResolution::Unknown)
    }
}
#[async_trait]
impl EvidenceSink for TestHost {
    async fn append(&self, _: flint_runtime::evidence::EvidenceEvent) -> Result<(), HostError> {
        Ok(())
    }
}
#[async_trait]
impl EventSink for TestHost {
    async fn emit(&self, _: RuntimeEvent) -> Result<(), HostError> {
        Ok(())
    }
}
#[async_trait]
impl WorkspaceMutationSink for TestHost {
    async fn append(&self, _: WorkspaceMutationEvent) -> Result<(), HostError> {
        Ok(())
    }
}
#[async_trait]
impl SymbolTrustProvider for TestHost {
    async fn is_trusted(&self, _: &flint_core::CanonicalProjectIdentity) -> bool {
        true
    }
}
#[async_trait]
impl SymbolSessionProvider for TestHost {
    async fn session_config(
        &self,
        project: &flint_core::CanonicalProjectIdentity,
        language: LanguageKey,
    ) -> Result<LanguageSessionConfig, SymbolError> {
        let config =
            flint_runtime::symbol_supply::resolve_session(&self.state, None, project, language)
                .await?;
        if let Some(path) = config
            .initialization_options
            .pointer("/tsserver/path")
            .and_then(serde_json::Value::as_str)
        {
            assert!(
                std::path::Path::new(path).is_file(),
                "managed tsserver is absent: {path}"
            );
            #[cfg(windows)]
            assert!(
                !path.contains('/'),
                "TypeScript LS requires native separators: {path}"
            );
        }
        Ok(config)
    }
}
#[async_trait]
impl ComponentArtifactProvider for TestHost {
    async fn fetch_manifest(&self, _: &CatalogRecord) -> Result<Vec<u8>, SymbolError> {
        panic!("activation must not install")
    }
    async fn fetch_artifact(&self, _: &CatalogRecord) -> Result<Vec<u8>, SymbolError> {
        panic!("activation must not download")
    }
}

#[tokio::test]
#[ignore = "real clean CLI HTTPS install; FLINT_RUN_REAL_SYMBOL_DOWNLOADS=1 required"]
async fn authorized_runtime_cli_download_install_activate_and_repair() {
    assert_eq!(
        std::env::var("FLINT_RUN_REAL_SYMBOL_DOWNLOADS").as_deref(),
        Ok("1")
    );
    let area = tempfile::tempdir().unwrap();
    let project = area.path().join("project");
    let state = area.path().join("state");
    std::fs::create_dir(&project).unwrap();
    std::fs::create_dir(&state).unwrap();
    std::fs::write(
        project.join("package.json"),
        b"{\"name\":\"f04-clean-https\",\"private\":true}\n",
    )
    .unwrap();
    std::fs::write(
        project.join("tsconfig.json"),
        b"{\"include\":[\"main.ts\"]}\n",
    )
    .unwrap();
    std::fs::write(
        project.join("main.ts"),
        b"export function Greeting(name: string): string { return name; }\n",
    )
    .unwrap();
    let services = Arc::new(TestHost {
        state: state.clone(),
        requests: Mutex::new(Vec::new()),
    });
    let runtime = FlintRuntime::builder()
        .policy_engine(services.clone())
        .capability_resolver(services.clone())
        .evidence_sink(services.clone())
        .event_sink(services.clone())
        .mutation_sink(services.clone())
        .symbol_session_provider(services.clone())
        .symbol_trust_provider(services.clone())
        .symbol_approval_broker(Arc::new(SymbolApprovalBroker::default()))
        .symbol_artifact_provider(services.clone())
        .symbol_state_root(state.clone())
        .build()
        .unwrap();
    let repo = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let bundle = repo.join("packaging/symbols");
    let context =
        flint_cli::open_symbols_context_from_runtime(&runtime, &project, state.clone(), true)
            .await
            .unwrap();
    assert!(Arc::ptr_eq(
        &context.network_policy,
        &runtime.policy_engine()
    ));
    let installed = run_outcome(
        SymbolsCommand::Install {
            language: "typescript".into(),
            catalog_dir: Some(bundle.clone()),
            source_cache: Vec::new(),
            download: true,
        },
        context,
    )
    .await
    .unwrap();
    assert_eq!(installed.exit_code, 0, "{:?}", installed.payload);
    assert!(
        services.requests.lock().unwrap().len() >= 3,
        "actual downloads required"
    );
    let context =
        flint_cli::open_symbols_context_from_runtime(&runtime, &project, state.clone(), true)
            .await
            .unwrap();
    let enabled = run_outcome(
        SymbolsCommand::Enable {
            language: vec!["typescript".into()],
        },
        context,
    )
    .await
    .unwrap();
    assert_eq!(enabled.exit_code, 0, "{:?}", enabled.payload);
    let context =
        flint_cli::open_symbols_context_from_runtime(&runtime, &project, state.clone(), true)
            .await
            .unwrap();
    let overview = run_outcome(
        SymbolsCommand::Overview {
            file: "main.ts".into(),
        },
        context,
    )
    .await
    .unwrap();
    assert_eq!(overview.exit_code, 0, "{:?}", overview.payload);
    let value = overview.payload.unwrap();
    assert_eq!(
        value["overview"]["results"][0]["server"]["componentId"],
        "typescript-language-server"
    );
    assert!(value.to_string().contains("Greeting"), "{value}");
    // Stop the server before corrupting its managed entrypoint.
    let context =
        flint_cli::open_symbols_context_from_runtime(&runtime, &project, state.clone(), true)
            .await
            .unwrap();
    assert_eq!(
        run_outcome(SymbolsCommand::Disable, context)
            .await
            .unwrap()
            .exit_code,
        0
    );
    let active = flint_runtime::symbol_supply::load_active_catalog(None).unwrap();
    let record = active
        .catalog
        .select(
            "typescript-language-server",
            flint_runtime::symbol_supply::native_symbol_target().unwrap(),
        )
        .unwrap();
    let entry = flint_runtime::symbol_host::ComponentInstaller::new(&state)
        .component_dir(&record.component_id, &record.server_version, &record.target)
        .join(&record.entrypoint);
    let expected = sha256_hex(&std::fs::read(&entry).unwrap());
    std::fs::write(&entry, b"deliberately corrupted for repair").unwrap();
    let context =
        flint_cli::open_symbols_context_from_runtime(&runtime, &project, state.clone(), true)
            .await
            .unwrap();
    let repaired = run_outcome(
        SymbolsCommand::Repair {
            language: "typescript".into(),
            catalog_dir: Some(bundle),
            source_cache: Vec::new(),
            download: true,
        },
        context,
    )
    .await
    .unwrap();
    assert_eq!(repaired.exit_code, 0, "{:?}", repaired.payload);
    assert_eq!(sha256_hex(&std::fs::read(&entry).unwrap()), expected);
    assert!(services.requests.lock().unwrap().len() >= 6);
    println!("clean CLI authorized HTTPS install, real activation/overview, and corrupted-entrypoint repair passed");
}
