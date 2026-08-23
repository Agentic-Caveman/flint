use super::{base_profile, child, component, controlled_path, requirements, server_identity, AdapterInputs, AdapterProfile};
use crate::LanguageKey;
use serde_json::json;

pub(super) fn profile(inputs: &AdapterInputs) -> Result<AdapterProfile, crate::SymbolError> {
    let server = component(inputs, "rust-analyzer", "2026-08-10.1", server_entrypoint(&inputs.target))?;
    let cargo = child(inputs, "cargo", "1.97.1")?;
    let rustc = child(inputs, "rustc", "1.97.1")?;
    let mut profile = base_profile(LanguageKey::Rust, inputs);
    profile.components = requirements(&[("rust-analyzer", "2026-08-10.1")]);
    profile.process.executable = server.entrypoint.clone();
    profile.server = server_identity(server);
    profile.initialization_options = json!({
        "cargo": {"buildScripts": {"enable": false}},
        "procMacro": {"enable": false},
        "checkOnSave": false,
        "updates": {"channel": null}
    });
    profile.server_configuration = json!([profile.initialization_options.clone()]);
    profile.markers = vec!["Cargo.toml".into()];
    profile.extensions = vec!["rs".into()];
    profile.filters = ["target", ".cargo/registry", ".cargo/git"].map(str::to_string).to_vec();
    profile.gaps.push("macro_expansion_unavailable".into());
    profile.gaps.push("build_configuration_specific".into());
    if let (Some(cargo), Some(rustc)) = (cargo, rustc) {
        profile.process.environment.insert("PATH".into(), controlled_path(&[cargo, rustc])?);
        profile.child_capabilities = vec!["cargo@1.97.1".into(), "rustc@1.97.1".into()];
    } else {
        profile.gaps.push("project_toolchain_missing".into());
    }
    Ok(profile)
}

fn server_entrypoint(target: &str) -> &'static str {
    if target == "windows-x86_64" { "rust-analyzer.exe" } else { "rust-analyzer" }
}
