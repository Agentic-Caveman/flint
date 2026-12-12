use flint_runtime::{HostPolicyConfig, PolicyProfile, ProductionHost, LocalHostOptions, PolicyEngine, AuthorizationRequest, PolicyDecision, ExecutionRequest, ExecutionLimits, ExecutionOutcome};
use std::collections::BTreeMap;

#[tokio::test]
async fn operator_and_restricted_share_runtime_but_not_network_authority() {
    let project=tempfile::tempdir().unwrap();
    let state=tempfile::tempdir().unwrap();
    for (profile, allowed) in [(PolicyProfile::Operator,true),(PolicyProfile::Locked,false)] {
        let config=HostPolicyConfig::load(profile,None,project.path(),state.path()).unwrap();
        let decision=config.evaluate(AuthorizationRequest::NetworkConnect { execution_id:"test".into(),url:"https://example.org/".into() }).await.unwrap();
        assert_eq!(matches!(decision,PolicyDecision::Allow),allowed);
        let host=ProductionHost::open(LocalHostOptions { workspace_root:project.path().into(), state_root:state.path().into(),noninteractive:true },config).await.unwrap();
        let result=host.runtime().execute(ExecutionRequest { script:"printf ready | grep ready".into(),cwd:project.path().into(),state_root:state.path().into(),environment:BTreeMap::new(),limits:ExecutionLimits::default(),correlation:BTreeMap::new() }).await.unwrap();
        assert_eq!(result.outcome,ExecutionOutcome::Completed,"{result:?}");
        assert_eq!(result.stdout.retained,b"ready\n");
        assert!(result.evidence.iter().any(|e|e.kind=="effective_policy"));
    }
}

#[tokio::test]
async fn policy_denies_control_plane_even_with_operator_os_authority() {
    let project=tempfile::tempdir().unwrap();let state=tempfile::tempdir().unwrap();
    let config=HostPolicyConfig::load(PolicyProfile::Operator,None,project.path(),state.path()).unwrap();
    for path in [state.path().join("capabilities-v1.json"),state.path().join("evidence/new.jsonl"),state.path().to_path_buf()] {
        assert!(matches!(config.evaluate(AuthorizationRequest::FileWrite {execution_id:"test".into(),path:path.clone()}).await.unwrap(),PolicyDecision::Deny {..}),"{path:?}");
        assert!(matches!(config.evaluate(AuthorizationRequest::FileDelete {execution_id:"test".into(),path:path.clone()}).await.unwrap(),PolicyDecision::Deny {..}),"{path:?}");
    }
}

#[test]
fn explicit_policy_validation_and_provenance() {
    let project=tempfile::tempdir().unwrap();let state=tempfile::tempdir().unwrap();let configs=tempfile::tempdir().unwrap();
    let file=configs.path().join("rules.toml");
    let valid="schema_version = 1\n[filesystem]\nmode = 'os'\n[network]\nmode = 'origins'\norigins = ['https://example.org:443/']\n[process]\nmode = 'granted-only'\n";
    std::fs::write(&file,valid).unwrap();
    let config=HostPolicyConfig::load(PolicyProfile::Operator,Some(&file),project.path(),state.path()).unwrap();
    let value=serde_json::to_value(config).unwrap();
    assert_eq!(value["network"]["origins"][0],"https://example.org");
    assert!(value["authoritySource"].as_str().unwrap().contains("explicit"));
    for input in [valid.replace("schema_version = 1","schema_version = 2"),valid.replace("mode = 'os'","mode = 'os'\nunknown = 1"),valid.replace("https://example.org:443/","https://example.org/path"),valid.replace("granted-only","path")] {
        std::fs::write(&file,input).unwrap();
        assert!(HostPolicyConfig::load(PolicyProfile::Operator,Some(&file),project.path(),state.path()).is_err());
    }
}

#[test]
fn host_options_cannot_rebind_a_loaded_policy_to_another_state_root() {
    let project=tempfile::tempdir().unwrap();let state=tempfile::tempdir().unwrap();let other=tempfile::tempdir().unwrap();
    let config=HostPolicyConfig::load(PolicyProfile::Operator,None,project.path(),state.path()).unwrap();
    let runtime=tokio::runtime::Runtime::new().unwrap();
    assert!(runtime.block_on(ProductionHost::open(LocalHostOptions {workspace_root:project.path().into(),state_root:other.path().into(),noninteractive:true},config)).is_err());
}

#[tokio::test]
async fn explicit_filesystem_and_network_rules_are_independent_and_cannot_widen_locked() {
    let project = tempfile::tempdir().unwrap();
    let state = tempfile::tempdir().unwrap();
    let configs = tempfile::tempdir().unwrap();
    let file = configs.path().join("rules.toml");
    let roots = format!(
        "schema_version = 1\n[filesystem]\nmode = 'roots'\nread_roots = ['{}']\n[network]\nmode = 'origins'\norigins = ['https://example.org:443/']\n[process]\nmode = 'granted-only'\n",
        project.path().display());
    std::fs::write(&file, &roots).unwrap();
    let policy = HostPolicyConfig::load(PolicyProfile::Operator, Some(&file), project.path(), state.path()).unwrap();
    for (url, allowed) in [("https://example.org/file", true), ("http://example.org/file", false),
        ("https://example.org.evil.invalid/file", false), ("https://example.org:444/file", false)] {
        let decision = policy.evaluate(AuthorizationRequest::NetworkConnect { execution_id: "test".into(), url: url.into() }).await.unwrap();
        assert_eq!(matches!(decision, PolicyDecision::Allow), allowed, "{url}");
    }
    assert!(matches!(policy.evaluate(AuthorizationRequest::FileRead {execution_id: "test".into(), path: project.path().into()}).await.unwrap(), PolicyDecision::Allow));
    assert!(matches!(policy.evaluate(AuthorizationRequest::FileWrite {execution_id: "test".into(), path: project.path().join("new")}).await.unwrap(), PolicyDecision::Deny {..}));
    assert!(HostPolicyConfig::load(PolicyProfile::Locked, Some(&file), project.path(), state.path()).is_err());
    std::fs::write(&file, roots.replace("mode = 'origins'", "mode = 'deny'").replace("origins = ['https://example.org:443/']", "")).unwrap();
    assert!(HostPolicyConfig::load(PolicyProfile::Locked, Some(&file), project.path(), state.path()).is_ok());
}
