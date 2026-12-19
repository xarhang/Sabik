use sabik::codegen::compiler::detect_cxx;
use sabik::codegen::cpp_gen::generate_cpp_regions;
use sabik::diagnostics::ErrorCode;
use sabik::frontend::compile_source;
use sabik::runtime::executor::execute_file;
use std::path::Path;
use std::process::Command;

#[test]
fn type_alias_newtype_and_strenum_intenum_rules() {
    let ok_src = r#"
type Scores = list[int]
UserId = NewType("UserId", int)

class Color(StrEnum):
    RED = "red"
    BLUE = "blue"

class Code(IntEnum):
    OK = 200
    ERR = 500

def use_all(xs: Scores, uid: UserId, c: Color, code: Code) -> str:
    raw_uid: int = uid
    c_str: str = c
    c_val: str = c.value
    c_name: str = c.name
    code_int: int = code
    return f"{xs[0]}:{raw_uid}:{c_str}:{c_val}:{c_name}:{code_int}"

u: UserId = UserId(42)
msg: str = use_all([1, 2], u, Color.RED, Code.OK)
"#;
    let ok = compile_source(Path::new("types_ok.pys"), ok_src, true);
    assert!(
        ok.diagnostics.is_empty(),
        "Expected clean check, got: {:?}",
        ok.diagnostics
    );

    // Raw int must NOT be assignable to NewType("UserId", int)
    let bad_src = r#"
UserId = NewType("UserId", int)

def take_uid(uid: UserId) -> int:
    return uid

bad: int = take_uid(123)
"#;
    let bad = compile_source(Path::new("newtype_bad.pys"), bad_src, true);
    assert!(
        bad.diagnostics.iter().any(|d| d.code == ErrorCode::E001),
        "Expected E001 assigning raw int to NewType, got: {:?}",
        bad.diagnostics
    );
}

#[test]
fn strict_keyword_argument_checking() {
    let ok_src = r#"
def greet(name: str, age: int, prefix: str = "Hi") -> str:
    return f"{prefix} {name} ({age})"

s1: str = greet(age=30, name="Ada")
s2: str = greet("Bob", prefix="Hey", age=25)
"#;
    let ok = compile_source(Path::new("kwargs_ok.pys"), ok_src, true);
    assert!(
        ok.diagnostics.is_empty(),
        "Valid kwargs failed: {:?}",
        ok.diagnostics
    );

    let bad_unknown = r#"
def greet(name: str, age: int) -> str:
    return name

s: str = greet(name="Ada", age=30, extra=True)
"#;
    let r1 = compile_source(Path::new("kwargs_unknown.pys"), bad_unknown, true);
    assert!(
        r1.diagnostics.iter().any(|d| d.code == ErrorCode::E006),
        "Expected E006 for unexpected kwarg, got: {:?}",
        r1.diagnostics
    );

    let bad_dup = r#"
def greet(name: str, age: int) -> str:
    return name

s: str = greet("Ada", name="Bob", age=30)
"#;
    let r2 = compile_source(Path::new("kwargs_dup.pys"), bad_dup, true);
    assert!(
        r2.diagnostics.iter().any(|d| d.code == ErrorCode::E006),
        "Expected E006 for duplicate positional+kwarg, got: {:?}",
        r2.diagnostics
    );

    let bad_missing = r#"
def greet(name: str, age: int) -> str:
    return name

s: str = greet(name="Ada")
"#;
    let r3 = compile_source(Path::new("kwargs_missing.pys"), bad_missing, true);
    assert!(
        r3.diagnostics.iter().any(|d| d.code == ErrorCode::E006),
        "Expected E006 for missing required arg, got: {:?}",
        r3.diagnostics
    );
}

#[test]
fn builtin_method_and_math_return_types() {
    let src = r#"
import math

def test_methods(d: dict[str, int], xs: list[int], s: str) -> tuple[int, list[str], float, int]:
    v: int | None = d.get("k")
    v2: int = d.get("k", 0)
    parts: list[str] = s.split(",")
    xs.append(v2)
    last: int = xs.pop()
    rt: float = math.sqrt(float(last)) + math.pi
    fl: int = math.floor(rt)
    return (v2, parts, rt, fl)
"#;
    let ok = compile_source(Path::new("methods_ok.pys"), src, true);
    assert!(
        ok.diagnostics.is_empty(),
        "Expected clean builtin/math method types, got: {:?}",
        ok.diagnostics
    );

    let bad = r#"
def bad_append(xs: list[int]) -> None:
    xs.append("oops")
"#;
    let r = compile_source(Path::new("bad_append.pys"), bad, true);
    assert!(
        r.diagnostics.iter().any(|d| d.code == ErrorCode::E001),
        "Expected E001 on list[int].append(str), got: {:?}",
        r.diagnostics
    );
}

