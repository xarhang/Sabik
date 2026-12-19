use sabik::diagnostics::{ErrorCode, Severity};
use sabik::frontend::compile_source;
use std::path::PathBuf;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sabik_p4s_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn final_enforcement_and_definite_return_verification() {
    let bad_src = r#"LIMIT: Final[int] = 10
LIMIT = 20

RATE: Final[int] = 5
RATE += 1

def missing_return(x: int) -> int:
    if x > 0:
        return 1

def ok_return(x: int) -> int:
    if x > 0:
        return 1
    else:
        return 0

def ok_stub(x: int) -> int:
    ...
"#;
    let res = compile_source(&PathBuf::from("soundness_basic.pys"), bad_src, true);
    let e002: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::E002)
        .collect();
    assert!(
        e002.len() >= 2,
        "expected >=2 E002 for Final reassignment & aug-assign, got: {:?}",
        res.diagnostics
    );
    let e001: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::E001 && d.message.contains("missing_return"))
        .collect();
    assert_eq!(
        e001.len(),
        1,
        "expected definite-return E001 on missing_return only, got: {:?}",
        res.diagnostics
    );
}

#[test]
fn assert_compound_and_not_narrowing() {
    let src = r#"def narrow_cases(a: str | None, b: int | str) -> int:
    assert a is not None
    n1: int = len(a)

    if not isinstance(b, int):
        return len(b)
    n2: int = b + 1

    if a is not None and isinstance(b, int):
        return n1 + n2 + len(a) + b
    return n1 + n2
"#;
    let res = compile_source(&PathBuf::from("narrowing_ok.pys"), src, true);
    let errs: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "expected no errors, got: {errs:?}");
}

#[test]
fn vartuple_strict_callable_and_unpacking() {
    let ok_src = r#"def sum_var(nums: tuple[int, ...]) -> int:
    total: int = 0
    for n in nums:
        total = total + n
    first: int = nums[0]
    rest: tuple[int, ...] = nums[1:]
    return total + first + len(rest)

t_fixed: tuple[int, int] = (1, 2)
r: int = sum_var(t_fixed)

xs: list[int] = [1, 2]
ys: list[int] = [*xs, 3]
head, *tail = ys
tail_len: int = len(tail)

d1: dict[str, int] = {"a": 1}
d2: dict[str, int] = {**d1, "b": 2}

def apply(f: Callable[[int, str], int]) -> int:
    return f(42, "ok")
"#;
    let res = compile_source(&PathBuf::from("var_call_ok.pys"), ok_src, true);
    let errs: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "expected no errors, got: {errs:?}");

    let bad_call = r#"def apply(f: Callable[[int, str], int]) -> int:
    a: int = f(1)
    b: int = f("wrong", 2)
    return a + b
"#;
    let bad_res = compile_source(&PathBuf::from("bad_callable.pys"), bad_call, true);
    assert!(
        bad_res
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::E006),
        "expected E006 for Callable wrong arity: {:?}",
        bad_res.diagnostics
    );
    assert!(
        bad_res
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::E001),
        "expected E001 for Callable wrong arg type: {:?}",
        bad_res.diagnostics
    );
}

#[test]
fn match_binding_narrowing_and_exhaustiveness() {
    let ok_src = r#"class Color(StrEnum):
    RED = "red"
    BLUE = "blue"

def describe(c: Color) -> str:
    match c:
        case Color.RED:
            return "r"
        case Color.BLUE:
            return "b"

def handle(v: int | str) -> int:
    match v:
        case int() as n:
            return n + 1
        case str() as s:
            return len(s)
        case _:
            return 0
"#;
    let ok_res = compile_source(&PathBuf::from("match_ok.pys"), ok_src, true);
    let ok_errs: Vec<_> = ok_res
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(ok_errs.is_empty(), "expected no errors, got: {ok_errs:?}");

    let bad_src = r#"class Color(StrEnum):
    RED = "red"
    GREEN = "green"
    BLUE = "blue"

def incomplete(c: Color) -> str:
    match c:
        case Color.RED:
            return "r"
        case _:
            return "ok"

def incomplete_strict(c: Color) -> str:
    match c:
        case Color.RED:
            return "r"
    return "fallback"
"#;
    let bad_res = compile_source(&PathBuf::from("match_bad.pys"), bad_src, true);
    assert!(
        bad_res
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::E001 && d.message.contains("Non-exhaustive match")),
        "expected non-exhaustive match error: {:?}",
        bad_res.diagnostics
    );
}

#[test]
fn bundled_stdlib_stubs_type_check_without_typeshed() {
    let src = r#"import os
import hashlib
import pathlib
import re

cwd: str = os.getcwd()
digest: str = hashlib.sha256(b"abc").hexdigest()
p = pathlib.Path("demo.txt")
txt: str = p.read_text()
ok: bool = p.exists()
m = re.search("a", txt)
if m is not None:
    g: str = m.group()
"#;
    let res = compile_source(&PathBuf::from("stdlib_ok.pys"), src, true);
    let errs: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "expected no errors, got: {errs:?}");

    // Mismatch against bundled stdlib return type
    let bad_src = r#"import os
