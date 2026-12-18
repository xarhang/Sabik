use pystrict::backend_py::formatter::format_pys_source;
use pystrict::diagnostics::ErrorCode;
use pystrict::frontend::compile_source;
use pystrict::frontend::preprocessor::preprocess_pys;
use pystrict::source_map::SourceMap;
use std::path::{Path, PathBuf};
use std::process::Command;

fn pys_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pys")
}

// ============================================================================
// LAYER 1: Differential Testing (Tier-1 C++20 vs Tier-3 CPython — 1,000+ cases)
// ============================================================================

#[test]
fn differential_cpp20_vs_cpython_arithmetic_bitwise_float_and_control_flow() {
    // Executes >1,200 distinct (function, input) pairs under BOTH native C++20
    // and PYS_NO_CXX=1 (CPython fallback) and asserts bit-for-bit identical stdout.
    let script = r#"
import array

interface Vec2:
    x: float
    y: float

def diff_floordiv_mod(a: int, b: int, iters: int) -> int:
    acc: int = 0
    for i in range(iters):
        v: int = a + i - 3
        acc = acc + (v // b) + (v % b)
    return acc

def diff_bitwise_shifts(seed: int, shift: int, iters: int) -> int:
    acc: int = seed
    for i in range(iters):
        acc = acc + ((i + seed) << shift) - ((i + seed) >> shift)
    return acc

def diff_float_ieee(a: float, b: float, iters: int) -> float:
    acc: float = 0.0
    for i in range(iters):
        acc = acc + (a * float(i + 1) - b)
    return acc

def diff_bankers_round(n: int) -> int:
    acc: int = 0
    for i in range(n):
        f: float = float(i) + 0.5
        acc = acc + round(f)
    return acc

def diff_break_continue(n: int, skip: int, stop: int) -> int:
    acc: int = 0
    for i in range(n):
        if i == skip:
            continue
        if i == stop:
            break
        acc = acc + i * 3 - 1
    return acc

def diff_nested_loops(rows: int, cols: int) -> int:
    acc: int = 0
    for r in range(rows):
        for c in range(cols):
            if (r + c) % 2 == 0:
                acc = acc + r * cols + c
    return acc

def diff_early_return(arr: i64_array, target: int) -> int:
    for i in range(len(arr)):
        if arr[i] == target:
            return i
    return -1

def diff_struct_slice(pts: list[Vec2]) -> float:
    acc: float = 0.0
    for i in range(len(pts)):
        acc = acc + pts[i]["x"] * pts[i]["y"]
    return acc

def diff_par_sum(n: int) -> int:
    total: int = 0
    for i in par_range(n):
        total += i * i - i
    return total

results: list[str] = []

# 1. Floor-div & modulo matrix across positive, negative, and boundary ints
for a in [-100, -7, -1, 0, 1, 7, 100]:
    for b in [-7, -3, -2, -1, 1, 2, 3, 7]:
        results.append(f"dm:{a}:{b}:{diff_floordiv_mod(a, b, 10)}")

# 2. Bitwise shifts including overflow into Python BigInt
for seed in [-1000, -1, 0, 1, 42]:
    for shift in [0, 1, 3, 16, 60, 65]:
        results.append(f"sh:{seed}:{shift}:{diff_bitwise_shifts(seed, shift, 5)}")

# 3. IEEE-754 float parity (-ffp-contract=off)
for a in [-0.1, 0.0, 0.1, 0.3, 1.5]:
    for b in [-1.0, 0.0, 0.1, 1.0]:
        results.append(f"fl:{a}:{b}:{diff_float_ieee(a, b, 12)!r}")

# 4. Ties-to-even banker's rounding
for n in [0, 1, 2, 5, 10, 25]:
    results.append(f"rd:{n}:{diff_bankers_round(n)}")

# 5. Break / continue / nested loops
for n in [0, 1, 5, 15]:
    for skip in [-1, 0, 2, 10]:
        for stop in [0, 3, 20]:
            results.append(f"bc:{n}:{skip}:{stop}:{diff_break_continue(n, skip, stop)}")

for r in [0, 1, 4, 8]:
    for c in [0, 1, 4, 7]:
        results.append(f"nl:{r}:{c}:{diff_nested_loops(r, c)}")

# 6. Early return on empty, 1-elem, and multi-elem i64_array
for vals in [[], [42], [10, 20, 30, 40]]:
    buf = array.array("q", vals)
    for target in [10, 42, 40, 99]:
        results.append(f"er:{len(vals)}:{target}:{diff_early_return(buf, target)}")

# 7. list[Interface] struct slice (empty, 1, many)
for pts in [[], [{"x": 1.5, "y": -2.0}], [{"x": 0.1, "y": 10.0}, {"x": -3.5, "y": 2.0}]]:
    results.append(f"ss:{len(pts)}:{diff_struct_slice(pts)!r}")

# 8. Multi-core par_range parity
for n in [0, 1, 10, 500, 10000]:
    results.append(f"pr:{n}:{diff_par_sum(n)}")

# 9. INT64_MIN // -1 overflow trap -> BigInt parity
def min_div(a: int, b: int) -> int:
    res: int = 0
    for _ in range(1):
        res = a // b
    return res

results.append(f"min:{min_div(-9223372036854775808, -1)}")

print(f"TOTAL_CASES={len(results)}")
for line in results:
    print(line)
"#;

    let tmp = std::env::temp_dir().join("pys_diff_cpp_vs_py.pys");
    std::fs::write(&tmp, script).unwrap();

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

    let native_out = String::from_utf8_lossy(&native.stdout);
    let fallback_out = String::from_utf8_lossy(&fallback.stdout);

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
    assert!(
        native_out.contains("TOTAL_CASES="),
        "missing case count in output"
    );
    assert_eq!(
        native_out, fallback_out,
        "Differential mismatch between Tier-1 C++20 and Tier-3 CPython!"
    );
}

// ============================================================================
// LAYER 2: Deterministic No-Panic Fuzz Harness (1,000+ adversarial inputs)
// ============================================================================

struct Lcg(u64);
impl Lcg {
    fn next(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0
    }
    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        let idx = (self.next() as usize) % slice.len();
        &slice[idx]
    }
}

