use super::{base_profile, child, component, controlled_path, requirements, server_identity, AdapterInputs, AdapterProfile};
use crate::LanguageKey;
use serde_json::json;

pub(super) fn profile(inputs: &AdapterInputs) -> Result<AdapterProfile, crate::SymbolError> {
    let server = component(inputs, "gopls", "v0.23.0", server_entrypoint(&inputs.target))?;
    let go = child(inputs, "go", "1.26.5")?;
    let mut profile = base_profile(LanguageKey::Go, inputs);
    profile.components = requirements(&[("gopls", "v0.23.0")]);
    profile.process.executable = server.entrypoint.clone();
    profile.server = server_identity(server);
    profile.process.environment.insert("GOTOOLCHAIN".into(), "local".into());
    profile.process.environment.insert("GOTELEMETRY".into(), "off".into());
    profile.process.environment.insert("GOPROXY".into(), "off".into());
    let (goos, goarch) = target_platform(&inputs.target);
    profile.process.environment.insert("GOOS".into(), goos.into());
    profile.process.environment.insert("GOARCH".into(), goarch.into());
    profile.initialization_options = json!({
        "telemetryPrompt": false,
        "directoryFilters": ["-vendor"],
        "buildFlags": [],
        "env": {"GOTOOLCHAIN": "local", "GOOS": goos, "GOARCH": goarch}
    });
    profile.server_configuration = json!([profile.initialization_options.clone()]);
    profile.markers = ["go.mod", "go.work"].map(str::to_string).to_vec();
    profile.extensions = vec!["go".into()];
    profile.filters = ["vendor", ".cache"].map(str::to_string).to_vec();
    profile.gaps.push("build_configuration_specific".into());
    if let Some(go) = go {
        profile.process.environment.insert("PATH".into(), controlled_path(&[go])?);
        profile.child_capabilities = vec!["go@1.26.5".into()];
    } else {
        profile.gaps.push("project_toolchain_missing".into());
    }
    Ok(profile)
}

fn server_entrypoint(target: &str) -> &'static str {
    if target == "windows-x86_64" { "gopls.exe" } else { "gopls" }
}

fn target_platform(target: &str) -> (&'static str, &'static str) {
    match target {
        "windows-x86_64" => ("windows", "amd64"),
        "linux-glibc-aarch64" => ("linux", "arm64"),
        _ => ("linux", "amd64"),
    }
}
