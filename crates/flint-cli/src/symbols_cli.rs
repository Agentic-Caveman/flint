//! Symbol Intelligence operator workflows from specification Section 22.3.
//!
//! Human output and `--json` share the same underlying serialized types.
//! Mutating commands use the same policy/approval boundary as the Rust API:
//! there is no `--yes`, no environment bypass, and no model-call approval.

use crate::CommandFailure;
use clap::Subcommand;
use flint_runtime::symbols::SymbolApprovalBroker;
use flint_symbols::{
    FindReferencesQuery, FindSymbolQuery, FindSymbolRequest, LanguageKey, MatchMode,
    OverviewQuery, OverviewRequest, RenameSymbolRequest,
    SymbolApprovalControl, SymbolCancellation, SymbolError, SymbolErrorCode, SymbolTarget,
};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Everything a symbol command needs to execute.
pub struct SymbolsContext {
    pub symbols: flint_runtime::symbols::ProjectSymbols,
    /// The same policy instance used by the host runtime; download is never a grant bypass.
    pub network_policy: Arc<dyn flint_runtime::host::PolicyEngine>,
    /// Requester view used by the engine; the CLI never approves through it.
    pub approvals: Arc<SymbolApprovalBroker>,
    /// Host control plane used only after an explicit operator confirmation.
    pub broker: Arc<SymbolApprovalBroker>,
    pub state_root: PathBuf,
    pub project_root: PathBuf,
    pub json: bool,
    /// Operator confirmation for apply-rename. Tests inject this; the
    /// default reads a yes/no answer from stdin.
    pub confirm: Arc<dyn Fn(&flint_symbols::WorkspaceEditPlan) -> bool + Send + Sync>,
}

#[derive(Subcommand, Debug)]
pub enum SymbolsCommand {
    #[cfg(feature = "release-tools")]
    #[command(hide = true)]
    Catalog {
        #[command(subcommand)]
        command: CatalogCommand,
    },
    Describe,
    Detect,
    Status,
    Enable {
        #[arg(long = "language")]
        language: Vec<String>,
    },
    Disable,
    Overview { file: PathBuf },
    Find {
        name_path: String,
        #[arg(long)]
        path: Option<PathBuf>,
    },
    References { target: String },
    Rename {
        target: String,
        new_name: String,
        #[arg(long)]
        preview: bool,
    },
    Install {
        language: String,
        #[arg(long = "catalog-dir")]
        catalog_dir: Option<PathBuf>,
        #[arg(long = "source-cache")]
        source_cache: Vec<PathBuf>,
        /// Fetch pinned HTTPS components; use embedded release manifests unless --catalog-dir is explicit.
        #[arg(long, conflicts_with = "source_cache")]
        download: bool,
    },
    Repair {
        language: String,
        #[arg(long = "catalog-dir")]
        catalog_dir: Option<PathBuf>,
        #[arg(long = "source-cache")]
        source_cache: Vec<PathBuf>,
        /// Fetch pinned HTTPS components; use embedded release manifests unless --catalog-dir is explicit.
        #[arg(long, conflicts_with = "source_cache")]
        download: bool,
    },
    Uninstall {
        language: String,
        #[arg(long)]
        version: Option<String>,
    },
}

#[cfg(feature = "release-tools")]
#[derive(Subcommand, Debug)]
pub enum CatalogCommand {
    Materialize {
        #[arg(long)]
        selection: PathBuf,
        #[arg(long)]
        output: PathBuf,
        #[arg(long = "active-install-root")]
        active_install_root: PathBuf,
    },
}

/// What a symbol command produced: typed payload (JSON mode), human text,
/// and a process exit code.
pub struct SymbolsOutcome {
    pub exit_code: i32,
    pub payload: Option<Value>,
    pub human: String,
}

impl SymbolsOutcome {
    fn ok(payload: Value, human: impl Into<String>) -> Self {
        Self {
            exit_code: 0,
            payload: Some(payload),
            human: human.into(),
        }
    }

    fn failure(code: &str, message: impl std::fmt::Display, exit_code: i32) -> Self {
        Self {
            exit_code,
            payload: Some(json!({"ok": false, "error": {"code": code, "message": message.to_string()}})),
            human: format!("error [{code}]: {message}"),
        }
    }
}

