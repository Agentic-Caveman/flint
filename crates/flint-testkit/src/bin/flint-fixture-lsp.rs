//! Deterministic stdio LSP fixture used by lifecycle tests.

use flint_symbols::framing::{decode_message, write_message, FramedReader};
use serde_json::{json, Value};
use std::collections::BTreeMap;

#[tokio::main]
async fn main() {
    let scenario = std::env::args().nth(1).unwrap_or_else(|| "normal".into());
    let mut reader = FramedReader::new(tokio::io::stdin());
    let mut writer = tokio::io::stdout();
    let mut documents = BTreeMap::<String, String>::new();
    while let Ok(Some(frame)) = reader.read_frame().await {
        let Ok(message) = decode_message(&frame) else { break };
        let method = message.get("method").and_then(Value::as_str).unwrap_or("");
        match method {
            "initialize" => {
                let capabilities = match scenario.as_str() {
                    "missing-capability" => json!({"positionEncoding": "utf-16"}),
                    "degraded" => json!({
                        "documentSymbolProvider": true,
                        "referencesProvider": true,
                        "renameProvider": {"prepareProvider": true},
                        "positionEncoding": "utf-16"
                    }),
                    _ => json!({
                        "documentSymbolProvider": true,
                        "workspaceSymbolProvider": true,
                        "referencesProvider": true,
                        "renameProvider": {"prepareProvider": true},
                        "positionEncoding": "utf-8"
                    }),
                };
                respond(&mut writer, &message, json!({"capabilities": capabilities})).await;
            }
            "textDocument/didOpen" | "textDocument/didChange" => {
                let uri = message["params"]["textDocument"]["uri"].as_str().unwrap_or("").to_string();
                let text = if method.ends_with("didOpen") {
                    message["params"]["textDocument"]["text"].as_str().unwrap_or("")
                } else {
                    message["params"]["contentChanges"][0]["text"].as_str().unwrap_or("")
                };
                documents.insert(uri, text.to_string());
            }
            "textDocument/didClose" => {
                if let Some(uri) = message["params"]["textDocument"]["uri"].as_str() {
                    documents.remove(uri);
                }
            }
            "fixture/ping" => respond(&mut writer, &message, json!("pong")).await,
            "fixture/documentState" => respond(&mut writer, &message, json!(documents)).await,
            "textDocument/documentSymbol" => {
                respond(&mut writer, &message, json!([{
                    "name": "fixture_main",
                    "kind": 12,
                    "range": {"start": {"line": 0, "character": 0}, "end": {"line": 0, "character": 20}},
                    "selectionRange": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 15}}
                }])).await
            }
            "workspace/symbol" => {
                if message["params"]["query"] == "slow" {
                    tokio::time::sleep(std::time::Duration::from_secs(5)).await;
                }
                respond(&mut writer, &message, json!([])).await
            }
            "textDocument/references" => respond(&mut writer, &message, json!([])).await,
            "textDocument/prepareRename" => {
                respond(
                    &mut writer,
                    &message,
                    json!({
                        "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 15}},
                        "placeholder": "fixture_main"
                    }),
                )
                .await
            }
            "textDocument/rename" => {
                let uri = message["params"]["textDocument"]["uri"]
                    .as_str()
                    .unwrap_or_default()
                    .to_string();
                let new_text = message["params"]["newName"].clone();
                let mut changes = serde_json::Map::new();
                changes.insert(
                    uri,
                    json!([{
                        "range": {"start": {"line": 0, "character": 3}, "end": {"line": 0, "character": 15}},
                        "newText": new_text
                    }]),
                );
                respond(
                    &mut writer,
                    &message,
                    json!({"changes": changes}),
                )
                .await
            }
            "fixture/delay" => {
                let millis = message["params"]["millis"].as_u64().unwrap_or(0);
                tokio::time::sleep(std::time::Duration::from_millis(millis)).await;
                respond(&mut writer, &message, Value::Null).await;
            }
            "fixture/crash" => std::process::exit(17),
            "shutdown" if scenario != "hung-shutdown" => {
                respond(&mut writer, &message, Value::Null).await
            }
            "shutdown" => tokio::time::sleep(std::time::Duration::from_secs(60)).await,
            "exit" => break,
            _ => {}
        }
    }
}

async fn respond(writer: &mut tokio::io::Stdout, request: &Value, result: Value) {
    let response = json!({"jsonrpc": "2.0", "id": request["id"], "result": result});
    let _ = write_message(writer, &response).await;
}
