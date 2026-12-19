use sabik::backend_py::formatter::format_pys_source;
use sabik::codegen::bundler::build_standalone;
use sabik::lsp::server::{handle_lsp_message, LspState};
use sabik::project::config::TargetCpu;
use serde_json::json;
use std::path::Path;
use std::process::Command;

#[test]
fn fmt_formats_and_preserves_pys_constructs() {
    let raw = "interface User:  \r\n    name: str\t\r\n\r\n\r\n\r\ndef hi(u: {name: str}) -> str:  \r\n    return f\"{u[\"name\"]}\"   \r\n";
    let fmt = format_pys_source(raw);
    assert!(!fmt.contains('\r'));
    assert!(fmt.contains("interface User:\n    name: str\n\n\ndef hi"));
    assert_eq!(format_pys_source(&fmt), fmt);
}

#[test]
fn build_standalone_produces_executable_portable_artifact() {
    let out_bin = std::env::temp_dir().join(format!("pys_built_app_{}", std::process::id()));
    let _ = std::fs::remove_file(&out_bin);
    let built = build_standalone(
        Path::new("examples/valid.pys"),
        &out_bin,
        TargetCpu::Portable,
    )
    .unwrap();
    assert!(built.is_file());

    // Verify true portability: NO hardcoded build-machine cache paths in built executable!
    let built_text = std::fs::read_to_string(&built).unwrap();
    assert!(
        !built_text.contains("/.sabik/cache/") && !built_text.contains("/.pys/cache/"),
        "Built artifact must embed .so bytes rather than hardcoding host cache paths"
    );
    assert!(built_text.contains("_pys_extract_so("));

    let run = Command::new(&built).output().unwrap();
    let _ = std::fs::remove_file(&built);
    assert!(
        run.status.success(),
        "Built executable failed: {}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(stdout.contains("Somsak (28)"));
    assert!(stdout.contains("sum_sq: 285"));
}

#[test]
fn lsp_server_publishes_diagnostics_and_hover_tier_info() {
    let mut state = LspState::default();
    let init = handle_lsp_message(
        &json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
        &mut state,
    );
    assert_eq!(init.len(), 1);
    assert_eq!(init[0]["result"]["serverInfo"]["name"], "sabik-lsp");

    let uri = "file:///tmp/lsp_demo.pys";
    let bad_src = "@pure\ndef f(x: int) -> int:\n    return \"oops\"\n";
    let pub_msgs = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": uri,
                    "languageId": "python",
                    "version": 1,
                    "text": bad_src
                }
            }
        }),
        &mut state,
    );
    assert_eq!(pub_msgs.len(), 1);
    assert_eq!(pub_msgs[0]["method"], "textDocument/publishDiagnostics");
    let diags = pub_msgs[0]["params"]["diagnostics"].as_array().unwrap();
    assert!(!diags.is_empty());
    assert_eq!(diags[0]["code"], "E001");

    // Hover on line 0 (`@pure\ndef f...` starts on line 0 -> 1-based line 1)
    let hover = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/hover",
            "params": {
                "textDocument": {"uri": uri},
                "position": {"line": 0, "character": 4}
            }
        }),
        &mut state,
    );
    assert_eq!(hover.len(), 1);
    let md = hover[0]["result"]["contents"]["value"]
        .as_str()
        .unwrap_or("");
    assert!(md.contains("def f"), "hover output: {}", md);
}

#[test]
fn lsp_incremental_sig_cache_rechecks_dependents_only_on_signature_change() {
    let mut state = LspState::default();
    let lib_uri = "file:///tmp/lsp_math_lib.pys";
    let app_uri = "file:///tmp/lsp_app_user.pys";

    // Open library and dependent app
    let _ = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": lib_uri,
                    "languageId": "python",
                    "version": 1,
                    "text": "def calc(x: int) -> int:\n    return x + 1\n"
                }
            }
        }),
        &mut state,
    );
    let _ = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": app_uri,
                    "languageId": "python",
                    "version": 1,
                    "text": "from lsp_math_lib import calc\ny: int = calc(5)\n"
                }
            }
        }),
        &mut state,
    );

    // 1. Body-only edit in `lsp_math_lib.pys` (`x + 1` -> `x + 2`): `sig_sha256` UNCHANGED -> only 1 publish (lib only!)
    let body_edit = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": {"uri": lib_uri, "version": 2},
                "contentChanges": [{"text": "def calc(x: int) -> int:\n    return x + 2\n"}]
            }
        }),
        &mut state,
    );
    assert_eq!(
        body_edit.len(),
        1,
        "Body-only edit should NOT re-publish dependent"
    );

    // 2. Signature edit in `lsp_math_lib.pys` (`-> int` -> `-> str`): `sig_sha256` CHANGED -> publishes BOTH lib and app!
    let sig_edit = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": {"uri": lib_uri, "version": 3},
                "contentChanges": [{"text": "def calc(x: int) -> str:\n    return str(x)\n"}]
            }
        }),
        &mut state,
    );
    assert_eq!(
        sig_edit.len(),
        2,
        "Signature edit MUST re-publish dependent open document"
    );
    assert!(sig_edit.iter().any(|m| m["params"]["uri"] == app_uri));
}
