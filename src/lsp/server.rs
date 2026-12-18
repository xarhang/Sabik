use crate::diagnostics::Severity;
use crate::frontend::compile_source;
use crate::ir::explain::{build_explain_report, ExplainReport};
use crate::project::cache_db::sha256_hex;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read, Write};
use std::path::PathBuf;

#[derive(Debug, Clone)]
pub struct CachedDocument {
    pub source_sha256: String,
    pub sig_sha256: String,
    pub module_stem: String,
    pub imported_modules: HashSet<String>,
    pub diagnostics_notification: Value,
    pub explain: Option<ExplainReport>,
}

#[derive(Default)]
pub struct LspState {
    pub documents: HashMap<String, String>,
    pub cache: HashMap<String, CachedDocument>,
    pub shutdown_requested: bool,
}

fn uri_to_path(uri: &str) -> PathBuf {
    if let Some(stripped) = uri.strip_prefix("file://") {
        PathBuf::from(stripped)
    } else {
        PathBuf::from(uri)
    }
}

/// Handle a single LSP JSON-RPC 2.0 message with incremental `sig_sha256` workspace caching:
/// - Identical `source_sha256` skips re-compilation completely,
/// - Body-only edits (`sig_sha256` unchanged) only re-publish the edited document,
/// - Exported signature edits (`sig_sha256` changed) automatically re-check open dependent documents,
/// - `textDocument/hover` serves instantaneously from `CachedDocument.explain` with zero re-parsing.
pub fn handle_lsp_message(msg: &Value, state: &mut LspState) -> Vec<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => vec![json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "hoverProvider": true
                },
                "serverInfo": {
                    "name": "pystrict-lsp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        })],
        "shutdown" => {
            state.shutdown_requested = true;
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": Value::Null
            })]
        }
        "textDocument/didOpen" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let text = params["textDocument"]["text"]
                .as_str()
                .unwrap_or("")
                .to_string();
            state.documents.insert(uri.clone(), text.clone());
            update_document_incremental(&uri, &text, state)
        }
        "textDocument/didChange" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if let Some(changes) = params["contentChanges"].as_array() {
                if let Some(last) = changes.last() {
                    if let Some(text) = last["text"].as_str() {
                        state.documents.insert(uri.clone(), text.to_string());
                        return update_document_incremental(&uri, text, state);
                    }
                }
            }
            Vec::new()
        }
        "textDocument/didSave" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if let Some(text) = state.documents.get(&uri).cloned() {
                return update_document_incremental(&uri, &text, state);
            }
            Vec::new()
        }
        "textDocument/didClose" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            state.documents.remove(&uri);
            state.cache.remove(&uri);
            vec![json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": {
                    "uri": uri,
                    "diagnostics": []
                }
            })]
        }
        "textDocument/hover" => {
            let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
            let line_0 = params["position"]["line"].as_u64().unwrap_or(0) as usize;
            let target_line = line_0 + 1;
            let hover_text = state
                .cache
                .get(uri)
                .and_then(|cached| cached.explain.as_ref())
                .and_then(|explain| {
                    explain
                        .functions
                        .iter()
                        .find(|f| f.line == target_line)
                        .map(|f| {
                            format!(
                                "`def {}` — tier: `{:?}`, effects: `[{}]`",
                                f.name,
                                f.tier,
                                f.effects.join(", ")
                            )
                        })
                });
            let result = match hover_text {
                Some(md) => json!({ "contents": { "kind": "markdown", "value": md } }),
                None => Value::Null,
            };
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result
            })]
        }
        _ => Vec::new(),
    }
}

