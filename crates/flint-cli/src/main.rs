use clap::{Parser, Subcommand};
use flint_core::{check_profile, ErrorCode, FlintError, LanguageProfile};
use flint_runtime::{
    ExecutionLimits, ExecutionRequest, HostPolicyConfig, LocalHostOptions, PolicyProfile,
    ProductionHost,
};
use serde_json::json;
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Parser)]
#[command(name = "flint", version)]
struct Cli {
    #[arg(long)]
    json: bool,
    /// Trusted operator selection; never read from command text or project files.
    #[arg(long, global = true, value_parser = ["operator", "locked", "supervised", "headless", "trusted-workspace"])]
    policy_profile: Option<String>,
    /// Shell grammar, independent of the selected authorization policy.
    #[arg(long, global = true, default_value = LanguageProfile::default().name(), value_parser = ["foundation-1", "agent-shell-1"])]
    language_profile: String,
    #[arg(long, global = true)]
    policy_file: Option<PathBuf>,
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
    Policy {
        #[command(subcommand)]
        command: PolicyCommand,
    },
}

#[derive(Subcommand)]
enum PolicyCommand {
    Show,
}

// The CLI is the host: supply only the home-directory essentials explicitly.
// The reusable runtime must continue to use only its request environment.
fn shell_environment() -> BTreeMap<String, String> {
    let mut environment = BTreeMap::new();
    if let Ok(home) = std::env::var("HOME") {
        environment.insert("HOME".to_string(), home);
    }
    #[cfg(windows)]
    if let Ok(profile) = std::env::var("USERPROFILE") {
        if !profile.is_empty() {
            environment
                .entry("HOME".to_string())
                .or_insert_with(|| profile.clone());
        }
        environment.insert("USERPROFILE".to_string(), profile);
    }
    environment
}

fn selected_policy(
    profile: Option<&str>,
    file: Option<&Path>,
    workspace: &Path,
    state: &Path,
) -> Result<HostPolicyConfig, Box<FlintError>> {
    let profile = match profile.unwrap_or("operator") {
        "operator" => PolicyProfile::Operator,
        "locked" => PolicyProfile::Locked,
        "headless" => PolicyProfile::Headless,
        "trusted-workspace" => PolicyProfile::TrustedWorkspace,
        "supervised" => PolicyProfile::Supervised,
        other => {
            return Err(Box::new(FlintError::new(
                ErrorCode::PolicyDenied,
                format!("unknown policy profile: {other}"),
            )))
        }
    };
    HostPolicyConfig::load(profile, file, workspace, state).map_err(Box::new)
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
    let language = if cli.language_profile == "agent-shell-1" {
        LanguageProfile::AgentShell
    } else {
        LanguageProfile::Foundation
    };
    let profile = cli.policy_profile.as_deref();
    let policy_file = cli.policy_file.as_deref();
    match cli.command {
        Command::Policy {
            command: PolicyCommand::Show,
        } => {
            let cwd = std::env::current_dir().map_err(|error| (64, error.to_string()))?;
            let policy = selected_policy(profile, policy_file, &cwd, &default_state_root())
                .map_err(|error| {
                    emit_error(cli.json, &error);
                    (runtime_exit_code(Some(&error)), error.message)
                })?;
            if cli.json {
                println!("{}", json!({"ok": true, "policy": policy}));
            } else {
                println!(
                    "{}",
                    serde_json::to_string_pretty(&policy)
                        .map_err(|error| (70, error.to_string()))?
                );
            }
            Ok(0)
        }
        Command::Version => {
            if cli.json {
                println!(
                    "{}",
                    json!({"ok": true, "version": env!("CARGO_PKG_VERSION"), "languageProfile": language.name()})
                );
            } else {
                println!("flint {} ({})", env!("CARGO_PKG_VERSION"), language.name());
            }
            Ok(0)
        }
        Command::Check { script } => match check_profile(&script, language) {
            Ok(ast) => {
                if cli.json {
                    println!(
                        "{}",
                        json!({"ok": true, "check": {"languageProfile": language.name(), "ast": ast}})
                    );
                } else {
                    println!("valid {} script", language.name());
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
            let policy =
                selected_policy(profile, policy_file, &cwd, &state_root).map_err(|error| {
                    emit_error(cli.json, &error);
                    (runtime_exit_code(Some(&error)), error.message)
                })?;
            let host = match ProductionHost::open(
                LocalHostOptions {
                    workspace_root: cwd.clone(),
                    state_root: state_root.clone(),
                    noninteractive: true,
                },
                policy,
            )
            .await
            {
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
                environment: shell_environment(),
                limits: ExecutionLimits::default(),
                correlation: BTreeMap::new(),
            };
            let result = match host.runtime().execute_profile(request, language).await {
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
                println!(
                    "{}",
                    json!({"ok": true, "languageProfile": language.name(), "result": result})
                );
            } else {
                if !result.stdout.retained.is_empty() {
                    use std::io::Write;
                    let _ = std::io::stdout().write_all(&result.stdout.retained);
                }
                if !result.stderr.retained.is_empty() {
                    use std::io::Write;
                    let _ = std::io::stderr().write_all(&result.stderr.retained);
                }
                if let Some(error) = result.runtime_error.as_ref().filter(|error| {
                    error.shell_exit_code.is_none() || result.stderr.observed_bytes == 0
                }) {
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