/// Execute one symbol command and return its typed outcome without
/// printing. Tests assert on this; [`run`] adds the printing layer.
pub async fn run_outcome(
    command: SymbolsCommand,
    context: SymbolsContext,
) -> Result<SymbolsOutcome, CommandFailure> {
    let outcome = match command {
        #[cfg(feature = "release-tools")]
        SymbolsCommand::Catalog { .. } => return Err(crate::command_failure(64, "catalog commands require the operator release entrypoint")),
        SymbolsCommand::Describe => describe(&context).await,
        SymbolsCommand::Detect => detect(&context).await,
        SymbolsCommand::Status => status(&context).await,
        SymbolsCommand::Enable { language } => enable(&context, language).await,
        SymbolsCommand::Disable => disable(&context).await,
        SymbolsCommand::Overview { file } => overview(&context, file).await,
        SymbolsCommand::Find { name_path, path } => find(&context, name_path, path).await,
        SymbolsCommand::References { target } => references(&context, target).await,
        SymbolsCommand::Rename {
            target,
            new_name,
            preview,
        } => rename(&context, target, new_name, preview).await,
        SymbolsCommand::Install {
            language,
            catalog_dir,
            source_cache,
            download,
        } => {
            install_or_repair(&context, &language, catalog_dir.as_deref(), &source_cache, false, download).await
        }
        SymbolsCommand::Repair {
            language,
            catalog_dir,
            source_cache,
            download,
        } => {
            install_or_repair(&context, &language, catalog_dir.as_deref(), &source_cache, true, download).await
        }
        SymbolsCommand::Uninstall { language, version } => {
            uninstall(&context, &language, version)
        }
    };
    outcome
}

pub async fn run(command: SymbolsCommand, context: SymbolsContext) -> Result<i32, CommandFailure> {
    let json = context.json;
    let outcome = run_outcome(command, context).await?;
    if let Some(payload) = &outcome.payload {
        if json {
            println!("{payload}");
        } else if !outcome.human.is_empty() {
            println!("{}", outcome.human);
        }
    }
    Ok(outcome.exit_code)
}

fn language_from_str(raw: &str) -> Result<LanguageKey, SymbolsOutcome> {
    match raw.to_ascii_lowercase().as_str() {
        "typescript" | "ts" | "javascript" | "js" => Ok(LanguageKey::TypeScript),
        "python" | "py" => Ok(LanguageKey::Python),
        "rust" | "rs" => Ok(LanguageKey::Rust),
        "go" | "golang" => Ok(LanguageKey::Go),
        other => Err(SymbolsOutcome::failure(
            "symbol_language_not_supported",
            format!("unsupported language: {other}"),
            64,
        )),
    }
}

async fn describe(context: &SymbolsContext) -> Result<SymbolsOutcome, CommandFailure> {
    let description = context.symbols.describe();
    Ok(SymbolsOutcome::ok(
        json!({"ok": true, "describe": description}),
        format!(
            "symbols available: {}\nsupported languages: {:?}",
            description.available, description.supported_languages
        ),
    ))
}

