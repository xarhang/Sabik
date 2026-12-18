use pystrict::ai::mcp_server::handle_mcp_request;
use pystrict::lsp::server::{handle_lsp_message, LspState};
use pystrict::runtime::executor::execute_file;
use pystrict::runtime::sandbox::{execute_in_sandbox, SandboxPolicy};
use serde_json::json;
use std::process::Command;

fn pys_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pys")
}

#[test]
fn native_tier1_and_tier3_python_fallback_match_bit_for_bit() {
    let native = Command::new(pys_bin())
        .args(["run", "examples/hot_loop.pys"])
        .output()
        .unwrap();
    assert!(
        native.status.success(),
        "native stderr: {}",
        String::from_utf8_lossy(&native.stderr)
    );

    let fallback = Command::new(pys_bin())
        .env("PYS_NO_CXX", "1")
        .args(["run", "examples/hot_loop.pys"])
        .output()
        .unwrap();
    assert!(
        fallback.status.success(),
        "fallback stderr: {}",
        String::from_utf8_lossy(&fallback.stderr)
    );

    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&fallback.stdout),
        "Tier-1 native and Tier-3 fallback outputs diverged"
    );
}

#[test]
fn native_traps_raise_python_zero_division_value_and_index_errors() {
    let src = r#"
def div_loop(n: int, d: int) -> int:
    total: int = 0
    for i in range(n):
        total = total + (i // d)
    return total

def mod_loop(n: int, d: int) -> int:
    total: int = 0
    for i in range(n):
        total = total + (i % d)
    return total

def shift_loop(n: int, s: int) -> int:
    total: int = 0
    for i in range(n):
        total = total + (i << s)
    return total

def oob_loop(arr: i64_array, n: int) -> int:
    total: int = 0
    for i in range(n):
        total = total + arr[i]
    return total

caught: list[str] = []
try:
    div_loop(5, 0)
except ZeroDivisionError:
    caught.append("ZeroDiv")

try:
    mod_loop(5, 0)
except ZeroDivisionError:
    caught.append("ZeroMod")

try:
    shift_loop(5, -1)
except ValueError:
    caught.append("NegShift")

import array
buf = array.array("q", [1, 2, 3])
try:
    oob_loop(buf, 5)
except IndexError:
    caught.append("OOB")

print("TRAPS:", ",".join(caught))
"#;
    let tmp = std::env::temp_dir().join("pys_native_traps_test.pys");
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("TRAPS: ZeroDiv,ZeroMod,NegShift,OOB"),
        "stdout: {}",
        out.stdout
    );
}

#[test]
fn parse_json_rejects_malformed_missing_and_wrong_types() {
    let src = r#"
interface Item:
    id: int
    name: str

errors: int = 0
for raw in ['not json', '{"id": 1}', '{"id": "bad", "name": "x"}']:
    try:
        _item: Item = parse_json[Item](raw)
    except Exception:
        errors = errors + 1

ok: Item = parse_json[Item]('{"id": 7, "name": "pen"}')
print(f"PARSE_ERRS={errors} OK={ok['id']}:{ok['name']}")
"#;
    let tmp = std::env::temp_dir().join("pys_parse_json_err_test.pys");
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("PARSE_ERRS=3 OK=7:pen"),
        "stdout: {}",
        out.stdout
    );
}

