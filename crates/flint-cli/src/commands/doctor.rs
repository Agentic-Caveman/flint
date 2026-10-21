//! `flint doctor`: catalog, component-marker, capability, and evidence
//! health checks. Every check reports a typed row; any failure fails the
//! command without pretending partial health.

use crate::{command_failure, CommandFailure};
use flint_runtime::symbol_host::ComponentInstaller;
use serde_json::{json, Value};
use std::path::PathBuf;

pub async fn run(
    state_root: PathBuf,
    project: Option<PathBuf>,
    json_mode: bool,
) -> Result<i32, CommandFailure> {
    let workspace = project.clone().unwrap_or_else(|| PathBuf::from("."));
    let policy = crate::selected_policy(None, None, &workspace, &state_root, false)
        .map_err(|error| command_failure(crate::runtime_exit_code(Some(&error)), error.message))?;
    run_with_policy(state_root, project, json_mode, policy).await
}

pub async fn run_with_policy(
    state_root: PathBuf, project: Option<PathBuf>, json_mode: bool,
    policy: flint_runtime::HostPolicyConfig,
) -> Result<i32, CommandFailure> {
    let effective_policy = serde_json::to_value(&policy).map_err(|error| command_failure(70, error.to_string()))?;
    let mut checks: Vec<(String, bool, String)> = Vec::new();
    checks.push(("effective-policy".into(), true, effective_policy.to_string()));
    checks.push(("stronger-os-containment".into(), true,
        "not active; opaque capabilities retain Level D assurance".into()));

    // Capability registry parses (absent registry is healthy: nothing granted).
    let capabilities_path = state_root.join("capabilities-v1.json");
    checks.push((
        "capability-registry".into(),
        match std::fs::read(&capabilities_path) {
            Ok(bytes) => serde_json::from_slice::<Value>(&bytes).is_ok(),
            Err(_) => true,
        },
        capabilities_path.display().to_string(),
    ));

    // Evidence directory exists and is writable.
    let evidence_dir = state_root.join("evidence");
    let evidence_ok = std::fs::create_dir_all(&evidence_dir).is_ok()
        && std::fs::write(evidence_dir.join(".doctor-probe"), b"probe").is_ok();
    if evidence_ok {
        let _ = std::fs::remove_file(evidence_dir.join(".doctor-probe"));
    }
    checks.push(("evidence-writable".into(), evidence_ok, evidence_dir.display().to_string()));

    // Installed component markers re-verify file digests; drift is a failure.
    let installer = ComponentInstaller::new(&state_root);
    let components_root = state_root.join("symbols").join("components");
    let mut component_rows: Vec<Value> = Vec::new();
    if components_root.exists() {
        for component in std::fs::read_dir(&components_root).into_iter().flatten().flatten() {
            let component_id = component.file_name().to_string_lossy().to_string();
            for version in std::fs::read_dir(component.path()).into_iter().flatten().flatten() {
                let version_text = version.file_name().to_string_lossy().to_string();
                for target in std::fs::read_dir(version.path()).into_iter().flatten().flatten() {
                    let target_text = target.file_name().to_string_lossy().to_string();
                    let healthy = installer
                        .verify_installed(&component_id, &version_text, &target_text)
                        .is_ok();
                    component_rows.push(json!({
                        "component": component_id,
                        "version": version_text,
                        "target": target_text,
                        "healthy": healthy,
                    }));
                    checks.push((
                        format!("component:{component_id}:{version_text}:{target_text}"),
                        healthy,
                        target.path().display().to_string(),
                    ));
                }
            }
        }
    } else {
        checks.push((
            "components".into(),
            true,
            "no components installed".into(),
        ));
    }

    // Symbol plane availability for the requested project.
    let symbol_plane = if let Some(project) = &project {
        match crate::open_symbols_context_with_policy(project, state_root.clone(), false, None, policy).await {
            Ok(context) => {
                let available = context.symbols.describe().available;
                checks.push(("symbol-plane".into(), available, "describe".into()));
                true
            }
            Err(failure) => {
                checks.push(("symbol-plane".into(), false, failure.message.clone()));
                false
            }
        }
    } else {
        checks.push(("symbol-plane".into(), true, "no project requested".into()));
        true
    };

    let all_healthy = checks.iter().all(|(_, healthy, _)| *healthy) && symbol_plane;
    if json_mode {
        println!(
            "{}",
            json!({
                "ok": all_healthy,
                "checks": checks.iter().map(|(name, healthy, detail)| json!({
                    "name": name,
                    "healthy": healthy,
                    "detail": detail,
                })).collect::<Vec<_>>(),
                "components": component_rows,
                "policy": effective_policy,
                "strongerContainment": false,
            })
        );
    } else {
        for (name, healthy, detail) in &checks {
            println!("{:<5} {name} — {detail}", if *healthy { "ok" } else { "FAIL" });
        }
    }
    if all_healthy {
        Ok(0)
    } else {
        Err(command_failure(
            64,
            "one or more doctor checks failed; see the rows above",
        ))
    }
}
