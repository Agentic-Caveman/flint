use super::{base_profile, component, requirements, server_identity, AdapterInputs, AdapterProfile};
use crate::LanguageKey;
use serde_json::json;

pub(super) fn profile(inputs: &AdapterInputs) -> Result<AdapterProfile, crate::SymbolError> {
    let node = component(inputs, "node-runtime", "v24.19.0", node_entrypoint(&inputs.target))?;
    let pyright = component(inputs, "pyright", "1.1.411", "package/langserver.index.js")?;
    let mut profile = base_profile(LanguageKey::Python, inputs);
    profile.components = requirements(&[("node-runtime", "v24.19.0"), ("pyright", "1.1.411")]);
    profile.process.executable = node.entrypoint.clone();
    profile.server = server_identity(pyright);
    profile.process.args = vec![pyright.entrypoint.to_string_lossy().into_owned(), "--stdio".into()];
    profile.initialization_options = json!({"telemetry": false, "updateCheck": false});
    profile.server_configuration = json!([{
        "python": {"analysis": {"diagnosticMode": "openFilesOnly"}}
    }]);
    profile.markers = ["pyproject.toml", "pyrightconfig.json", "requirements*.txt", "setup.py"].map(str::to_string).to_vec();
    profile.extensions = ["py", "pyi"].map(str::to_string).to_vec();
    profile.filters = ["site-packages", ".venv", "venv"].map(str::to_string).to_vec();
    if !inputs.child_capabilities.contains_key("python") {
        profile.gaps.push("project_toolchain_missing".into());
    }
    Ok(profile)
}

fn node_entrypoint(target: &str) -> &'static str {
    if target == "windows-x86_64" { "node.exe" } else { "bin/node" }
}
