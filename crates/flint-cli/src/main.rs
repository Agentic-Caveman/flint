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
            let host = match LocalHost::open_contained(LocalHostOptions {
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
            // A script the parser or the language profile refuses never
            // dispatched, so it is a structural refusal of the request even
            // though the runtime reports it inside an authoritative result
            // envelope (that is what lets evidence describe it). Policy
            // denials stay successful envelopes with `outcome: denied`.
            if let Some(error) = result.runtime_error.as_ref() {
                if is_structural_refusal(error) {
                    emit_error(cli.json, error);
                    return Err((runtime_exit_code(Some(error)), error.message.clone()));
                }
            }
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
    }
}

fn emit_error(json_mode: bool, error: &FlintError) {
    if json_mode {
        println!("{}", json!({"ok": false, "error": error}));
    }
}
/// Whether a failure is a refusal of the script itself rather than an
/// outcome of running it. An unparseable script never dispatched a command,
/// so the CLI reports it as a request-level error instead of an execution
/// result. Construct refusals raised while running (`curl` redirects, DOS
/// aliases) are ordinary outcomes and stay successful envelopes.
fn is_structural_refusal(error: &FlintError) -> bool {
    matches!(error.code, ErrorCode::ParseError)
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
