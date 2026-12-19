use sabik::ai::context_slicer::slice_symbol_context;
use sabik::ai::fuzzer::run_type_directed_fuzzer;
use sabik::ai::mcp_server::handle_mcp_request;
use sabik::ai::schema_gen::{synthesize_module_schemas, SchemaTarget};
use sabik::frontend::compile_source;
use sabik::runtime::sandbox::{execute_in_sandbox, SandboxPolicy};
use serde_json::json;
use std::path::Path;

#[test]
fn sandbox_blocks_fs_udp_unix_ctypes_and_env_without_poisoning_parent() {
    std::env::set_var("PYS_TEST_SECRET", "top-secret-key-999");

    let script = r#"
import os, socket

results = {}
# 1. Host secret env variable must be scrubbed
results["env_scrubbed"] = os.environ.get("PYS_TEST_SECRET") is None

# 2. Reading /etc/passwd must be blocked by Landlock kernel LSM
try:
    open("/etc/passwd").read()
    results["fs_blocked"] = False
except PermissionError:
    results["fs_blocked"] = True

# 3. Opening UDP socket must be blocked by Seccomp-BPF (closing Landlock UDP hole!)
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.close()
    results["udp_blocked"] = False
except PermissionError:
    results["udp_blocked"] = True

# 4. Opening UNIX socket must be blocked by Seccomp-BPF
try:
    u = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    u.close()
    results["unix_blocked"] = False
except PermissionError:
    results["unix_blocked"] = True

# 5. Importing ctypes must be blocked by sandbox audit hook
try:
    import ctypes
    results["ctypes_blocked"] = False
except PermissionError:
    results["ctypes_blocked"] = True

print("SANDBOX_RESULTS:", results)
assert all(results.values()), f"Sandbox hole detected: {results}"
"#;
    let tmp = std::env::temp_dir().join(format!("pys_sbx_test_{}.py", std::process::id()));
    std::fs::write(&tmp, script).unwrap();

    let out = execute_in_sandbox(&tmp, &[], &SandboxPolicy::default(), false).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(
        out.exit_code, 0,
        "Sandbox test failed!\nstdout: {}\nstderr: {}",
        out.stdout, out.stderr
    );
    assert!(out.stdout.contains("SANDBOX_RESULTS:"));

    // Crucial non-poisoning check: parent process MUST still be able to read /etc/passwd!
    assert!(
        std::fs::read_to_string("/etc/passwd").is_ok(),
        "Parent process was poisoned by child sandbox!"
    );
}

#[test]
fn context_slicer_works_on_both_pys_and_legacy_py() {
    let pys_path = Path::new("examples/valid.pys");
    let pys_src = std::fs::read_to_string(pys_path).unwrap();
    let pys_compiled = compile_source(pys_path, &pys_src, false);
    let slice = slice_symbol_context(
        pys_path,
        Some("format_user"),
        &pys_src,
        pys_compiled.hir.as_ref().unwrap(),
    );
    assert!(slice.target_source.contains("def format_user"));
    assert!(!slice.caller_blast_radius.is_empty());
    assert!(slice.estimated_token_savings_pct > 50);

    // Day-1 `.py` compatibility check
    let py_path = Path::new("examples/legacy.py");
    let py_src = std::fs::read_to_string(py_path).unwrap();
    let py_compiled = compile_source(py_path, &py_src, false);
    let py_slice = slice_symbol_context(
        py_path,
        Some("typed_hot_sum"),
        &py_src,
        py_compiled.hir.as_ref().unwrap(),
    );
    assert!(py_slice.target_source.contains("def typed_hot_sum"));
    assert!(!py_slice.caller_blast_radius.is_empty());
}

#[test]
fn schema_gen_emits_provider_strict_json_schemas() {
    let path = Path::new("examples/valid.pys");
    let src = std::fs::read_to_string(path).unwrap();
    let compiled = compile_source(path, &src, false);
    let hir = compiled.hir.unwrap();

    let openai = synthesize_module_schemas(&hir, SchemaTarget::OpenAi);
    assert_eq!(openai["target"], "openai");
    assert_eq!(openai["interfaces"]["User"]["additionalProperties"], false);
    assert_eq!(
        openai["interfaces"]["User"]["properties"]["name"]["description"],
        "User display name"
    );

    let gemini = synthesize_module_schemas(&hir, SchemaTarget::Gemini);
    assert_eq!(
        gemini["interfaces"]["User"]["properties"]["email"]["nullable"],
        true
    );

    let mcp = synthesize_module_schemas(&hir, SchemaTarget::Mcp);
    assert!(mcp["tools"].as_array().unwrap().len() >= 3);
}

#[test]
fn type_directed_fuzzer_catches_zero_division_edge_case() {
    let src = "def risky_div(a: int, b: int) -> float:\n    return a / b\n";
    let tmp = std::env::temp_dir().join(format!("pys_fuzz_div_{}.pys", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let rep = run_type_directed_fuzzer(&tmp).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(rep.functions_fuzzed, 1);
    assert!(rep.cases_executed >= 4);
    assert!(
        rep.failures
            .iter()
            .any(|f| f.error.contains("ZeroDivisionError")),
        "Expected fuzzer to catch ZeroDivisionError, got: {:?}",
        rep.failures
    );
}

#[test]
fn mcp_server_handles_initialize_check_virtual_and_sandbox_run() {
    let init =
        handle_mcp_request(&json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"})).unwrap();
    assert_eq!(init["result"]["serverInfo"]["name"], "sabik-mcp");

    let list =
        handle_mcp_request(&json!({"jsonrpc": "2.0", "id": 2, "method": "tools/list"})).unwrap();
    let tools = list["result"]["tools"].as_array().unwrap();
    assert_eq!(tools.len(), 6);
    assert!(tools
        .iter()
        .any(|t| t["name"] == "sabik_check_virtual_batch"));

    // Moat #4: Unified RAM `[Type + Effects + Perf Tier]` check in <5ms
    let vcheck = handle_mcp_request(&json!({
        "jsonrpc": "2.0",
        "id": 3,
        "method": "tools/call",
        "params": {
            "name": "sabik_check_virtual",
            "arguments": {
                "path": "virtual.pys",
                "source": "@pure\ndef kernel(n: int) -> int:\n    s = 0\n    for i in range(n):\n        s += i\n    return s\n"
            }
        }
    }))
    .unwrap();
    let text = vcheck["result"]["content"][0]["text"].as_str().unwrap();
    let parsed: serde_json::Value = serde_json::from_str(text).unwrap();
    assert_eq!(parsed["check"]["status"], "ok");
    assert_eq!(parsed["explain"]["functions"][0]["tier"], "native-scalar");

    // Sandbox execution via MCP does not poison parent
    let sbx = handle_mcp_request(&json!({
        "jsonrpc": "2.0",
        "id": 4,
        "method": "tools/call",
        "params": {
            "name": "sabik_sandbox_run",
            "arguments": {
                "path": "calc.pys",
                "source": "def sq(x: int) -> int:\n    return x * x\nprint(sq(9))\n"
            }
        }
    }))
    .unwrap();
    let stext = sbx["result"]["content"][0]["text"].as_str().unwrap();
    let sparsed: serde_json::Value = serde_json::from_str(stext).unwrap();
    assert_eq!(sparsed["exit_code"], 0);
    assert_eq!(sparsed["stdout"].as_str().unwrap().trim(), "81");
}
