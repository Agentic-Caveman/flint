//! Focused real-server regression; reuses installed components, never downloads.
use flint_cli::open_symbols_context_with_policy;
use flint_runtime::production_host::{HostPolicyConfig, PolicyProfile};
use flint_symbols::{
    FindSymbolQuery, FindSymbolRequest, LanguageKey, MatchMode, OverviewQuery,
    OverviewRequest, SymbolCancellation,
};
use std::path::PathBuf;
use std::time::{Duration, Instant};

#[tokio::test]
#[ignore = "requires FLINT_TEST_SYMBOL_STATE with installed Node and Pyright"]
async fn pyright_finds_workspace_symbol_after_document_open() {
    let state = PathBuf::from(std::env::var_os("FLINT_TEST_SYMBOL_STATE").expect("prepared state"));
    let area = tempfile::tempdir().unwrap();
    let project = area.path();
    std::fs::write(
        project.join("helper.py"),
        "def greeting(name: str) -> str:\n    return 'Hello ' + name\n",
    ).unwrap();
    std::fs::write(project.join("main.py"), "from helper import greeting\n\ndef use():\n    return greeting('World')\n").unwrap();
    std::fs::write(project.join("pyrightconfig.json"), "{\"include\":[\"main.py\",\"helper.py\"]}\n").unwrap();
    let policy = HostPolicyConfig::load(PolicyProfile::TrustedWorkspace, None, project, &state).unwrap();
    let context = open_symbols_context_with_policy(project, state, false, None, policy).await.unwrap();
    let started = Instant::now();
    let result = tokio::time::timeout(Duration::from_secs(15), async {
        let status = context.symbols.activate(vec![LanguageKey::Python]).await.unwrap();
        assert!(status.languages.iter().all(|entry| entry.error.is_none()), "{status:?}");
        let cold = context.symbols.find(
            FindSymbolRequest {
                queries: vec![FindSymbolQuery {
                    name_path: "greeting".into(), path: None, match_mode: MatchMode::Exact,
                    depth: 1, include_body: false, kinds: None, limit: 100, cursor: None,
                }],
            },
            SymbolCancellation::new(),
        ).await.unwrap();
        assert!(cold.results[0].error.is_none(), "{cold:?}");
        assert!(!cold.results[0].items.is_empty(), "cold workspace search: {cold:?}");
        let overview = context.symbols.overview(
            OverviewRequest {
                queries: vec![OverviewQuery {
                    path: "main.py".into(), depth: 1, kinds: None, limit: 100, cursor: None,
                }],
            },
            SymbolCancellation::new(),
        ).await.unwrap();
        assert!(overview.results[0].error.is_none(), "{overview:?}");
        assert!(!overview.results[0].items.is_empty());
        context.symbols.find(
            FindSymbolRequest {
                queries: vec![FindSymbolQuery {
                    name_path: "greeting".into(),
                    path: None,
                    match_mode: MatchMode::Exact,
                    depth: 1,
                    include_body: false,
                    kinds: None,
                    limit: 100,
                    cursor: None,
                }],
            },
            SymbolCancellation::new(),
        ).await
    }).await;
    // Reap the real server even if the bounded operation failed.
    context.symbols.deactivate().await.unwrap();
    let found = result.expect("activation and lookup exceeded 15 seconds").unwrap();
    assert!(found.results[0].error.is_none(), "{found:?}");
    assert!(!found.results[0].items.is_empty(), "workspace symbol missing: {found:?}");
    eprintln!("real Pyright workspace search completed in {:?}", started.elapsed());
}
