use std::collections::BTreeMap;
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct RegistryEntry {
    pub executable: PathBuf,
    pub sha256: String,
    pub environment: BTreeMap<String, String>,
}

#[derive(Debug, Default)]
pub struct CapabilityRegistry {
    pub commands: BTreeMap<String, RegistryEntry>,
}