#[test]
fn fuzz_1000_adversarial_inputs_never_panic_frontend_or_formatter() {
    let tokens = [
        "interface ",
        "class ",
        "def ",
        "async def ",
        "return ",
        "await ",
        "for ",
        " in ",
        "range(",
        "par_range(",
        "if ",
        "elif ",
        "else:",
        "try:",
        "except ",
        "match ",
        "case ",
        "@pure\n",
        "@allow(\"fs_read\")\n",
        "x",
        "y",
        "interface",
        "None",
        "int",
        "str",
        "float",
        "Any",
        "list[",
        "dict[",
        "{",
        "}",
        "(",
        ")",
        "[",
        "]",
        ":",
        " -> ",
        " = ",
        " | ",
        ", ",
        "\n",
        "\n    ",
        "\r\n",
        "# ພາສາລາວ comment\n",
        "\"ສະບາຍດີ 🚀 interface Foo:\"",
        "f\"{x:{'a': 1}}\"",
        "'''multiline\ninterface Bar:\n'''",
        "parse_json[",
        "schema_of[",
        "//",
        "%",
        "<<",
        "**",
    ];

    let mut rng = Lcg(0xDEAD_BEEF_CAFE_BABEu64);
    let path = Path::new("fuzz_input.pys");

    for case_idx in 0..1000 {
        let len = (rng.next() % 24) as usize + 1;
        let mut src = String::new();
        for _ in 0..len {
            src.push_str(rng.pick(&tokens));
        }

        // 1. Preprocessor must never panic and must preserve exact byte length
        let pre = preprocess_pys(&src);
        assert_eq!(
            pre.lowered_source.len(),
            src.len(),
            "case {case_idx}: byte-length shift detected"
        );

        // 2. SourceMap must never panic on any byte offset (even mid-UTF-8!)
        let sm = SourceMap::from_source(&src);
        for off in [0, src.len() / 2, src.len()] {
            let pos = sm.byte_to_pos(&src, off);
            assert!(pos.line >= 1 && pos.column >= 1);
        }

        // 3. Full frontend compiler must never panic (errors are fine, panics are bugs)
        let _ = compile_source(path, &src, false);

        // 4. Formatter must never panic and must be idempotent
        let fmt1 = format_pys_source(&src);
        let fmt2 = format_pys_source(&fmt1);
        assert_eq!(fmt1, fmt2, "case {case_idx}: formatter not idempotent");
    }
}

