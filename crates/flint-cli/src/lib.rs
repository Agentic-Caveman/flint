//! Flint standalone CLI library surface.
//!
//! Split only enough to keep dispatch readable and testable: the binary is a
//! thin wrapper over [`run`], and symbol commands execute against an
//! injectable [`symbols_cli::SymbolsContext`] so hosts and tests reuse the
//! exact same code paths as the shipped CLI.

pub mod commands;
pub mod symbols_cli;

use clap::{Parser, Subcommand};
use flint_core::{check, ErrorCode, FlintError};
use flint_runtime::{ExecutionLimits, ExecutionRequest, LocalHostOptions, ProductionHost, HostPolicyConfig, PolicyProfile};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

/// Root CLI definition.
#[derive(Parser, Debug)]
#[command(name = "flint", version)]
pub struct Cli {
    /// Emit machine-readable JSON for every command.
    #[arg(long)]
    pub json: bool,
    /// Trusted launcher/operator selection, never read from command text.
    #[arg(long, global = true, value_parser = ["operator", "locked", "supervised", "headless", "trusted-workspace"])]
    pub policy_profile: Option<String>,
    /// Explicit trusted TOML policy; invalid files fail closed.
    #[arg(long, global = true)]
    pub policy_file: Option<PathBuf>,
    #[command(subcommand)]
    pub command: Command,
}

#[derive(Subcommand, Debug)]
pub enum Command {
    Check { script: String },
    Run {
        script: String,
        #[arg(long)]
        cwd: PathBuf,
        #[arg(long = "state-dir")]
        state_dir: Option<PathBuf>,
    },
    /// Serve the versioned symbol protocol over stdio for one project.
    Serve {
        #[arg(long = "project")]
        project: PathBuf,
        #[arg(long = "state-dir")]
        state_dir: Option<PathBuf>,
    },
    /// Thin MCP stdio entrypoint (delegates to the flint-mcp adapter).
    Mcp {
        #[arg(long = "project")]
        project: PathBuf,
        #[arg(long = "state-dir")]
        state_dir: Option<PathBuf>,
    },
    /// Symbol Intelligence operator workflows (specification Section 22.3).
    Symbols {
        /// Project root; defaults to the current directory.
        path: Option<PathBuf>,
        #[arg(long = "state-dir")]
        state_dir: Option<PathBuf>,
        #[command(subcommand)]
        command: symbols_cli::SymbolsCommand,
    },
    /// Health checks across host state, components, and sessions.
    Doctor {
        #[arg(long = "state-dir")]
        state_dir: Option<PathBuf>,
        #[arg(long = "project")]
        project: Option<PathBuf>,
    },
    /// Inspect the selected production policy without executing a command.
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
    Version,
}

#[derive(Subcommand, Debug)]
pub enum PolicyCommand {
    Show,
}

/// Resolve trusted invocation options. Protocol services default to locked;
/// direct CLI uses operator even for JSON or closed stdin.
pub fn selected_policy(
    profile: Option<&str>, policy_file: Option<&Path>, workspace: &Path,
    state_root: &Path, governed: bool,
) -> Result<HostPolicyConfig, Box<FlintError>> {
    let profile = match profile.unwrap_or(if governed { "locked" } else { "operator" }) {
        "operator" => PolicyProfile::Operator,
        "locked" => PolicyProfile::Locked,
        "headless" => PolicyProfile::Headless,
        "trusted-workspace" => PolicyProfile::TrustedWorkspace,
        "supervised" => PolicyProfile::Supervised,
        other => return Err(Box::new(FlintError::new(ErrorCode::PolicyDenied, format!("unknown policy profile: {other}")))),
    };
    HostPolicyConfig::load(profile, policy_file, workspace, state_root).map_err(Box::new)
}

/// One shared failure shape for every command.
#[derive(Debug)]
pub struct CommandFailure {
    pub exit_code: i32,
    pub message: String,
}

