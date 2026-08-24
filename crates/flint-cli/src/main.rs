use clap::{Parser, Subcommand};
use flint_core::{check, ErrorCode, FlintError};
use flint_runtime::{ExecutionLimits, ExecutionRequest, LocalHost, LocalHostOptions};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Parser)]
#[command(name = "flint", version)]
struct Cli {
    #[arg(long)]
    json: bool,
    #[command(subcommand)]
    command: Command,
}

#[derive(Subcommand)]
enum Command {
    Check {
        script: String,
    },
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
    Version,
}

#[tokio::main]
async fn main() {
    let cli = Cli::parse();
    let code = match execute(cli).await {
        Ok(code) => code,
        Err((code, message)) => {
            eprintln!("{message}");
            code
        }
    };
    std::process::exit(code);
}

async fn execute(cli: Cli) -> Result<i32, (i32, String)> {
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
                emit_error(cli.json, &error);
                Err((64, error.message))
            }
        },
        Command::Run {
            script,
            cwd,
            state_dir,
        } => {
            let state_root = state_dir.unwrap_or_else(default_state_root);
            let host = match LocalHost::open(LocalHostOptions {
                workspace_root: cwd.clone(),
                state_root: state_root.clone(),
                noninteractive: true,
            })
            .await {
                Ok(host) => host,
                Err(error) => {
                    emit_error(cli.json, &error);
                    return Err((runtime_exit_code(Some(&error)), error.message));
                }
            };
            let request = ExecutionRequest {
                script,
                cwd,
                state_root,
                environment: BTreeMap::new(),
                limits: ExecutionLimits::default(),
                correlation: BTreeMap::new(),
            };
            let result = match host.runtime().execute(request).await {
                Ok(result) => result,
                Err(error) => {
                    emit_error(cli.json, &error);
                    return Err((runtime_exit_code(Some(&error)), error.message));
                }
            };
            if cli.json {
                println!("{}", json!({"ok": true, "result": result}));
            } else {
                if !result.stdout.retained.is_empty() {
                    use std::io::Write;
                    let _ = std::io::stdout().write_all(&result.stdout.retained);
                }
                if !result.stderr.retained.is_empty() {
                    use std::io::Write;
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
            let state_root = state_dir.unwrap_or_else(default_state_root);
            // The protocol bridge receives every runtime event; the server
            // forwards only the symbol-plane subset to the client.
            let (bridge, events) = flint_protocol::symbol_event_channel();
            let host = match LocalHost::open_with_event_tee(
                LocalHostOptions {
                    workspace_root: project.clone(),
                    state_root,
                    noninteractive: true,
                },
                Some(bridge),
            )
            .await
            {
                Ok(host) => host,
                Err(error) => {
                    emit_error(cli.json, &error);
                    return Err((runtime_exit_code(Some(&error)), error.message));
                }
            };
            let handle = match host.runtime().open_project(&project).await {
                Ok(handle) => handle,
                Err(error) => {
                    emit_error(cli.json, &error);
                    return Err((runtime_exit_code(Some(&error)), error.message));
                }
            };
            let approvals: std::sync::Arc<dyn flint_symbols::SymbolApprovalControl> =
                host.symbol_approval_control();
            let bound_to = project
                .canonicalize()
                .map(|path| path.display().to_string())
                .unwrap_or_else(|_| project.display().to_string());
            eprintln!("flint serve: bound to {bound_to}");
            match flint_protocol::serve_stdio(handle.symbols(), approvals, events).await {
                Ok(()) => Ok(0),
                Err(flint_protocol::ServeError::ProtocolViolation(message)) => {
                    eprintln!("flint serve: protocol violation: {message}");
                    Err((65, message))
                }
                Err(flint_protocol::ServeError::Io(error)) => Err((70, error.to_string())),
            }
        }
    }
}

fn emit_error(json_mode: bool, error: &FlintError) {
    if json_mode {
        println!("{}", json!({"ok": false, "error": error}));
    }
}
fn runtime_exit_code(error: Option<&FlintError>) -> i32 {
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
fn default_state_root() -> PathBuf {
    directories::ProjectDirs::from("dev", "Flint", "Flint")
        .map(|paths| paths.data_local_dir().join("state"))
        .unwrap_or_else(|| std::env::temp_dir().join("flint"))
}
