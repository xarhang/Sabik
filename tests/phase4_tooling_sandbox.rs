use sabik::ai::fuzzer::run_type_directed_fuzzer;
use sabik::ai::mcp_server::handle_mcp_request;
use sabik::backend_py::formatter::format_pys_source;
use sabik::diagnostics::{format_sarif, CheckReport, Diagnostic, ErrorCode};
use sabik::lsp::server::{handle_lsp_message, path_to_uri, LspState};
use sabik::project::cache_db::{IncrementalCache, ModuleCacheRecord};
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sabik_p4t_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn sarif_and_incremental_cache_roundtrip() {
    let rep = CheckReport::new(
        "app.pys".to_string(),
        vec![Diagnostic::error(
            3,
            5,
            ErrorCode::E001,
            "Type mismatch",
            None,
        )],
    );
    let sarif_str = format_sarif(&[rep]);
    let v: serde_json::Value = serde_json::from_str(&sarif_str).expect("valid sarif json");
    assert_eq!(v["version"], json!("2.1.0"));
    assert_eq!(v["runs"][0]["tool"]["driver"]["name"], json!("sabik"));
    assert_eq!(v["runs"][0]["results"][0]["ruleId"], json!("E001"));
    assert_eq!(
        v["runs"][0]["results"][0]["locations"][0]["physicalLocation"]["region"]["startLine"],
        json!(3)
    );

    let mut cache = IncrementalCache::default();
    cache.modules.insert(
        "a.pys".to_string(),
        ModuleCacheRecord {
            source_sha256: "abc".into(),
            sig_sha256: "sig1".into(),
            body_sha256: "body1".into(),
            transitive_key: "tk1".into(),
            diagnostics: vec![],
        },
    );
    assert!(cache.signature_changed("a.pys", "sig2"));
    assert!(!cache.signature_changed("a.pys", "sig1"));
}

#[test]
fn cli_parallel_check_sarif_audit_and_migrate() {
    let dir = temp_dir("cli");
    std::fs::write(
        dir.join("mod_a.pys"),
        "def ok(x: int) -> int:\n    return x + 1\n",
    )
    .unwrap();
    std::fs::write(
        dir.join("mod_b.py"),
        "def legacy(a, b):\n    return open('x').read()\n",
    )
    .unwrap();

    let bin = env!("CARGO_BIN_EXE_sabik");

    // 1. Parallel directory check with SARIF output
    let check_out = Command::new(bin)
        .args(["check", &dir.to_string_lossy(), "--format", "sarif"])
        .output()
        .expect("run sabik check --format sarif");
    assert!(
        check_out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&check_out.stderr)
    );
    let sarif: serde_json::Value =
        serde_json::from_slice(&check_out.stdout).expect("sarif output json");
    assert_eq!(sarif["version"], json!("2.1.0"));

    // 2. Audit command detects fs_read in mod_b.py
    let audit_out = Command::new(bin)
        .args(["audit", &dir.to_string_lossy(), "--json"])
        .output()
        .expect("run sabik audit");
    assert!(audit_out.status.success());
    let audit_json: serde_json::Value =
        serde_json::from_slice(&audit_out.stdout).expect("audit json");
    assert!(audit_json["findings_count"].as_u64().unwrap_or(0) >= 1);
    assert!(audit_json["findings"]
        .as_array()
        .unwrap()
        .iter()
        .any(|f| f["capability"] == "fs_read"));

    // 3. Migrate preview suggests FixPatch annotations on untyped mod_b.py
    let mig_out = Command::new(bin)
        .args(["migrate", &dir.join("mod_b.py").to_string_lossy(), "--json"])
        .output()
        .expect("run sabik migrate");
    assert!(mig_out.status.success());
    let mig_json: serde_json::Value =
        serde_json::from_slice(&mig_out.stdout).expect("migrate json");
    assert!(
        mig_json["files"][0]["patches_suggested"]
            .as_u64()
            .unwrap_or(0)
            >= 2
    );

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn mcp_check_virtual_batch_resolves_cross_file_and_hints() {
    let resp = handle_mcp_request(&json!({
        "jsonrpc": "2.0",
        "id": 10,
        "method": "tools/call",
        "params": {
            "name": "sabik_check_virtual_batch",
            "arguments": {
                "strict": true,
                "files": [
                    {
                        "path": "models.pys",
                        "source": "interface Item:\n    price: float\n"
                    },
                    {
                        "path": "main.pys",
                        "source": "from models import Item\ndef calc(x: Item) -> float:\n    return x[\"price\"] * 2.0\n"
                    }
                ]
            }
        }
    }))
    .expect("mcp response");
    let text = resp["result"]["content"][0]["text"].as_str().unwrap();
    let payload: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(payload["status"], json!("ok"));
    assert_eq!(payload["files_checked"], json!(2));
}