fn compile_and_cache(uri: &str, text: &str) -> CachedDocument {
    let path = uri_to_path(uri);
    let module_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let source_sha256 = sha256_hex(text.as_bytes());
    let compiled = compile_source(&path, text, false);

    let sig_sha256 = compiled
        .hir
        .as_ref()
        .map(|h| h.hashes.sig_sha256.clone())
        .unwrap_or_else(|| source_sha256.clone());

    let imported_modules: HashSet<String> = compiled
        .hir
        .as_ref()
        .map(|h| h.imports.iter().map(|i| i.module.clone()).collect())
        .unwrap_or_default();

    let explain = match (&compiled.hir, &compiled.effects, &compiled.analysis) {
        (Some(h), Some(e), Some(a)) => Some(build_explain_report(h, e, a)),
        _ => None,
    };

    let lsp_diags: Vec<Value> = compiled
        .diagnostics
        .iter()
        .map(|d| {
            let sev = match d.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
                Severity::Info => 3,
            };
            let start_line = d.line.saturating_sub(1);
            let start_col = d.column.saturating_sub(1);
            let end_line = d.end_line.unwrap_or(d.line).saturating_sub(1);
            let end_col = d.end_column.unwrap_or(d.column + 1).saturating_sub(1);
            json!({
                "range": {
                    "start": {"line": start_line, "character": start_col},
                    "end": {"line": end_line, "character": end_col}
                },
                "severity": sev,
                "code": d.code.as_str(),
                "source": "pystrict",
                "message": d.message
            })
        })
        .collect();

    let notif = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri,
            "diagnostics": lsp_diags
        }
    });

    CachedDocument {
        source_sha256,
        sig_sha256,
        module_stem,
        imported_modules,
        diagnostics_notification: notif,
        explain,
    }
}

fn update_document_incremental(uri: &str, text: &str, state: &mut LspState) -> Vec<Value> {
    let new_src_hash = sha256_hex(text.as_bytes());
    if let Some(prev) = state.cache.get(uri) {
        if prev.source_sha256 == new_src_hash {
            return vec![prev.diagnostics_notification.clone()];
        }
    }

    let prev_sig = state.cache.get(uri).map(|c| c.sig_sha256.clone());
    let cached = compile_and_cache(uri, text);
    let sig_changed = prev_sig
        .as_deref()
        .map(|old| old != cached.sig_sha256.as_str())
        .unwrap_or(false);
    let edited_stem = cached.module_stem.clone();
    let mut notifications = vec![cached.diagnostics_notification.clone()];
    state.cache.insert(uri.to_string(), cached);

    // Transitive workspace invalidation: re-check open dependents ONLY when `sig_sha256` changed!
    if sig_changed && !edited_stem.is_empty() {
        let dep_uris: Vec<String> = state
            .cache
            .iter()
            .filter(|(other_uri, doc)| {
                other_uri.as_str() != uri && doc.imported_modules.contains(&edited_stem)
            })
            .map(|(u, _)| u.clone())
            .collect();

        for dep_uri in dep_uris {
            if let Some(dep_text) = state.documents.get(&dep_uri).cloned() {
                let dep_cached = compile_and_cache(&dep_uri, &dep_text);
                notifications.push(dep_cached.diagnostics_notification.clone());
                state.cache.insert(dep_uri, dep_cached);
            }
        }
    }

    notifications
}

/// Run the Content-Length framed LSP server over stdin/stdout (`pys lsp`).
pub fn run_lsp_stdio_server() -> io::Result<()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    let mut state = LspState::default();

    loop {
        let mut content_len: usize = 0;
        let mut header_line = String::new();
        loop {
            header_line.clear();
            let n = reader.read_line(&mut header_line)?;
            if n == 0 {
                return Ok(());
            }
            let trimmed = header_line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(val) = trimmed.strip_prefix("Content-Length:") {
                content_len = val.trim().parse().unwrap_or(0);
            }
        }
        if content_len == 0 {
            continue;
        }
        let mut body = vec![0u8; content_len];
        reader.read_exact(&mut body)?;
        if let Ok(msg) = serde_json::from_slice::<Value>(&body) {
            if msg.get("method").and_then(|m| m.as_str()) == Some("exit") {
                return Ok(());
            }
            for outgoing in handle_lsp_message(&msg, &mut state) {
                let payload = serde_json::to_string(&outgoing).unwrap_or_default();
                write!(
                    stdout,
                    "Content-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                )?;
                stdout.flush()?;
            }
        }
    }
}
