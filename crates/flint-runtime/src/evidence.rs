use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::BTreeMap;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "camelCase")]
pub struct EvidenceEvent {
    pub execution_id: String,
    pub sequence: u64,
    pub kind: String,
    pub fields: BTreeMap<String, Value>,
}