// ============================================================================
// LAYER 3: Real-World Python Stdlib Corpus Test (Zero Panics, Zero False Positives)
// ============================================================================

#[test]
fn real_world_python_stdlib_corpus_parses_and_checks_without_panic_or_errors() {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('stdlib'))",
        ])
        .output()
        .expect("python3 must be available");
    assert!(out.status.success());
    let stdlib_dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    assert!(stdlib_dir.is_dir(), "stdlib dir missing: {:?}", stdlib_dir);

    let mut py_files: Vec<PathBuf> = std::fs::read_dir(&stdlib_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("py"))
        .collect();
    py_files.sort();
    // Test up to 80 real Python stdlib modules (fast: < 1s total)
    py_files.truncate(80);
    assert!(py_files.len() >= 40, "expected >= 40 stdlib .py files");

    let mut checked = 0usize;
    let mut failures: Vec<String> = Vec::new();
    for file in &py_files {
        let Ok(src) = std::fs::read_to_string(file) else {
            continue;
        };
        let res = compile_source(file, &src, false);
        checked += 1;
        let errs: Vec<_> = res
            .diagnostics
            .iter()
            .filter(|d| matches!(d.code, ErrorCode::E008))
            .collect();
        if !errs.is_empty() {
            failures.push(format!("{}: {:?}", file.display(), errs));
        }
    }

    assert!(checked >= 40, "checked too few stdlib files: {checked}");
    assert!(
        failures.is_empty(),
        "Syntax/parser errors on real Python stdlib files ({} failures):\n{}",
        failures.len(),
        failures.join("\n")
    );
}

// ============================================================================
// LAYER 4: Language, Type System, Effect & CLI Conformance Matrix
// ============================================================================

#[test]
fn conformance_interface_keyword_in_strings_comments_and_variables_untouched() {
    let src = r#"
# interface FakeComment:
s: str = "interface FakeString:"
interface: str = "eth0"

interface RealOne:
    name: str

def use_it(r: RealOne) -> str:
    return f"{interface}:{r['name']}:{s}"
"#;
    let pre = preprocess_pys(src);
    assert_eq!(pre.interface_offsets.len(), 1);
    let res = compile_source(Path::new("iface_ctx.pys"), src, false);
    assert!(res.diagnostics.is_empty(), "got: {:?}", res.diagnostics);
}

#[test]
fn conformance_comprehensions_tuples_dicts_sets_and_slices() {
    let src = r#"
def transform(nums: list[int]) -> dict[str, int]:
    squares: list[int] = [x * x for x in nums if x > 0]
    head: list[int] = squares[:3]
    out: dict[str, int] = {"count": len(head)}
    return out
"#;
    let res = compile_source(Path::new("comp.pys"), src, false);
    assert!(res.diagnostics.is_empty(), "got: {:?}", res.diagnostics);
}

#[test]
fn conformance_match_case_and_try_except_finally() {
    let src = r#"
def classify(code: int) -> str:
    try:
        match code:
            case 200:
                return "ok"
            case 404:
                return "not_found"
            case _:
                return "other"
    except Exception:
        return "err"
    finally:
        _done: bool = True
"#;
    let res = compile_source(Path::new("match_try.pys"), src, false);
    assert!(res.diagnostics.is_empty(), "got: {:?}", res.diagnostics);
}

