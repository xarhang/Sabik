use sabik::diagnostics::ErrorCode;
use sabik::frontend::compile_source;
use std::io::Write;
use std::path::Path;
use std::process::{Command, Stdio};

fn pys_bin() -> &'static str {
    env!("CARGO_BIN_EXE_sabik")
}

#[test]
fn error_e005_undefined_symbol_reported() {
    let src = r#"
def f(x: int) -> int:
    return x + not_defined_var
"#;
    let res = compile_source(Path::new("e005.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E005),
        "expected E005, got {:?}",
        res.diagnostics
    );
}

#[test]
fn error_e006_arity_mismatch_reported() {
    let src = r#"
def add(a: int, b: int) -> int:
    return a + b

x: int = add(1)
"#;
    let res = compile_source(Path::new("e006.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E006),
        "expected E006, got {:?}",
        res.diagnostics
    );
}

#[test]
fn error_e008_syntax_error_reported() {
    let src = "def broken(x: int -> int:\n    return x\n";
    let res = compile_source(Path::new("e008.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E008),
        "expected E008, got {:?}",
        res.diagnostics
    );
}

#[test]
fn error_e012_par_range_non_reductive_mutation_reported() {
    let src = r#"
def unsafe_par(n: int) -> int:
    items: list[int] = [0]
    for i in par_range(n):
        items.append(i)
    return len(items)
"#;
    let res = compile_source(Path::new("e012.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E012),
        "expected E012, got {:?}",
        res.diagnostics
    );
}

#[test]
fn strict_pragma_enables_strict_mode_in_dot_py() {
    let non_strict = "def f(x):\n    return x\n";
    let r1 = compile_source(Path::new("plain.py"), non_strict, false);
    assert!(
        r1.diagnostics.is_empty(),
        "plain .py should not fail: {:?}",
        r1.diagnostics
    );

    let strict_pragma = "# pys: strict\ndef f(x):\n    return x\n";
    let r2 = compile_source(Path::new("strict.py"), strict_pragma, false);
    let codes: Vec<ErrorCode> = r2.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E003),
        "legacy strict pragma should require types: {:?}",
        r2.diagnostics
    );

    let sabik_pragma = "# sabik: strict\ndef f(x):\n    return x\n";
    let r3 = compile_source(Path::new("strict_sabik.py"), sabik_pragma, false);
    let codes3: Vec<ErrorCode> = r3.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes3.contains(&ErrorCode::E003),
        "sabik strict pragma should require types: {:?}",
        r3.diagnostics
    );
}

#[test]
fn none_and_isinstance_narrowing_work_cleanly() {
    let src = r#"
def unwrap_or_zero(x: int | None) -> int:
    if x is not None:
        return x + 1
    return 0

def describe(v: int | str) -> str:
    if isinstance(v, int):
        n: int = v + 10
        return str(n)
    return v.upper()
"#;
    let res = compile_source(Path::new("narrow.pys"), src, false);
    assert!(
        res.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        res.diagnostics
    );
}

#[test]
fn awaiting_non_awaitable_emits_e001() {
    let src = r#"
async def bad_await() -> int:
    x: int = 5
    return await x
"#;
    let res = compile_source(Path::new("bad_await.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E001),
        "expected E001 on await int, got {:?}",
        res.diagnostics
    );
}

#[test]
fn nested_interface_and_optional_field_checking() {
    let src = r#"
interface Address:
    city: str
    zip: str | None = None

interface Profile:
    name: str
    addr: Address

def city_of(p: Profile) -> str:
    return p["addr"]["city"]

ok: str = city_of({"name": "Kham", "addr": {"city": "Vientiane"}})
"#;
    let res = compile_source(Path::new("nested_iface.pys"), src, false);
    assert!(
        res.diagnostics.is_empty(),
        "unexpected diagnostics: {:?}",
        res.diagnostics
    );
}

#[test]
fn unicode_lao_diagnostic_column_is_char_based() {
    let src = "msg: str = \"ສະບາຍດີ\"\nval: int = msg\n";
    let res = compile_source(Path::new("lao_col.pys"), src, false);
    assert!(!res.diagnostics.is_empty());
    let d = &res.diagnostics[0];
    assert_eq!(d.code, ErrorCode::E001);
    assert_eq!(d.line, 2);
    assert!(d.column >= 1);
}

#[test]
fn cli_check_stdin_json_valid_and_invalid() {
    // Valid stdin
    let mut child = Command::new(pys_bin())
        .args(["check", "--stdin", "--as", "virt.pys", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"def ok(x: int) -> int:\n    return x + 1\n")
        .unwrap();
    let out = child.wait_with_output().unwrap();
    assert!(
        out.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(v["status"], "ok");

    // Invalid stdin
    let mut child2 = Command::new(pys_bin())
        .args(["check", "--stdin", "--as", "bad.pys", "--json"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child2
        .stdin
        .as_mut()
        .unwrap()
        .write_all(b"def bad(x: int) -> int:\n    return \"oops\"\n")
        .unwrap();
    let out2 = child2.wait_with_output().unwrap();
    assert!(!out2.status.success());
    let v2: serde_json::Value = serde_json::from_slice(&out2.stdout).unwrap();
    assert_eq!(v2["status"], "error");
    assert_eq!(v2["diagnostics"][0]["code"], "E001");
}

#[test]
fn cli_check_fix_modifies_file_in_place() {
    let tmp = std::env::temp_dir().join("pys_cli_fix_test.pys");
    std::fs::write(&tmp, "def add(x, y: int) -> int:\n    return y\n").unwrap();

    let out = Command::new(pys_bin())
        .args(["check", tmp.to_str().unwrap(), "--fix"])
        .output()
        .unwrap();
    let updated = std::fs::read_to_string(&tmp).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert!(
        updated.contains("x: Any"),
        "expected --fix to insert `: Any`, got:\n{updated}\nstderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
}

#[test]
fn cli_docs_llm_explain_inspect_schema_context() {
    // docs --llm & --llm-full
    let docs = Command::new(pys_bin())
        .args(["docs", "--llm"])
        .output()
        .unwrap();
    assert!(docs.status.success());
    let docs_str = String::from_utf8_lossy(&docs.stdout);
    assert!(docs_str.contains("Sabik"));

    let docs_full = Command::new(pys_bin())
        .args(["docs", "--llm-full"])
        .output()
        .unwrap();
    assert!(docs_full.status.success());
    let docs_full_str = String::from_utf8_lossy(&docs_full.stdout);
    assert!(docs_full_str.contains("E012"));
    assert!(docs_full_str.contains("sabik mcp"));
    assert!(docs_full_str.contains("parse_json"));

    // explain --json
    let explain = Command::new(pys_bin())
        .args(["explain", "examples/hot_loop.pys", "--json"])
        .output()
        .unwrap();
    assert!(explain.status.success());
    let ev: serde_json::Value = serde_json::from_slice(&explain.stdout).unwrap();
    assert!(ev["functions"].is_array());

    // inspect --target py & cpp
    let ipy = Command::new(pys_bin())
        .args(["inspect", "examples/valid.pys", "--target", "py"])
        .output()
        .unwrap();
    assert!(ipy.status.success());
    assert!(String::from_utf8_lossy(&ipy.stdout).contains("def format_user"));

    let icpp = Command::new(pys_bin())
        .args(["inspect", "examples/hot_loop.pys", "--target", "cpp"])
        .output()
        .unwrap();
    assert!(icpp.status.success());
    assert!(String::from_utf8_lossy(&icpp.stdout).contains("extern \"C\""));

    // schema --target mcp / openai / gemini
    for target in ["mcp", "openai", "gemini"] {
        let sc = Command::new(pys_bin())
            .args(["schema", "examples/valid.pys", "--target", target])
            .output()
            .unwrap();
        assert!(
            sc.status.success(),
            "schema {target} failed: {}",
            String::from_utf8_lossy(&sc.stderr)
        );
        let _: serde_json::Value = serde_json::from_slice(&sc.stdout).unwrap();
    }

    // context --json
    let ctx = Command::new(pys_bin())
        .args(["context", "examples/valid.pys:format_user", "--json"])
        .output()
        .unwrap();
    assert!(ctx.status.success());
    let cv: serde_json::Value = serde_json::from_slice(&ctx.stdout).unwrap();
    assert_eq!(cv["target_symbol"], "format_user");
}

#[test]
fn cli_emit_py_runs_under_plain_python3_and_init_scaffolds() {
    let dir = std::env::temp_dir().join("pys_cli_emit_init_test");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // init
    let init_out = Command::new(pys_bin())
        .args(["init", dir.to_str().unwrap(), "--force"])
        .output()
        .unwrap();
    assert!(
        init_out.status.success(),
        "init stderr: {}",
        String::from_utf8_lossy(&init_out.stderr)
    );
    assert!(dir.join("sabik.toml").exists());
    assert!(dir.join(".mcp.json").exists());
    assert!(dir.join("AGENTS.md").exists());
    assert!(dir.join(".vscode/settings.json").exists());

    // emit-py
    let emit_out = Command::new(pys_bin())
        .args([
            "emit-py",
            "examples/valid.pys",
            "--out-dir",
            dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        emit_out.status.success(),
        "emit-py stderr: {}",
        String::from_utf8_lossy(&emit_out.stderr)
    );
    let emitted_py = dir.join("valid.py");
    let emitted_pyi = dir.join("valid.pyi");
    assert!(emitted_py.exists());
    assert!(emitted_pyi.exists());

    // Verify emitted .py runs under plain python3 with zero pys dependency
    let py_run = Command::new("python3").arg(&emitted_py).output().unwrap();
    assert!(
        py_run.status.success(),
        "python3 stderr: {}",
        String::from_utf8_lossy(&py_run.stderr)
    );
    assert!(String::from_utf8_lossy(&py_run.stdout).contains("Somsak (28)"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_fmt_check_and_format() {
    let tmp = std::env::temp_dir().join("pys_cli_fmt_test.pys");
    std::fs::write(&tmp, "def f(x: int) -> int:   \n    return x   \n\n\n").unwrap();

    let check_before = Command::new(pys_bin())
        .args(["fmt", tmp.to_str().unwrap(), "--check"])
        .output()
        .unwrap();
    assert!(
        !check_before.status.success(),
        "unformatted file should fail --check"
    );

    let fmt_out = Command::new(pys_bin())
        .args(["fmt", tmp.to_str().unwrap()])
        .output()
        .unwrap();
    assert!(fmt_out.status.success());

    let check_after = Command::new(pys_bin())
        .args(["fmt", tmp.to_str().unwrap(), "--check"])
        .output()
        .unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert!(
        check_after.status.success(),
        "formatted file should pass --check"
    );
}