async fn detect(context: &SymbolsContext) -> Result<SymbolsOutcome, CommandFailure> {
    match context.symbols.detect().await {
        Ok(result) => Ok(SymbolsOutcome::ok(
            json!({"ok": true, "detect": result}),
            format!(
                "detected candidates: {:?}; complete: {}",
                result
                    .candidates
                    .iter()
                    .map(|candidate| candidate.language)
                    .collect::<Vec<_>>(),
                result.complete
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn status(context: &SymbolsContext) -> Result<SymbolsOutcome, CommandFailure> {
    match context.symbols.status().await {
        Ok(status) => Ok(SymbolsOutcome::ok(
            json!({"ok": true, "status": status}),
            format!(
                "enabled: {}; selected languages: {:?}",
                status.enabled, status.selected_languages
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn enable(
    context: &SymbolsContext,
    languages: Vec<String>,
) -> Result<SymbolsOutcome, CommandFailure> {
    let mut parsed = Vec::new();
    for raw in &languages {
        match language_from_str(raw) {
            Ok(key) => parsed.push(key),
            Err(outcome) => return Ok(outcome),
        }
    }
    // Activation is the deliberate operator action; the host stores
    // enablement only after it succeeds.
    match context.symbols.activate(parsed).await {
        Ok(status) => Ok(SymbolsOutcome::ok(
            json!({"ok": true, "enabled": true, "status": status}),
            format!(
                "symbols enabled; selected languages: {:?}",
                status.selected_languages
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn disable(context: &SymbolsContext) -> Result<SymbolsOutcome, CommandFailure> {
    match context.symbols.deactivate().await {
        Ok(status) => Ok(SymbolsOutcome::ok(
            json!({"ok": true, "enabled": false, "status": status}),
            "symbols disabled".to_string(),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn overview(context: &SymbolsContext, file: PathBuf) -> Result<SymbolsOutcome, CommandFailure> {
    let relative = relative_to_project(context, &file);
    let request = OverviewRequest {
        queries: vec![OverviewQuery {
            path: relative,
            depth: 1,
            kinds: None,
            limit: 100,
            cursor: None,
        }],
    };
    match context
        .symbols
        .overview(request, SymbolCancellation::new())
        .await
    {
        Ok(batch) => Ok(SymbolsOutcome::ok(
            json!({"overview": batch}),
            format!(
                "status: {:?}; symbols returned in first query: {}",
                batch.status,
                batch.results.first().map(|result| result.items.len()).unwrap_or(0)
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn find(
    context: &SymbolsContext,
    name_path: String,
    path: Option<PathBuf>,
) -> Result<SymbolsOutcome, CommandFailure> {
    let request = FindSymbolRequest {
        queries: vec![FindSymbolQuery {
            name_path,
            path: path.map(|path| relative_to_project(context, &path)),
            match_mode: MatchMode::Exact,
            depth: 1,
            include_body: false,
            kinds: None,
            limit: 50,
            cursor: None,
        }],
    };
    match context.symbols.find(request, SymbolCancellation::new()).await {
        Ok(batch) => Ok(SymbolsOutcome::ok(
            json!({"find": batch}),
            format!(
                "status: {:?}; matches: {}",
                batch.status,
                batch.results.first().map(|result| result.items.len()).unwrap_or(0)
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn references(context: &SymbolsContext, target: String) -> Result<SymbolsOutcome, CommandFailure> {
    let parsed = match parse_target(context, &target) {
        Ok(target) => target,
        Err(outcome) => return Ok(outcome),
    };
    let request = flint_symbols::FindReferencesRequest {
        queries: vec![FindReferencesQuery {
            target: parsed,
            include_declaration: true,
            scope_path: None,
            context_lines: 2,
            limit: 100,
            cursor: None,
        }],
    };
    match context
        .symbols
        .references(request, SymbolCancellation::new())
        .await
    {
        Ok(batch) => Ok(SymbolsOutcome::ok(
            json!({"references": batch}),
            format!(
                "status: {:?}; references: {}",
                batch.status,
                batch.results.first().map(|result| result.items.len()).unwrap_or(0)
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn rename(
    context: &SymbolsContext,
    target: String,
    new_name: String,
    preview: bool,
) -> Result<SymbolsOutcome, CommandFailure> {
    let parsed_target = match parse_target(context, &target) {
        Ok(target) => target,
        Err(outcome) => return Ok(outcome),
    };
    let request = RenameSymbolRequest {
        target: parsed_target,
        new_name: new_name.clone(),
        preview_only: preview,
    };
    if let Err(error) = request.validate() {
        return Ok(typed_error_outcome(&error));
    }
    // Preparation never mutates anything.
    let plan = match context
        .symbols
        .prepare_rename(request, SymbolCancellation::new())
        .await
    {
        Ok(plan) => plan,
        Err(error) => return Ok(typed_error_outcome(&error)),
    };

    if preview {
        // Preview serializes complete effects and requests no authority.
        return Ok(SymbolsOutcome::ok(
            json!({
                "ok": true,
                "preview": true,
                "plan": plan,
                "applied": false,
            }),
            format!(
                "preview only; plan {} would touch {} file(s) with {} edit(s); nothing applied",
                plan.plan_id,
                plan.files.len(),
                plan.edit_count
            ),
        ));
    }

    // Non-interactive JSON mode returns the complete prepared scope and the
    // approval requirement; there is no bypass of any kind.
    if context.json {
        return Ok(SymbolsOutcome::ok(
            json!({
                "ok": true,
                "approvalRequired": true,
                "plan": plan,
                "applied": false,
            }),
            format!(
                "rename prepared; operator approval required before apply (plan {})",
                plan.plan_id
            ),
        ));
    }

    // Interactive mode confirms outside the runtime, then mints authority
    // for exactly this one apply call.
    if !(context.confirm)(&plan) {
        return Ok(SymbolsOutcome::failure(
            "symbol_rename_denied",
            "operator declined the rename; nothing was applied",
            64,
        ));
    }
    let broker = Arc::clone(&context.broker);
    let plan_id = plan.plan_id.clone();
    let responder = tokio::spawn(async move {
        for _ in 0..600 {
            for request in broker.pending().await {
                if request.plan_id == plan_id {
                    let _ = broker.respond(&request.approval_id, true).await;
                    return;
                }
            }
            tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        }
    });
    let applied = context.symbols.apply_rename(&plan.plan_id).await;
    responder.abort();
    match applied {
        Ok(commit) => Ok(SymbolsOutcome::ok(
            json!({"ok": true, "applied": true, "commit": commit}),
            format!(
                "rename committed at epoch {}",
                commit.mutation_epoch
            ),
        )),
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

async fn install_or_repair(
    context: &SymbolsContext,
    language: &str,
    catalog_dir: Option<&Path>,
    source_cache: &[PathBuf],
    repair: bool,
    download: bool,
) -> Result<SymbolsOutcome, CommandFailure> {
    let key = match language_from_str(language) {
        Ok(key) => key,
        Err(outcome) => return Ok(outcome),
    };
    // Managed dependency mutation and network access are separate existing
    // host effects. Explicit CLI invocation is not a policy grant.
    let authority = context.network_policy.evaluate(flint_runtime::AuthorizationRequest::FileWrite {
        execution_id: "symbol-component-supply".into(),
        path: context.state_root.join("symbols"),
    }).await;
    match authority {
        Ok(flint_runtime::PolicyDecision::Allow) => {}
        Ok(flint_runtime::PolicyDecision::Deny { code, reason, .. }) => {
            return Ok(typed_error_outcome(&SymbolError::new(
                SymbolErrorCode::ComponentInstallFailed, format!("{code:?}: {reason}"),
            ).with_steer(flint_symbols::SymbolSteerKind::AskOperator)));
        }
        Err(error) => return Ok(typed_error_outcome(&SymbolError::new(
            SymbolErrorCode::InternalError, error.message,
        ))),
    }
    // Install and repair cover the language dependency closure
    // (runtime/toolchain, language dependencies, then the server) through
    // the existing verified installer; repair swaps atomically with no
    // uninstall window.
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|duration| u64::try_from(duration.as_millis()).unwrap_or(u64::MAX))
        .unwrap_or(0);
    let result = if download {
        if !source_cache.is_empty() {
            return Ok(typed_error_outcome(&SymbolError::new(
                SymbolErrorCode::RequestInvalid, "--download cannot be combined with --source-cache",
            )));
        }
        if let Some(root) = catalog_dir {
            flint_runtime::symbol_supply::supply_language_https(
                &context.state_root, key, root, context.network_policy.as_ref(), now, repair,
            ).await
        } else {
            flint_runtime::symbol_supply::supply_language_release_https(
                &context.state_root, key, context.network_policy.as_ref(), now, repair,
            ).await
        }
    } else if repair {
        flint_runtime::symbol_supply::repair_language(
            &context.state_root,
            key,
            catalog_dir,
            source_cache,
            now,
        )
        .await
    } else {
        flint_runtime::symbol_supply::install_language(
            &context.state_root,
            key,
            catalog_dir,
            source_cache,
            now,
        )
        .await
    };
    match result {
        Ok(markers) => {
            let summary = markers
                .iter()
                .map(|marker| {
                    format!(
                        "{} {} ({})",
                        marker.component_id, marker.server_version, marker.target
                    )
                })
                .collect::<Vec<_>>()
                .join(", ");
            Ok(SymbolsOutcome::ok(
                json!({
                    "ok": true,
                    "components": markers
                        .iter()
                        .map(|marker| {
                            json!({
                                "component": marker.component_id,
                                "version": marker.server_version,
                                "target": marker.target,
                            })
                        })
                        .collect::<Vec<_>>(),
                }),
                format!("verified and activated: {summary}"),
            ))
        }
        Err(error) => Ok(typed_error_outcome(&error)),
    }
}

fn uninstall(
    context: &SymbolsContext,
    language: &str,
    version: Option<String>,
) -> Result<SymbolsOutcome, CommandFailure> {
    let component_id = match component_for_language(language) {
        Some(component_id) => component_id.to_string(),
        None => return Ok(SymbolsOutcome::failure(
            "symbol_language_not_supported",
            format!("unsupported language: {language}"),
            64,
        )),
    };
    let components_root = context
        .state_root
        .join("symbols")
        .join("components")
        .join(&component_id);
    if !components_root.exists() {
        return Ok(SymbolsOutcome::failure(
            "symbol_component_missing",
            format!("{component_id} is not installed"),
            64,
        ));
    }
    let installer = flint_runtime::symbol_host::ComponentInstaller::new(&context.state_root);
    let mut removed = Vec::new();
    let entries = match std::fs::read_dir(&components_root) {
        Ok(entries) => entries,
        Err(error) => {
            return Ok(SymbolsOutcome::failure(
                "symbol_internal_error",
                error.to_string(),
                70,
            ))
        }
    };
    for entry in entries.flatten() {
        let found_version = entry.file_name().to_string_lossy().to_string();
        if let Some(wanted) = &version {
            if wanted != &found_version {
                continue;
            }
        }
        let targets = match std::fs::read_dir(entry.path()) {
            Ok(targets) => targets,
            Err(_) => continue,
        };
        for target_entry in targets.flatten() {
            let target = target_entry.file_name().to_string_lossy().to_string();
            // A live session holds the component; removal is refused rather
            // than forced. The CLI has no session registry here, so removal
            // is allowed only when nothing is running under this process.
            match installer.uninstall(&component_id, &found_version, &target, false) {
                Ok(()) => removed.push(format!("{component_id}/{found_version}/{target}")),
                Err(error) => {
                    return Ok(SymbolsOutcome::failure(
                        "symbol_operation_unsupported",
                        format!("removal failed: {error}"),
                        64,
                    ))
                }
            }
        }
    }
    Ok(SymbolsOutcome::ok(
        json!({"ok": true, "removed": removed}),
        format!("removed: {removed:?}"),
    ))
}

fn component_for_language(language: &str) -> Option<&'static str> {
    match language.to_ascii_lowercase().as_str() {
        "typescript" | "ts" | "javascript" | "js" => Some("typescript-language-server"),
        "python" | "py" => Some("pyright"),
        "rust" | "rs" => Some("rust-analyzer"),
        "go" | "golang" => Some("gopls"),
        _ => None,
    }
}

fn typed_error_outcome(error: &SymbolError) -> SymbolsOutcome {
    let code = serde_json::to_value(error.code)
        .ok()
        .and_then(|value| value.as_str().map(str::to_string))
        .unwrap_or_else(|| "symbol_internal_error".into());
    let exit_code = match error.code {
        SymbolErrorCode::ToolsDisabled
        | SymbolErrorCode::LanguageNotSelected
        | SymbolErrorCode::ComponentMissing => 64,
        _ => 64,
    };
    let mut outcome = SymbolsOutcome::failure(&code, error.message.clone(), exit_code);
    outcome.payload = Some(json!({"ok": false, "error": error}));
    outcome
}

fn relative_to_project(context: &SymbolsContext, path: &Path) -> PathBuf {
    path.strip_prefix(&context.project_root)
        .map(PathBuf::from)
        .unwrap_or_else(|_| path.to_path_buf())
}

/// Parse `<path>:<line>:<column>` (colons parsed from the right so Windows
/// drive letters survive).
pub fn parse_target(context: &SymbolsContext, spec: &str) -> Result<SymbolTarget, SymbolsOutcome> {
    let invalid = || {
        SymbolsOutcome::failure(
            "symbol_position_invalid",
            format!("target must be <path>:<line>:<column>; got {spec:?}"),
            64,
        )
    };
    let mut parts = spec.rsplitn(3, ':' );
    let column = parts
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(invalid)?;
    let line = parts
        .next()
        .and_then(|value| value.parse::<u32>().ok())
        .ok_or_else(invalid)?;
    let path_text = parts.next().ok_or_else(invalid)?;
    if column == 0 || line == 0 {
        return Err(invalid());
    }
    let path = relative_to_project(context, &PathBuf::from(path_text));
    Ok(SymbolTarget::Position {
        path,
        line,
        column,
    })
}

/// Default interactive confirmation: read one line from stdin.
pub fn confirm_on_stdin(plan: &flint_symbols::WorkspaceEditPlan) -> bool {
    use std::io::Write;
    print!(
        "Apply rename to {} across {} file(s)? [y/N] ",
        plan.new_name,
        plan.files.len()
    );
    let _ = std::io::stdout().flush();
    let mut answer = String::new();
    if std::io::stdin().read_line(&mut answer).is_err() {
        return false;
    }
    matches!(answer.trim(), "y" | "Y" | "yes" | "Yes")
}