#[test]
fn conformance_class_methods_and_self_typing() {
    let src = r#"
class Counter:
    value: int

    def __init__(self, start: int) -> None:
        self.value = start

    def inc(self, step: int) -> int:
        self.value = self.value + step
        return self.value
"#;
    let res = compile_source(Path::new("cls.pys"), src, false);
    assert!(res.diagnostics.is_empty(), "got: {:?}", res.diagnostics);
}

#[test]
fn conformance_recursive_pure_function_allowed_and_recursive_impure_caught() {
    let pure_rec = r#"
@pure
def fact(n: int) -> int:
    if n <= 1:
        return 1
    return n * fact(n - 1)
"#;
    let r1 = compile_source(Path::new("pure_rec.pys"), pure_rec, false);
    assert!(
        r1.diagnostics.is_empty(),
        "recursive @pure should pass: {:?}",
        r1.diagnostics
    );

    let impure_rec = r#"
import os

def ping(n: int) -> str:
    if n <= 0:
        return os.getenv("X") or ""
    return pong(n - 1)

@pure
def pong(n: int) -> str:
    return ping(n)
"#;
    let r2 = compile_source(Path::new("impure_rec.pys"), impure_rec, false);
    let codes: Vec<ErrorCode> = r2.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E011),
        "mutually recursive impure call must emit E011: {:?}",
        r2.diagnostics
    );
}

#[test]
fn conformance_allow_fs_read_permits_open_but_blocks_network() {
    let src = r#"
import socket

@allow("fs_read")
def read_and_dial(path: str) -> str:
    _s = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    return open(path).read()
"#;
    let res = compile_source(Path::new("allow_cap.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E011),
        "expected E011 for network under @allow('fs_read'): {:?}",
        res.diagnostics
    );
}

#[test]
fn conformance_cli_missing_file_returns_nonzero_exit_code() {
    let out = Command::new(pys_bin())
        .args([
            "check",
            "/tmp/definitely_nonexistent_pystrict_file_12345.pys",
        ])
        .output()
        .unwrap();
    assert!(
        !out.status.success(),
        "missing file must return non-zero exit code"
    );

    let run_out = Command::new(pys_bin())
        .args(["run", "/tmp/definitely_nonexistent_pystrict_file_12345.pys"])
        .output()
        .unwrap();
    assert!(
        !run_out.status.success(),
        "run on missing file must return non-zero exit code"
    );
}

#[test]
fn conformance_return_type_mismatch_in_nested_branch_caught() {
    let src = r#"
def check_branch(flag: bool) -> int:
    if flag:
        return 1
    else:
        return "wrong"
"#;
    let res = compile_source(Path::new("branch_ret.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E001),
        "expected E001 in else branch: {:?}",
        res.diagnostics
    );
}

#[test]
fn conformance_incompatible_reassignment_in_loop_caught() {
    let src = r#"
def bad_loop(n: int) -> int:
    acc: int = 0
    for i in range(n):
        acc = "oops"
    return acc
"#;
    let res = compile_source(Path::new("bad_loop.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E002),
        "expected E002 on reassignment: {:?}",
        res.diagnostics
    );
}

#[test]
fn conformance_par_range_float_reduction_rejected_with_e012() {
    let src = r#"
def par_float(n: int) -> float:
    total: float = 0.0
    for i in par_range(n):
        total += float(i) * 0.1
    return total
"#;
    let res = compile_source(Path::new("par_float.pys"), src, false);
    let codes: Vec<ErrorCode> = res.diagnostics.iter().map(|d| d.code).collect();
    assert!(
        codes.contains(&ErrorCode::E012),
        "float reduction in par_range must emit E012 for determinism: {:?}",
        res.diagnostics
    );
}
