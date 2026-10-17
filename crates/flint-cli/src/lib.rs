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
use flint_runtime::{ExecutionLimits, ExecutionRequest, LocalHost, LocalHostOptions};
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
    Version,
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
    open_symbols_context_with_event_tee(workspace_root, state_root, json_mode, None).await
}

/// Same as [`open_symbols_context`] with an extra runtime event receiver
/// (protocol servers attach their bridge here).
pub async fn open_symbols_context_with_event_tee(
    workspace_root: &Path,
    state_root: PathBuf,
    json_mode: bool,
    event_tee: Option<Arc<dyn flint_runtime::EventSink>>,
) -> Result<symbols_cli::SymbolsContext, CommandFailure> {
    let host = LocalHost::open_with_event_tee(
        LocalHostOptions {
            workspace_root: workspace_root.to_path_buf(),
            state_root: state_root.clone(),
            noninteractive: true,
        },
        event_tee,
    )
    .await
    .map_err(|error| {
        emit_flint_error(json_mode, &error);
        command_failure(runtime_exit_code(Some(&error)), error.message)
    })?;
    let canonical_root = workspace_root
        .canonicalize()
        .unwrap_or_else(|_| workspace_root.to_path_buf());
    let handle = host
        .runtime()
        .open_project(&canonical_root)
        .await
        .map_err(|error| command_failure(runtime_exit_code(Some(&error)), error.message))?;
    let broker = host.symbol_approval_control();
    Ok(symbols_cli::SymbolsContext {
        symbols: handle.symbols(),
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
    match cli.command {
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
            let host = LocalHost::open_contained(LocalHostOptions {
                workspace_root: cwd.clone(),
                state_root: state_root.clone(),
                noninteractive: true,
            })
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
            commands::serve::run(project, state_dir.unwrap_or_else(default_state_root)).await
        }
        Command::Mcp { project, state_dir } => {
            commands::mcp::run(project, state_dir.unwrap_or_else(default_state_root)).await
        }
        Command::Symbols { path, command } => {
            let workspace_root = path.unwrap_or_else(|| PathBuf::from("."));
            let context =
                open_symbols_context(&workspace_root, default_state_root(), cli.json).await?;
            symbols_cli::run(command, context).await
        }
        Command::Doctor { state_dir, project } => {
            commands::doctor::run(state_dir.unwrap_or_else(default_state_root), project, cli.json)
                .await
        }
    }
}
