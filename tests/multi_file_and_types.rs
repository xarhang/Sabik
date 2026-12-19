use sabik::codegen::cpp_gen::generate_cpp_regions;
use sabik::diagnostics::ErrorCode;
use sabik::frontend::compile_source;
#[cfg(feature = "embedded")]
use sabik::runtime::embedded_py::execute_embedded;
use sabik::runtime::executor::execute_file;
use std::path::Path;
use std::process::Command;

#[test]
fn literal_static_runtime_e009_and_json_schema_enum() {
    let bad_static = r#"
def set_mode(mode: Literal["read", "write"]) -> str:
    return mode

set_mode("delete")
"#;
    let res = compile_source(Path::new("lit_bad.pys"), bad_static, false);
    assert!(
        res.diagnostics.iter().any(|d| d.code == ErrorCode::E001),
        "Expected E001 for disallowed Literal value, got: {:?}",
        res.diagnostics
    );

    let bad_var = r#"
def set_mode(mode: Literal["read", "write"]) -> str:
    return mode

m: str = "read"
set_mode(m)
"#;
    let res2 = compile_source(Path::new("lit_var.pys"), bad_var, false);
    assert!(
        res2.diagnostics.iter().any(|d| d.code == ErrorCode::E001),
        "Expected E001 when passing plain str where Literal is required, got: {:?}",
        res2.diagnostics
    );

    let runtime_src = r#"
interface Order:
    side: Literal["buy", "sell"]
    qty: int

ok: Order = parse_json[Order]('{"side": "buy", "qty": 5}')
schema = schema_of[Order]()
print("OK:", ok["side"], schema["properties"]["side"]["enum"])
try:
    parse_json[Order]('{"side": "hold", "qty": 5}')
    print("UNEXPECTED")
except TypeError as e:
    print("CAUGHT:", e)
"#;
    let tmp = std::env::temp_dir().join(format!("pys_literal_rt_{}.pys", std::process::id()));
    std::fs::write(&tmp, runtime_src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("OK: buy ['buy', 'sell']"));
    assert!(out.stdout.contains("CAUGHT: E009 RuntimeValidationError"));
    assert!(!out.stdout.contains("UNEXPECTED"));
}

#[test]
fn generic_pep695_and_typevar_inference_and_mismatch() {
    let ok_src = r#"
def first[T](items: list[T]) -> T:
    return items[0]

T = TypeVar("T")
def identity(x: T) -> T:
    return x

n: int = first([10, 20, 30])
s: str = identity("hello")
print(n, s)
"#;
    let ok = compile_source(Path::new("gen_ok.pys"), ok_src, false);
    assert!(ok.diagnostics.is_empty(), "diags: {:?}", ok.diagnostics);

    let bad_src = r#"
def first[T](items: list[T]) -> T:
    return items[0]

bad: str = first([10, 20])
"#;
    let bad = compile_source(Path::new("gen_bad.pys"), bad_src, false);
    assert!(
        bad.diagnostics.iter().any(|d| d.code == ErrorCode::E001),
        "Expected E001 when assigning inferred int from first([10, 20]) to str, got: {:?}",
        bad.diagnostics
    );
}

#[test]
fn protocol_structural_check_accepts_match_and_rejects_missing_method() {
    let src = r#"
class Scorer(Protocol):
    def score(self, value: float) -> float: ...

class GoodScorer:
    def score(self, value: float) -> float:
        return value * 2.0

class BadScorer:
    def other(self, value: float) -> float:
        return value

def run_scorer(s: Scorer) -> float:
    return s.score(10.0)

ok_val: float = run_scorer(GoodScorer())
bad_val: float = run_scorer(BadScorer())
"#;
    let res = compile_source(Path::new("proto_test.pys"), src, false);
    assert_eq!(
        res.diagnostics.len(),
        1,
        "Expected exactly 1 E001 for BadScorer, got: {:?}",
        res.diagnostics
    );
    assert_eq!(res.diagnostics[0].code, ErrorCode::E001);
    assert!(res.diagnostics[0]
        .message
        .contains("missing required method 'score'"));
}