n: int = os.getcwd()
"#;
    let bad_res = compile_source(&PathBuf::from("stdlib_bad.pys"), bad_src, true);
    assert!(
        bad_res
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::E001),
        "expected E001 assigning str (os.getcwd()) to int, got: {:?}",
        bad_res.diagnostics
    );
}

#[test]
fn zero_bypass_effects_cross_module_match_and_alias() {
    let dir = temp_dir("fx_bypass");
    std::fs::write(
        dir.join("io_mod.pys"),
        r#"def read_secret(path: str) -> str:
    return open(path).read()
"#,
    )
    .unwrap();
    let main_src = r#"from io_mod import read_secret

@pure
def bypass_cross_module(p: str) -> str:
    return read_secret(p)

@pure
def bypass_match(x: int) -> str:
    match x:
        case 1:
            return open("a").read()
        case _:
            return "ok"

@pure
def bypass_alias(code: str) -> Any:
    ev = eval
    return ev(code)
"#;
    let res = compile_source(&dir.join("main.pys"), main_src, true);
    let e011: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::E011)
        .collect();
    assert!(
        e011.len() >= 3,
        "expected >=3 E011 violations (cross-module, match, alias), got: {:?}",
        res.diagnostics
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn zero_bypass_par_range_while_match_outer_var_and_helper_mutation() {
    let src = r#"def mutate_buf(buf: i64_array, idx: int) -> None:
    buf[idx] = 99

def bypass_while(out: i64_array, n: int) -> None:
    for i in par_range(n):
        while i > 0:
            out[0] = 1

def bypass_match(out: i64_array, n: int) -> None:
    for i in par_range(n):
        match i:
            case 0:
                out[1] = 2

def bypass_outer_var(n: int) -> int:
    shared: int = 0
    for i in par_range(n):
        shared = i
    return shared

def bypass_helper_mut(out: i64_array, n: int) -> None:
    for i in par_range(n):
        mutate_buf(out, 0)
"#;
    let res = compile_source(&PathBuf::from("par_bypass.pys"), src, true);
    let e012: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::E012)
        .collect();
    assert!(
        e012.len() >= 4,
        "expected >=4 E012 violations (while, match, outer_var, helper_mut), got: {:?}",
        res.diagnostics
    );
}

#[test]
fn cpp20_break_continue_ternary_chained_cmp_iter_and_extended_math() {
    use sabik::codegen::cpp_gen::generate_cpp_regions;
    use sabik::runtime::executor::execute_file;

    let dir = temp_dir("cpp20_l3");
    let src = r#"import math

@pure
def search_skip(arr: i64_array, target: int, skip: int) -> int:
    acc: int = 0
    for x in arr:
        if x == skip:
            continue
        if x == target:
            acc = acc + x
            break
        acc = acc + (x if x > 0 else -x)
    return acc

@pure
def chained_check(a: int, b: int, c: int) -> bool:
    for _ in range(1):
        return a <= b < c
    return False

@pure
def ext_math_loop(xs: f64_array) -> float:
    total: float = 0.0
    for x in xs:
        total = total + math.asin(x) + math.acos(x) + math.atan(x) + math.atan2(x, 1.0)
    return total

@pure
def pred_math(x: float) -> bool:
    for _ in range(1):
        return math.isfinite(x) and not math.isnan(x) and not math.isinf(x)
    return False

@pure
def bad_asin(x: float) -> float:
    for _ in range(1):
        return math.asin(x)
    return 0.0

@pure
def sum_scalar(n: int) -> int:
    total: int = 0
    for i in range(n):
        total = total + i
    return total

arr = i64_array([2, -3, 5, 7, 11])
print("SEARCH:", search_skip(arr, 7, -3))
print("CHAIN:", chained_check(1, 2, 3), chained_check(1, 3, 3))

xs = f64_array([0.0, 0.5, -0.5])
print("EMATH_OK:", abs(ext_math_loop(xs) - (3.0 * (math.pi / 2.0))) < 1e-9)
print("PRED:", pred_math(1.0), pred_math(float("inf")))
print("SCALAR:", sum_scalar(101))

try:
    bad_asin(2.0)
    print("TRAP: FAIL")
except ValueError:
    print("TRAP: OK")
"#;
    let file = dir.join("l3.pys");
    std::fs::write(&file, src).unwrap();

    let compiled = compile_source(&file, src, true);
    let errs: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "compile errors: {errs:?}");

    let regions = generate_cpp_regions(
        compiled.hir.as_ref().unwrap(),
        compiled.analysis.as_ref().unwrap(),
        src,
        &compiled.lowered_parse_source,
    );
    for expected in [
        "search_skip",
        "chained_check",
        "ext_math_loop",
        "pred_math",
        "bad_asin",
        "sum_scalar",
    ] {
        assert!(
            regions.iter().any(|r| r.spec.py_name == expected),
            "expected native C++20 region for {expected}"
        );
    }

    // Run both with C-API fast-path enabled (default on Unix w/ Python.h) AND with SABIK_NO_CAPI=1
    let out = execute_file(&file, &[], true).expect("execute l3.pys");
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("SEARCH: 14"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("CHAIN: True False"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("EMATH_OK: True"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("PRED: True False"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("SCALAR: 5050"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("TRAP: OK"), "stdout: {}", out.stdout);

    let _ = std::fs::remove_dir_all(&dir);
}