#[cfg(target_os = "linux")]
#[test]
fn sandbox_blocks_tcp_udp_unix_ctypes_and_env_leak() {
    let src = r#"
import os, socket

blocked: list[str] = []

# 1. Env var scrub
if os.getenv("PYS_SECRET_TOKEN") is None:
    blocked.append("ENV")

# 2. TCP socket
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    s.close()
except OSError:
    blocked.append("TCP")

# 3. UDP socket
try:
    s = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    s.close()
except OSError:
    blocked.append("UDP")

# 4. UNIX socket
try:
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.close()
except OSError:
    blocked.append("UNIX")

# 5. ctypes audit hook
try:
    import ctypes
except Exception:
    blocked.append("CTYPES")

print("SANDBOX_BLOCKED:", ",".join(blocked))
"#;
    let tmp = std::env::temp_dir().join("pys_sandbox_sec_test.pys");
    std::fs::write(&tmp, src).unwrap();

    // Run via CLI with a secret env var set on parent process
    let out = Command::new(pys_bin())
        .env("PYS_SECRET_TOKEN", "super_secret_value")
        .args(["run", "--sandbox", tmp.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&tmp);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(out.status.success(), "stderr: {stderr}\nstdout: {stdout}");
    assert!(
        stdout.contains("SANDBOX_BLOCKED: ENV,TCP,UDP,UNIX,CTYPES"),
        "expected all 5 vectors blocked, got stdout: {stdout}\nstderr: {stderr}"
    );
}

#[cfg(target_os = "linux")]
#[test]
fn sandbox_blocks_disallowed_file_write() {
    let target = std::env::temp_dir().join("pys_sandbox_disallowed_write.txt");
    let _ = std::fs::remove_file(&target);

    let src = format!(
        r#"
try:
    with open({:?}, "w") as f:
        f.write("pwned")
    print("WROTE_FILE")
except OSError:
    print("WRITE_BLOCKED")
"#,
        target.to_string_lossy()
    );
    let script = std::env::temp_dir().join("pys_sandbox_write_test.pys");
    std::fs::write(&script, src).unwrap();

    let policy = SandboxPolicy::default();
    let out = execute_in_sandbox(&script, &[], &policy, false).unwrap();
    let _ = std::fs::remove_file(&script);
    let _ = std::fs::remove_file(&target);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("WRITE_BLOCKED"),
        "stdout: {}",
        out.stdout
    );
}

#[test]
fn lsp_did_change_clears_diagnostics_when_fixed() {
    let mut ws = LspState::default();
    let uri = "file:///tmp/lsp_fix_cycle.pys";

    // Open broken file -> diagnostic emitted
    let open_msg = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didOpen",
        "params": {
            "textDocument": {
                "uri": uri,
                "languageId": "pystrict",
                "version": 1,
                "text": "def f(x: int) -> int:\n    return \"bad\"\n"
            }
        }
    });
    let r1 = handle_lsp_message(&open_msg, &mut ws);
    assert!(!r1[0]["params"]["diagnostics"]
        .as_array()
        .unwrap()
        .is_empty());

    // Fix file via didChange -> diagnostics cleared
    let change_msg = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didChange",
        "params": {
            "textDocument": { "uri": uri, "version": 2 },
            "contentChanges": [{ "text": "def f(x: int) -> int:\n    return x + 1\n" }]
        }
    });
    let r2 = handle_lsp_message(&change_msg, &mut ws);
    assert!(
        r2[0]["params"]["diagnostics"]
            .as_array()
            .unwrap()
            .is_empty(),
        "expected cleared diagnostics, got: {:?}",
        r2
    );

    // Close document -> removed from cache and diagnostics cleared
    let close_msg = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/didClose",
        "params": { "textDocument": { "uri": uri } }
    });
    let r3 = handle_lsp_message(&close_msg, &mut ws);
    assert!(r3[0]["params"]["diagnostics"]
        .as_array()
        .unwrap()
        .is_empty());
    assert!(!ws.documents.contains_key(uri));
}

#[test]
fn mcp_unknown_method_returns_jsonrpc_error() {
    let req = json!({
        "jsonrpc": "2.0",
        "id": 99,
        "method": "nonexistent/method",
        "params": {}
    });
    let resp = handle_mcp_request(&req).expect("expected JSON-RPC response");
    assert_eq!(resp["id"], 99);
    assert!(
        resp.get("error").is_some(),
        "expected JSON-RPC error object, got: {resp}"
    );
}