#[test]
fn dataclass_constructor_methods_and_inheritance() {
    let bad_src = r#"
@dataclass
class Account:
    owner: str
    balance: float

    def deposit(self, amount: float) -> float:
        return self.balance + amount

class PremiumAccount(Account):
    def bonus(self) -> float:
        return self.deposit(10.0)

ok: Account = Account("Ada", 100.0)
ok_d: float = ok.deposit(25.0)
p: PremiumAccount = PremiumAccount()
ok_b: float = p.bonus()
bad_ctor: Account = Account("Ada", "not-a-float")
bad_arity: Account = Account("OnlyOne")
bad_method: str = ok.deposit(1.0)
"#;
    let res = compile_source(Path::new("dc_test.pys"), bad_src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E001),
        "missing E001: {:?}",
        res.diagnostics
    );
    assert!(
        codes.contains(&ErrorCode::E006),
        "missing E006: {:?}",
        res.diagnostics
    );
    assert_eq!(
        res.diagnostics.len(),
        3,
        "Expected 3 errors (bad_ctor, bad_arity, bad_method), got: {:?}",
        res.diagnostics
    );
}

#[test]
fn multi_file_app_checks_runs_both_modes_and_emits_py() {
    let app_dir = Path::new("examples/multi_file_app");
    let main_pys = app_dir.join("main.pys");
    let engine_pys = app_dir.join("engine.pys");

    // 1. Verify cross-file `list[Position]` compiles to C++20 `PysSliceStruct_Position`
    let eng_src = std::fs::read_to_string(&engine_pys).unwrap();
    let eng_comp = compile_source(&engine_pys, &eng_src, false);
    assert!(
        eng_comp.diagnostics.is_empty(),
        "engine diags: {:?}",
        eng_comp.diagnostics
    );
    let regions = generate_cpp_regions(
        eng_comp.hir.as_ref().unwrap(),
        eng_comp.analysis.as_ref().unwrap(),
        &eng_src,
        &eng_comp.lowered_parse_source,
    );
    let notional_reg = regions
        .iter()
        .find(|r| r.spec.py_name == "portfolio_notional")
        .expect("Cross-file list[Position] must compile to native C++20!");
    assert!(notional_reg.cpp_source.contains("PysSliceStruct_Position"));

    // 2. Standard subprocess `pys run` (with staged local `.pys` deps + C++20 bridge)
    let out = execute_file(&main_pys, &[], false).unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("OWNER: Somsak"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("TRADE: NVDA buy"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("NOTIONAL: 3255.0"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("RISK: 162.75"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("HEAD: 100"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("SIDE_ENUM: ['buy', 'sell']"),
        "stdout: {}",
        out.stdout
    );

    // 3. Embedded PyO3 mode (when built with default `embedded` feature)
    #[cfg(feature = "embedded")]
    {
        let emb = execute_embedded(&main_pys, false).unwrap();
        assert_eq!(emb.exit_code, 0, "embedded stderr: {}", emb.stderr);
        assert!(
            emb.stdout.contains("NOTIONAL: 3255.0"),
            "emb stdout: {}",
            emb.stdout
        );
    }

    // 4. Directory `pys check` and `pys emit-py` via CLI binary
    let bin = env!("CARGO_BIN_EXE_sabik");
    let chk = Command::new(bin)
        .args(["check", "examples/multi_file_app", "--json"])
        .output()
        .unwrap();
    assert!(
        chk.status.success(),
        "dir check failed: {}",
        String::from_utf8_lossy(&chk.stdout)
    );
    let chk_json: serde_json::Value = serde_json::from_slice(&chk.stdout).unwrap();
    assert_eq!(chk_json["status"], "ok");
    assert_eq!(chk_json["files_checked"], 3);

    let out_dir = std::env::temp_dir().join(format!("pys_emit_multi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&out_dir);
    let em = Command::new(bin)
        .args([
            "emit-py",
            "examples/multi_file_app",
            "--out-dir",
            out_dir.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        em.status.success(),
        "dir emit-py failed: {}",
        String::from_utf8_lossy(&em.stderr)
    );
    assert!(out_dir.join("models.py").is_file());
    assert!(out_dir.join("models.pyi").is_file());
    assert!(out_dir.join("engine.py").is_file());
    assert!(out_dir.join("main.py").is_file());

    let py_bin = if cfg!(windows) { "python" } else { "python3" };
    let py_run = Command::new(py_bin)
        .env("PYTHONUTF8", "1")
        .arg(out_dir.join("main.py"))
        .output()
        .unwrap();
    let _ = std::fs::remove_dir_all(&out_dir);
    assert!(
        py_run.status.success(),
        "emitted multi_file_app failed under plain python: {}",
        String::from_utf8_lossy(&py_run.stderr)
    );
    let py_stdout = String::from_utf8_lossy(&py_run.stdout);
    assert!(
        py_stdout.contains("NOTIONAL: 3255.0"),
        "py_stdout: {py_stdout}"
    );
}