#[test]
fn relative_imports_across_nested_packages() {
    let dir = std::env::temp_dir().join(format!("sabik_rel_imp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("pkg/sub")).unwrap();

    std::fs::write(dir.join("pkg/__init__.pys"), "").unwrap();
    std::fs::write(
        dir.join("pkg/shared.pys"),
        "interface Pair:\n    a: int\n    b: int\n\ndef add_pair(p: Pair) -> int:\n    return p['a'] + p['b']\n",
    )
    .unwrap();
    std::fs::write(dir.join("pkg/sub/__init__.pys"), "").unwrap();
    std::fs::write(
        dir.join("pkg/sub/worker.pys"),
        "from ..shared import Pair, add_pair\n\ndef run_worker(n: int) -> int:\n    acc: int = 0\n    for i in range(n):\n        acc += i\n    return acc + add_pair({'a': 10, 'b': 5})\n",
    )
    .unwrap();
    let main_pys = dir.join("main.pys");
    std::fs::write(
        &main_pys,
        "from pkg.sub.worker import run_worker\nprint('REL_RES:', run_worker(10))\n",
    )
    .unwrap();

    let src = std::fs::read_to_string(dir.join("pkg/sub/worker.pys")).unwrap();
    let chk = compile_source(&dir.join("pkg/sub/worker.pys"), &src, true);
    assert!(
        chk.diagnostics.is_empty(),
        "Relative import check failed: {:?}",
        chk.diagnostics
    );

    let out = execute_file(&main_pys, &[], false).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("REL_RES: 60"), "stdout: {}", out.stdout);
}

#[test]
fn cpp20_math_parity_and_domain_traps() {
    let dir = std::env::temp_dir().join(format!("sabik_math_cpp_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("math_kern.pys");
    let src = r#"import math

@pure
def math_sum(n: int) -> float:
    acc: float = 0.0
    for i in range(1, n):
        x: float = float(i)
        acc += math.sqrt(x) + math.log(x) + math.sin(x) + math.cos(x) + math.fabs(-x) + math.hypot(x, 3.0)
    return acc + math.pi + math.e + math.tau

@pure
def math_int_ops(n: int) -> int:
    acc: int = 0
    for i in range(n):
        acc += math.floor(float(i) + 0.7) + math.ceil(float(i) + 0.2)
    return acc

@pure
def bad_sqrt(n: int) -> float:
    acc: float = 0.0
    for i in range(n):
        acc += math.sqrt(-1.0)
    return acc

@pure
def bad_log(n: int) -> float:
    acc: float = 0.0
    for i in range(n):
        acc += math.log(0.0)
    return acc

@pure
def bad_exp(n: int) -> float:
    acc: float = 0.0
    for i in range(n):
        acc += math.exp(1000.0)
    return acc

print(f"SUM:{math_sum(100):.6f}")
print(f"INT:{math_int_ops(20)}")
for fn in (bad_sqrt, bad_log, bad_exp):
    try:
        fn(2)
        print(fn.__name__, "NO_ERR")
    except (ValueError, OverflowError) as e:
        print(fn.__name__, type(e).__name__)
"#;
    std::fs::write(&script, src).unwrap();

    // Verify math_sum actually compiles to C++20
    let compiled = compile_source(&script, src, true);
    let hir = compiled.hir.unwrap();
    let analysis = compiled.analysis.unwrap();
    let regions = generate_cpp_regions(&hir, &analysis, src, &compiled.lowered_parse_source);
    assert!(
        regions.iter().any(|r| r.spec.py_name == "math_sum"),
        "math_sum should lower to C++20! regions: {:?}",
        regions.iter().map(|r| &r.spec.py_name).collect::<Vec<_>>()
    );

    let native = execute_file(&script, &[], false).unwrap();
    assert_eq!(native.exit_code, 0, "native stderr: {}", native.stderr);
    let prev = std::env::var("SABIK_NO_CXX").ok();
    std::env::set_var("SABIK_NO_CXX", "1");
    let py = execute_file(&script, &[], false).unwrap();
    match prev {
        Some(v) => std::env::set_var("SABIK_NO_CXX", v),
        None => std::env::remove_var("SABIK_NO_CXX"),
    }
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(py.exit_code, 0, "py stderr: {}", py.stderr);
    if detect_cxx().is_some() {
        assert_eq!(
            native.stdout, py.stdout,
            "C++20 math.* output must match CPython!"
        );
    }
    assert!(native.stdout.contains("bad_sqrt ValueError"));
    assert!(native.stdout.contains("bad_log ValueError"));
    assert!(native.stdout.contains("bad_exp OverflowError"));
}

#[test]
fn nested_par_range_disjoint_write_allowed_and_racy_inner_write_rejected() {
    let ok_src = r#"
@pure
def row_sums(weights: f64_array, out: f64_array, rounds: int) -> int:
    n: int = len(out)
    for i in par_range(n):
        acc: float = 0.0
        for j in range(rounds):
            acc += weights[i] * float(j + 1)
        out[i] = acc
    return n

w: f64_array = f64_array([1.0, 2.0, 3.0, 4.0, 5.0])
o: f64_array = f64_array([0.0, 0.0, 0.0, 0.0, 0.0])
row_sums(w, o, 4)
print("ROWS:", [round(x, 1) for x in o])
"#;
    let dir = std::env::temp_dir().join(format!("sabik_nested_par_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let script = dir.join("nested.pys");
    std::fs::write(&script, ok_src).unwrap();

    let compiled = compile_source(&script, ok_src, true);
    assert!(
        compiled.diagnostics.is_empty(),
        "Nested par_range with disjoint out[i] should pass, got: {:?}",
        compiled.diagnostics
    );
    let regions = generate_cpp_regions(
        compiled.hir.as_ref().unwrap(),
        compiled.analysis.as_ref().unwrap(),
        ok_src,
        &compiled.lowered_parse_source,
    );
    assert!(
        regions.iter().any(|r| r.spec.py_name == "row_sums"),
        "row_sums should lower to C++20"
    );

    let out = execute_file(&script, &[], false).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("ROWS: [10.0, 20.0, 30.0, 40.0, 50.0]"),
        "stdout: {}",
        out.stdout
    );

    // Racy indexed write using inner variable `j` instead of outer `par_range` var `i` MUST fail with E012!
    let bad_src = r#"
@pure
def bad_race(out: f64_array, rounds: int) -> int:
    for i in par_range(len(out)):
        for j in range(rounds):
            out[j] = float(i)
    return len(out)
"#;
    let bad = compile_source(Path::new("bad_race.pys"), bad_src, true);
    assert!(
        bad.diagnostics.iter().any(|d| d.code == ErrorCode::E012),
        "Expected E012 on racy out[j] inside nested par_range, got: {:?}",
        bad.diagnostics
    );
}

#[test]
fn ai_order_pipeline_demo_checks_and_runs_end_to_end() {
    let bin = env!("CARGO_BIN_EXE_sabik");
    let chk = Command::new(bin)
        .args(["check", "examples/ai_order_pipeline", "--json"])
        .output()
        .unwrap();
    assert!(
        chk.status.success(),
        "ai_order_pipeline check failed:\n{}",
        String::from_utf8_lossy(&chk.stdout)
    );
    let chk_json: serde_json::Value = serde_json::from_slice(&chk.stdout).unwrap();
    assert_eq!(chk_json["status"], "ok");
    assert_eq!(chk_json["files_checked"], 4);

    let run = Command::new(bin)
        .args(["run", "examples/ai_order_pipeline/main.pys"])
        .output()
        .unwrap();
    assert!(
        run.status.success(),
        "ai_order_pipeline run failed:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
    let stdout = String::from_utf8_lossy(&run.stdout);
    assert!(
        stdout.contains("ORDER_ID: 7 TIER: high"),
        "stdout: {stdout}"
    );
    assert!(stdout.contains("BATCH_OUT_LEN: 4"), "stdout: {stdout}");
    assert!(stdout.contains("HAS_SIDE_ENUM: True"), "stdout: {stdout}");
}