#[test]
fn differential_fuzzer_checks_native_vs_cpython_parity() {
    let dir = temp_dir("diff_fuzz");
    let file = dir.join("pure_math.pys");
    std::fs::write(
        &file,
        r#"@pure
def safe_double(n: int) -> int:
    acc: int = 0
    for i in range(5):
        acc = acc + n + i
    return acc
"#,
    )
    .unwrap();
    let rep = run_type_directed_fuzzer(&file).expect("fuzz succeeds");
    assert_eq!(rep.functions_fuzzed, 1);
    assert!(rep.cases_executed >= 1);
    assert!(
        rep.failures.is_empty(),
        "unexpected fuzz failures: {:?}",
        rep.failures
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn lsp_rich_hover_document_symbols_signature_help_and_rename() {
    let dir = temp_dir("lsp_l5");
    let file = dir.join("app.pys");
    let src = r#"interface Order:
    total: float

def compute(order: Order, rate: float) -> float:
    """Compute final order total."""
    return order["total"] * rate

val: float = compute({"total": 10.0}, 1.5)
"#;
    std::fs::write(&file, src).unwrap();
    let uri = path_to_uri(&file);
    let mut state = LspState::default();

    let init = handle_lsp_message(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        &mut state,
    );
    let caps = &init[0]["result"]["capabilities"];
    assert_eq!(caps["documentSymbolProvider"], json!(true));
    assert!(caps["signatureHelpProvider"]["triggerCharacters"].is_array());
    assert_eq!(caps["renameProvider"]["prepareProvider"], json!(true));

    handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": { "uri": uri, "languageId": "sabik", "version": 1, "text": src }
            }
        }),
        &mut state,
    );

    // Rich hover on `Order` (line 0)
    let hover = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/hover",
            "params": { "textDocument": { "uri": uri }, "position": { "line": 0, "character": 11 } }
        }),
        &mut state,
    );
    let md = hover[0]["result"]["contents"]["value"].as_str().unwrap();
    assert!(md.contains("interface Order"), "hover: {md}");
    assert!(md.contains("total: float"), "hover: {md}");

    // Document symbols
    let syms = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/documentSymbol",
            "params": { "textDocument": { "uri": uri } }
        }),
        &mut state,
    );
    let arr = syms[0]["result"].as_array().unwrap();
    assert!(arr.iter().any(|s| s["name"] == "Order"));
    assert!(arr.iter().any(|s| s["name"] == "compute"));

    // Signature help on `compute(order, ` (line 7, right after comma)
    let sig = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/signatureHelp",
            "params": { "textDocument": { "uri": uri }, "position": { "line": 7, "character": 38 } }
        }),
        &mut state,
    );
    assert_eq!(sig[0]["result"]["activeParameter"], json!(1));
    assert!(sig[0]["result"]["signatures"][0]["label"]
        .as_str()
        .unwrap()
        .contains("compute("));

    // Rename `compute` -> `calc_total`
    let prep = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "textDocument/prepareRename",
            "params": { "textDocument": { "uri": uri }, "position": { "line": 3, "character": 6 } }
        }),
        &mut state,
    );
    assert_eq!(prep[0]["result"]["placeholder"], json!("compute"));

    let ren = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "textDocument/rename",
            "params": {
                "textDocument": { "uri": uri },
                "position": { "line": 3, "character": 6 },
                "newName": "calc_total"
            }
        }),
        &mut state,
    );
    let edits = ren[0]["result"]["changes"][&uri].as_array().unwrap();
    assert_eq!(edits.len(), 2, "expected 2 rename edits (def + call site)");

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn formatter_normalizes_spacing_indentation_and_is_idempotent() {
    let raw = "interface Point:\n\tx:float\n\ty:float\ndef add(a:int,b:int)->int:\n    s:str=\"x:y,z->w\"  # c:1,2\n    return a+b\n";
    let once = format_pys_source(raw);
    assert_eq!(
        once,
        format_pys_source(&once),
        "formatter must be idempotent"
    );
    assert!(once.contains("    x: float"));
    assert!(once.contains("def add(a: int, b: int) -> int:"));
    assert!(once.contains("\"x:y,z->w\""));
    assert!(once.contains("# c:1,2"));
    assert!(once.contains("    y: float\n\n\ndef add("));
}
