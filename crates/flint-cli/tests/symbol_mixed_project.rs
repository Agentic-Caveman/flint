//! Focused host integration acceptance: real Rust + TypeScript, no downloads.
use flint_cli::open_symbols_context_with_policy;
use flint_runtime::{HostPolicyConfig, PolicyProfile};
use flint_symbols::{FindSymbolRequest, LanguageKey, OverviewRequest, FindReferencesRequest,
    RenameSymbolRequest, SymbolCancellation, SymbolErrorCode};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::time::Duration;

fn find(path: Option<&str>) -> FindSymbolRequest {
    serde_json::from_value(json!({"queries":[{
        "namePath":"greeting", "path":path, "matchMode":"exact", "depth":1,
        "includeBody":false, "limit":20, "cursor":null
    }]})).unwrap()
}

#[tokio::test]
#[ignore = "requires prepared verified components; FLINT_RUN_MIXED_SYMBOLS=1"]
async fn rust_and_typescript_share_a_project_without_cross_routing() {
    assert_eq!(std::env::var("FLINT_RUN_MIXED_SYMBOLS").as_deref(), Ok("1"));
    let state = PathBuf::from(std::env::var_os("FLINT_TEST_SYMBOL_STATE")
        .expect("FLINT_TEST_SYMBOL_STATE must name prepared component state"));
    assert!(state.is_dir(), "no installation or network fallback is allowed");
    tokio::time::timeout(Duration::from_secs(90), async move {
        let temp = tempfile::tempdir().unwrap();
        let project = temp.path();
        std::fs::create_dir_all(project.join("src-tauri/src")).unwrap();
        std::fs::create_dir_all(project.join("src")).unwrap();
        for (path, text) in [
            ("src-tauri/Cargo.toml", "[package]\nname = \"mixed_fixture\"\nversion = \"0.1.0\"\nedition = \"2021\"\n\n[workspace]\n"),
            ("src-tauri/src/lib.rs", "pub fn greeting() -> u32 { 42 }\npub fn caller() -> u32 { greeting() }\n"),
            ("tsconfig.json", "{\"compilerOptions\":{\"strict\":true,\"target\":\"ES2020\"},\"include\":[\"src/**/*.ts\"]}"),
            ("package.json", "{\"name\":\"mixed-fixture\",\"private\":true}"),
            ("src/main.ts", "export function greeting(): number { return 42; }\nexport function caller(): number { return greeting(); }\nexport const rustCommand = \"greeting\";\n"),
        ] { std::fs::write(project.join(path), text).unwrap(); }
        let policy = HostPolicyConfig::load(PolicyProfile::TrustedWorkspace, None, project, &state).unwrap();
        let context = open_symbols_context_with_policy(project, state, false, None, policy).await.unwrap();
        let status = context.symbols.activate(vec![LanguageKey::Rust, LanguageKey::TypeScript]).await.unwrap();
        assert_eq!(status.selected_languages.len(), 2);
        for entry in &status.languages { assert!(entry.error.is_none(), "{entry:?}"); }
        {
            let ambiguous = context.symbols.find(find(None), SymbolCancellation::new()).await.unwrap_err();
            assert_eq!(ambiguous.code, SymbolErrorCode::LanguageNotSelected);
            for (language, file, other, column, server) in [
                (LanguageKey::Rust, "src-tauri/src/lib.rs", "src/main.ts", 8, "rust-analyzer"),
                (LanguageKey::TypeScript, "src/main.ts", "src-tauri/src/lib.rs", 17, "typescript-language-server"),
            ] {
                let overview: OverviewRequest = serde_json::from_value(json!({"queries":[{
                    "path":file,"depth":2,"limit":50,"cursor":null
                }]})).unwrap();
                let result = context.symbols.overview(overview, SymbolCancellation::new()).await.unwrap();
                assert!(result.results[0].error.is_none(), "{result:?}");
                assert_eq!(result.results[0].server.component_id, server);
                assert!(result.results[0].items.iter().any(|s| s.name == "greeting"));
                for query in [find(Some(file)), find(None)] {
                    let result = context.symbols.find_in_language(language, query, SymbolCancellation::new()).await.unwrap();
                    assert!(result.results[0].error.is_none(), "{result:?}");
                    assert_eq!(result.results[0].server.component_id, server);
                    assert!(result.results[0].items.iter().any(|s| s.name == "greeting"), "{result:?}");
                    assert!(result.results[0].items.iter().all(|s| s.language == language && s.path != Path::new(other)));
                }
                let conflict = context.symbols.find_in_language(language, find(Some(other)), SymbolCancellation::new()).await.unwrap_err();
                assert_eq!(conflict.code, SymbolErrorCode::LanguageNotSelected);
                let target = json!({"path":file,"line":1,"column":column});
                let references: FindReferencesRequest = serde_json::from_value(json!({"queries":[{
                    "target":target,"includeDeclaration":true,"scopePath":null,
                    "contextLines":0,"limit":50,"cursor":null
                }]})).unwrap();
                let refs = context.symbols.references(references, SymbolCancellation::new()).await.unwrap();
                assert!(refs.results[0].error.is_none(), "{refs:?}");
                assert!(refs.results[0].items.len() >= 2, "{refs:?}");
                assert!(refs.results[0].items.iter().all(|r| r.path == Path::new(file)), "{refs:?}");
                let rename: RenameSymbolRequest = serde_json::from_value(json!({
                    "target":target,"newName":"renamed_greeting","previewOnly":true
                })).unwrap();
                let plan = context.symbols.prepare_rename(rename, SymbolCancellation::new()).await.unwrap();
                assert_eq!(plan.server.component_id, server);
                assert!(plan.edit_count >= 2, "{plan:?}");
                assert!(plan.files.iter().all(|f| f.path == Path::new(file)), "{plan:?}");
                assert!(std::fs::read_to_string(project.join(file)).unwrap().contains("greeting"));
                let ts = std::fs::read_to_string(project.join("src/main.ts")).unwrap();
                assert!(ts.contains("rustCommand = \"greeting\""), "cross-language strings must remain unchanged");
                eprintln!("{language:?}: overview/file+workspace lookup/references/rename isolation passed");
            }
        }
        context.symbols.deactivate().await.unwrap();
    }).await.expect("mixed fixture exceeded 90-second runtime budget");
}
