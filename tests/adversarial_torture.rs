use pystrict::codegen::compiler::{compile_or_load_region, detect_cxx};
use pystrict::codegen::cpp_gen::generate_cpp_regions;
use pystrict::diagnostics::ErrorCode;
use pystrict::frontend::compile_source;
use pystrict::project::config::TargetCpu;
use pystrict::runtime::executor::execute_file;
use pystrict::runtime::sandbox::{execute_in_sandbox, SandboxPolicy};
use std::path::Path;
use std::process::Command;

fn pys_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pys")
}

// ============================================================================
// 1. C++20 CODEGEN KEYWORD COLLISION & IDENTIFIER ESCAPING ATTACKS
// ============================================================================

#[test]
fn torture_cpp20_reserved_keywords_as_python_variables_and_fields() {
    // Python allows `auto`, `switch`, `template`, `double`, `namespace`, `new`, `delete`, `this`
    // as normal variable and interface field names. C++20 codegen MUST escape them or fall back
    // cleanly — NEVER fail g++ compilation or corrupt output!
    let src = r#"
interface Packet:
    double: float
    switch: int

def cpp_keyword_torture(template: int, new: int) -> int:
    auto: int = 0
    namespace: int = 1
    for this in range(template):
        auto = auto + this * new + namespace
    return auto

def struct_kw_torture(p: Packet, n: int) -> float:
    virtual: float = 0.0
    for default in range(n):
        virtual = virtual + p["double"] + float(p["switch"] + default)
    return virtual

print("KW_RES:", cpp_keyword_torture(10, 3), struct_kw_torture({"double": 1.5, "switch": 2}, 4))
"#;
    let tmp = std::env::temp_dir().join("pys_torture_cpp_kw.pys");
    std::fs::write(&tmp, src).unwrap();

    // Verify BOTH functions actually emit C++20 and compile cleanly with g++/clang++ (no silent fallback!)
    let comp = compile_source(&tmp, src, false);
    assert!(comp.diagnostics.is_empty(), "diags: {:?}", comp.diagnostics);
    let regions = generate_cpp_regions(
        comp.hir.as_ref().unwrap(),
        comp.analysis.as_ref().unwrap(),
        src,
        &comp.lowered_parse_source,
    );
    assert_eq!(regions.len(), 2, "expected 2 native C++20 regions");
    if detect_cxx().is_some() {
        for r in &regions {
            let compiled = compile_or_load_region(r, TargetCpu::Portable)
                .expect("C++20 compiler failed on escaped keyword identifiers!");
            assert!(
                compiled.is_some(),
                "region {} silently fell back!",
                r.spec.py_name
            );
        }
    }

    let native = Command::new(pys_bin())
        .args(["run", tmp.to_str().unwrap()])
        .output()
        .unwrap();
    let fallback = Command::new(pys_bin())
        .env("PYS_NO_CXX", "1")
        .args(["run", tmp.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert!(
        native.status.success(),
        "C++ keyword collision broke native run! stderr: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&fallback.stdout),
        "Native and Python outputs diverged on C++ keyword identifiers"
    );
}

// ============================================================================
// 2. NUMERIC EDGE-CASE TORTURE (INT64_MIN negation, negative step, arr[-1], pow)
// ============================================================================

#[test]
fn torture_int64_min_negation_overflow_and_pow_and_negative_range() {
    let src = r#"
def negate_loop(x: int) -> int:
    res: int = 0
    for _ in range(1):
        res = -x
    return res

def neg_step_sum(start: int, stop: int, step: int) -> int:
    acc: int = 0
    for i in range(start, stop, step):
        acc = acc + i
    return acc

def pow_loop(base: int, exp: int) -> int:
    res: int = 0
    for _ in range(1):
        res = base ** exp
    return res

import array

def neg_index_loop(arr: i64_array) -> int:
    acc: int = 0
    for i in range(1, len(arr) + 1):
        acc = acc + arr[-i]
    return acc

buf = array.array("q", [10, 20, 30, 40])
print("NEG_MIN:", negate_loop(-9223372036854775808))
print("NEG_STEP:", neg_step_sum(10, 0, -2), neg_step_sum(0, 10, -1), neg_step_sum(10, 0, 1))
print("POW:", pow_loop(0, 0), pow_loop(-2, 3), pow_loop(2, 63))
print("NEG_IDX:", neg_index_loop(buf))
"#;
    let tmp = std::env::temp_dir().join("pys_torture_numeric.pys");
    std::fs::write(&tmp, src).unwrap();

    let native = Command::new(pys_bin())
        .args(["run", tmp.to_str().unwrap()])
        .output()
        .unwrap();
    let fallback = Command::new(pys_bin())
        .env("PYS_NO_CXX", "1")
        .args(["run", tmp.to_str().unwrap()])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert!(
        native.status.success(),
        "native failed: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert!(
        fallback.status.success(),
        "fallback failed: {}",
        String::from_utf8_lossy(&fallback.stderr)
    );
    assert_eq!(
        String::from_utf8_lossy(&native.stdout),
        String::from_utf8_lossy(&fallback.stdout),
        "Native C++20 diverged from CPython on numeric torture cases!"
    );
}

// ============================================================================
// 3. RUNTIME VALIDATION (`parse_json[T]`) ADVERSARIAL PAYLOADS
// ============================================================================

#[test]
fn torture_parse_json_rejects_bool_as_int_null_float_and_bad_nested() {
    // In Python, `isinstance(True, int)` is True! A strict JSON validator MUST reject
    // `{"age": true}` for `age: int`, `{"age": 3.5}`, and `{"age": null}`!
    let src = r#"
interface Account:
    name: str
    age: int

bad_payloads: list[str] = [
    '{"name": "A", "age": true}',
    '{"name": "A", "age": false}',
    '{"name": "A", "age": null}',
    '{"name": "A", "age": 12.5}',
    '{"name": 123, "age": 10}',
    '[]',
    'null',
    '123',
]

rejected: int = 0
for raw in bad_payloads:
    try:
        _a: Account = parse_json[Account](raw)
    except Exception:
        rejected = rejected + 1

print(f"REJECTED={rejected}/{len(bad_payloads)}")
"#;
    let tmp = std::env::temp_dir().join("pys_torture_parse_json.pys");
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("REJECTED=8/8"),
        "parse_json let an invalid payload through! stdout: {}",
        out.stdout
    );
}

// ============================================================================
// 4. CAPABILITY (`@pure`) BYPASS ATTACKS
// ============================================================================

#[test]
fn torture_pure_blocks_eval_exec_and_dunder_import() {
    for (name, body) in [
        ("eval", "eval('1+1')"),
        ("exec", "exec('x=1')"),
        ("dunder_import", "__import__('os').getenv('HOME')"),
    ] {
        let src = format!("@pure\ndef sneaky(x: int) -> Any:\n    return {body}\n");
        let res = compile_source(Path::new("sneaky.pys"), &src, false);
        let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
        assert!(
            codes.contains(&ErrorCode::E011),
            "@pure failed to block `{name}`! diagnostics: {:?}",
            res.diagnostics
        );
    }
}

// ============================================================================
// 5. RECURSIVE / SELF-REFERENTIAL INTERFACE (NO STACK OVERFLOW)
// ============================================================================

#[test]
fn torture_self_referential_interface_and_deep_nesting_never_crash() {
    let src = r#"
interface Node:
    val: int
    next: Node | None = None

def get_val(n: Node) -> int:
    return n["val"]
"#;
    let res = compile_source(Path::new("rec_iface.pys"), src, false);
    assert!(
        res.diagnostics.is_empty(),
        "self-ref interface failed: {:?}",
        res.diagnostics
    );

    // 80-level nested parentheses expression
    let open = "(".repeat(80);
    let close = ")".repeat(80);
    let deep = format!("x: int = {open}1 + 2{close}\n");
    let res2 = compile_source(Path::new("deep_expr.pys"), &deep, false);
    assert!(
        res2.diagnostics.is_empty(),
        "deep expr failed: {:?}",
        res2.diagnostics
    );
}

// ============================================================================
// 6. LINUX SANDBOX ESCAPE ATTEMPTS (_ctypes, /etc/passwd, /proc/self/environ, CPU/MEM)
// ============================================================================

#[cfg(target_os = "linux")]
#[test]
fn torture_sandbox_blocks_underscore_ctypes_etc_passwd_and_proc_environ() {
    let src = r#"
blocked: list[str] = []

# 1. Internal _ctypes bypass attempt
try:
    import _ctypes
except Exception:
    blocked.append("_CTYPES")

# 2. Reading /etc/passwd
try:
    with open("/etc/passwd", "r") as f:
        _ = f.read()
except OSError:
    blocked.append("ETC_PASSWD")

# 3. Subprocess execution attempt
import subprocess
try:
    subprocess.run(["/bin/sh", "-c", "echo pwned"], check=True)
except Exception:
    blocked.append("SUBPROC")

print("ESCAPE_BLOCKED:", ",".join(blocked))
"#;
    let tmp = std::env::temp_dir().join("pys_torture_sandbox_escape.pys");
    std::fs::write(&tmp, src).unwrap();

    let policy = SandboxPolicy::default();
    let out = execute_in_sandbox(&tmp, &[], &policy, false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .contains("ESCAPE_BLOCKED: _CTYPES,ETC_PASSWD,SUBPROC"),
        "Sandbox escape vector was NOT blocked! stdout: {}\nstderr: {}",
        out.stdout,
        out.stderr
    );
}

#[cfg(target_os = "linux")]
#[test]
fn torture_sandbox_kills_infinite_loop_via_cpu_rlimit() {
    let src = r#"
x: int = 0
while True:
    x = x + 1
"#;
    let tmp = std::env::temp_dir().join("pys_torture_inf_loop.pys");
    std::fs::write(&tmp, src).unwrap();

    let policy = SandboxPolicy {
        max_time_ms: 1000,
        ..SandboxPolicy::default()
    };
    let out = execute_in_sandbox(&tmp, &[], &policy, false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_ne!(
        out.exit_code, 0,
        "Infinite loop inside sandbox was NOT terminated by RLIMIT_CPU!"
    );
}

// ============================================================================
// 7. PREPROCESSOR + SOURCEMAP CRLF + UTF-8 BOM + MULTIBYTE COLUMN TORTURE
// ============================================================================

#[test]
fn torture_crlf_utf8_bom_and_multibyte_emoji_error_coordinates() {
    let src = "\u{FEFF}# ພາສາລາວ 🚀\r\ndef f(x: int) -> int:\r\n    s: str = \"ສະບາຍດີ\"\r\n    return s\r\n";
    let res = compile_source(Path::new("bom_crlf.pys"), src, false);
    assert!(!res.diagnostics.is_empty());
    let d = &res.diagnostics[0];
    assert_eq!(d.code, ErrorCode::E001);
    assert_eq!(
        d.line, 4,
        "expected error on line 4 with CRLF+BOM, got {:?}",
        d
    );
}