pub fn command_failure(exit_code: i32, message: impl Into<String>) -> CommandFailure {
    CommandFailure {
        exit_code,
        message: message.into(),
    }
}

pub fn runtime_exit_code(error: Option<&FlintError>) -> i32 {
    match error.map(|e| &e.code) {
        Some(
            ErrorCode::PolicyDenied
            | ErrorCode::ApprovalRequired
            | ErrorCode::CapabilityRequired
            | ErrorCode::CapabilityUnknown
            | ErrorCode::NetworkDenied
            | ErrorCode::SecretEgressDenied,
        ) => 77,
        Some(ErrorCode::TimedOut | ErrorCode::Cancelled) => 124,
        Some(ErrorCode::InternalError | ErrorCode::CleanupFailed) => 70,
        Some(_) => 64,
        None => 70,
    }
}

pub fn emit_flint_error(json_mode: bool, error: &FlintError) {
    if json_mode {
        println!("{}", json!({"ok": false, "error": error}));
    }
}

pub fn default_state_root() -> PathBuf {
    directories::ProjectDirs::from("dev", "Flint", "Flint")
        .map(|paths| paths.data_local_dir().join("state"))
        .unwrap_or_else(|| std::env::temp_dir().join("flint"))
}

/// Open the local host for one project and return everything the symbol
/// workflows need. Shared by `flint symbols`, `flint serve`, tests, and any
/// embedding host that wants identical behavior.
pub async fn open_symbols_context(
    workspace_root: &Path,
    state_root: PathBuf,
    json_mode: bool,
) -> Result<symbols_cli::SymbolsContext, CommandFailure> {
    let policy = selected_policy(None, None, workspace_root, &state_root, false)
        .map_err(|error| command_failure(runtime_exit_code(Some(&error)), error.message))?;
    open_symbols_context_with_policy(workspace_root, state_root, json_mode, None, policy).await
}

/// Same as [`open_symbols_context`] with an extra runtime event receiver
/// (protocol servers attach their bridge here).
pub async fn open_symbols_context_with_event_tee(
    workspace_root: &Path,
    state_root: PathBuf,
    json_mode: bool,
    event_tee: Option<Arc<dyn flint_runtime::EventSink>>,
) -> Result<symbols_cli::SymbolsContext, CommandFailure> {
    let policy = selected_policy(None, None, workspace_root, &state_root, true)
        .map_err(|error| command_failure(runtime_exit_code(Some(&error)), error.message))?;
    open_symbols_context_with_policy(workspace_root, state_root, json_mode, event_tee, policy).await
}

/// Same selected production host as run. Embedding hosts use runtime injection.
pub async fn open_symbols_context_with_policy(
    workspace_root: &Path, state_root: PathBuf, json_mode: bool,
    event_tee: Option<Arc<dyn flint_runtime::EventSink>>, policy: HostPolicyConfig,
) -> Result<symbols_cli::SymbolsContext, CommandFailure> {
    let host = ProductionHost::open_with_event_tee(
        LocalHostOptions {
            workspace_root: workspace_root.to_path_buf(),
            state_root: state_root.clone(),
            noninteractive: true,
        },
        policy,
        event_tee,
    )
    .await
    .map_err(|error| {
        emit_flint_error(json_mode, &error);
        command_failure(runtime_exit_code(Some(&error)), error.message)
    })?;
    open_symbols_context_from_runtime(host.runtime(), workspace_root, state_root, json_mode).await
}

/// Reuse the trusted embedding host's configured runtime, including its exact
/// PolicyEngine and approval broker. This is host-service wiring, not a grant:
/// no operator defaults are consulted or substituted on this path.
/// `state_root` must be the state root supplied to that runtime by its host.
pub async fn open_symbols_context_from_runtime(
    runtime: &flint_runtime::FlintRuntime,
    workspace_root: &Path,
    state_root: PathBuf,
    json_mode: bool,
) -> Result<symbols_cli::SymbolsContext, CommandFailure> {
    let canonical_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let handle = runtime
        .open_project(&canonical_root)
        .await
        .map_err(|error| command_failure(runtime_exit_code(Some(&error)), error.message))?;
    let broker = runtime.symbol_approval_control().ok_or_else(||
        command_failure(64, "the host runtime has no symbol services"))?;
    Ok(symbols_cli::SymbolsContext {
        symbols: handle.symbols(),
        network_policy: runtime.policy_engine(),
        approvals: broker.clone(),
        broker,
        state_root,
        project_root: canonical_root,
        json: json_mode,
        confirm: Arc::new(symbols_cli::confirm_on_stdin),
    })
}

/// Execute parsed CLI input. Output goes to real stdout/stderr exactly once;
/// JSON mode shares the same underlying serialized types as human mode.
pub async fn run(cli: Cli) -> Result<i32, CommandFailure> {
    let profile = cli.policy_profile.as_deref();
    let policy_file = cli.policy_file.as_deref();
    match cli.command {
        Command::Policy { command: PolicyCommand::Show } => {
            let cwd = std::env::current_dir().map_err(|error| command_failure(64, error.to_string()))?;
            let policy = selected_policy(profile, policy_file, &cwd, &default_state_root(), false)
                .map_err(|error| {
                    emit_flint_error(cli.json, &error);
                    command_failure(runtime_exit_code(Some(&error)), error.message)
                })?;
            let policy = serde_json::to_value(&policy).map_err(|error| command_failure(70, error.to_string()))?;
            if cli.json { println!("{}", json!({"ok": true, "policy": policy})); }
            else { println!("{}", serde_json::to_string_pretty(&policy).unwrap()); }
            Ok(0)
        }
        Command::Version => {
            if cli.json {
                println!(
                    "{}",
                    json!({"ok": true, "version": env!("CARGO_PKG_VERSION"), "languageProfile": "foundation-1"})
                );
            } else {
                println!("flint {} (foundation-1)", env!("CARGO_PKG_VERSION"));
            }
            Ok(0)
        }
        Command::Check { script } => match check(&script) {
            Ok(ast) => {
                if cli.json {
                    println!(
                        "{}",
                        json!({"ok": true, "check": {"languageProfile": "foundation-1", "ast": ast}})
                    );
                } else {
                    println!("valid foundation-1 script");
                }
                Ok(0)
            }
            Err(error) => {
                emit_flint_error(cli.json, &error);
                Err(command_failure(64, error.message))
            }
        },
        Command::Run {
            script,
            cwd,
            state_dir,
        } => {
            let state_root = state_dir.unwrap_or_else(default_state_root);
            let policy = selected_policy(profile, policy_file, &cwd, &state_root, false)
                .map_err(|error| {
                    emit_flint_error(cli.json, &error);
                    command_failure(runtime_exit_code(Some(&error)), error.message)
                })?;
            let host = ProductionHost::open(LocalHostOptions {
                workspace_root: cwd.clone(),
                state_root: state_root.clone(),
                noninteractive: true,
            }, policy)
            .await
            .map_err(|error| {
                emit_flint_error(cli.json, &error);
                command_failure(runtime_exit_code(Some(&error)), error.message)
            })?;
            let request = ExecutionRequest {
                script,
                cwd,
                state_root,
                environment: BTreeMap::new(),
                limits: ExecutionLimits::default(),
                correlation: BTreeMap::new(),
            };
            let result = host.runtime().execute(request).await.map_err(|error| {
                emit_flint_error(cli.json, &error);
                command_failure(runtime_exit_code(Some(&error)), error.message)
            })?;
            if let Some(error) = result.runtime_error.as_ref() {
                if error.code == ErrorCode::ParseError {
                    emit_flint_error(cli.json, error);
                    return Err(command_failure(runtime_exit_code(Some(error)), error.message.clone()));
                }
            }
            if cli.json {
                println!("{}", json!({"ok": true, "result": result}));
            } else {
                use std::io::Write;
                if !result.stdout.retained.is_empty() {
                    let _ = std::io::stdout().write_all(&result.stdout.retained);
                }
                if !result.stderr.retained.is_empty() {
                    let _ = std::io::stderr().write_all(&result.stderr.retained);
                }
                if let Some(error) = &result.runtime_error {
                    eprintln!("{error}");
                }
            }
            Ok(result
                .shell_exit_code
                .unwrap_or_else(|| runtime_exit_code(result.runtime_error.as_ref())))
        }
        Command::Serve { project, state_dir } => {
            let state = state_dir.unwrap_or_else(default_state_root);
            let policy = selected_policy(profile, policy_file, &project, &state, true)
                .map_err(|error| command_failure(runtime_exit_code(Some(&error)), error.message))?;
            commands::serve::run_with_policy(project, state, policy).await
        }
        Command::Mcp { project, state_dir } => {
            let state = state_dir.unwrap_or_else(default_state_root);
            let policy = selected_policy(profile, policy_file, &project, &state, true)
                .map_err(|error| command_failure(runtime_exit_code(Some(&error)), error.message))?;
            commands::mcp::run_with_policy(project, state, policy).await
        }
        Command::Symbols { path, state_dir, command } => {
            #[cfg(feature = "release-tools")]
            let command = match command {
                symbols_cli::SymbolsCommand::Catalog { command: symbols_cli::CatalogCommand::Materialize { selection, output, active_install_root } } => {
                    if path.is_some() { return Err(command_failure(64, "catalog materialization takes no project path")); }
                    // Release engineering has its own reviewed-source closure; it
                    // is not a governed execution service. Never ignore a selected
                    // restricted configuration on this non-default developer tool.
                    if profile.unwrap_or("operator") != "operator" || policy_file.is_some() {
                        let error = FlintError::new(ErrorCode::PolicyDenied,
                            "release-tools materialization supports only explicit unmodified operator authority; selected restricted policy is unavailable for this developer tool");
                        emit_flint_error(cli.json, &error);
                        return Err(command_failure(77, error.message));
                    }
                    let report = flint_runtime::symbol_release::materialize_catalog(&selection, &output, &active_install_root).await
                        .map_err(|error| {
                            emit_flint_error(cli.json, &error);
                            command_failure(1, error.message)
                        })?;
                    let complete = report.catalog_complete;
                    if cli.json {
                        println!("{}", json!({"ok": complete, "materialization": report}));
                    } else {
                        for row in &report.rows {
                            println!("{} {} {}", row.component_id, row.target,
                                row.manifest_sha256.as_deref().unwrap_or("FAILED"));
                            if let Some(error) = &row.error { eprintln!("{} {}: {}", row.component_id, row.target, error.message); }
                        }
                        println!("catalog complete: {}; network delivery complete: {}", report.catalog_complete, report.network_delivery_complete);
                    }
                    return Ok(if complete { 0 } else { 1 });
                }
                command => command,
            };
            let workspace_root = path.unwrap_or_else(|| PathBuf::from("."));
            let state = state_dir.unwrap_or_else(default_state_root);
            let policy = selected_policy(profile, policy_file, &workspace_root, &state, false)
                .map_err(|error| {
                    emit_flint_error(cli.json, &error);
                    command_failure(runtime_exit_code(Some(&error)), error.message)
                })?;
            let context = open_symbols_context_with_policy(&workspace_root, state, cli.json, None, policy).await?;
            symbols_cli::run(command, context).await
        }
        Command::Doctor { state_dir, project } => {
            let state = state_dir.unwrap_or_else(default_state_root);
            let workspace = project.clone().unwrap_or_else(|| PathBuf::from("."));
            let policy = selected_policy(profile, policy_file, &workspace, &state, false)
                .map_err(|error| {
                    emit_flint_error(cli.json, &error);
                    command_failure(runtime_exit_code(Some(&error)), error.message)
                })?;
            commands::doctor::run_with_policy(state, project, cli.json, policy).await
        }
    }
}
