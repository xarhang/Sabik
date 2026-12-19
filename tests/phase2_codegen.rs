use sabik::codegen::compiler::{compile_or_load_region, detect_cxx};
use sabik::codegen::cpp_gen::generate_cpp_regions;
use sabik::frontend::compile_source;
use sabik::project::config::TargetCpu;
use sabik::runtime::executor::execute_file;
use std::path::Path;

#[test]
fn hot_loop_pys_verifies_bit_exact_math_bigint_overflow_structs_and_zero_copy() {
    let path = Path::new("examples/hot_loop.pys");
    let out = execute_file(path, &[], false).unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);

    // 1. Exact int64 native sum_sq(2_000_000)
    assert!(out.stdout.contains("sum_sq(2000000): 2666664666667000000"));
    // 2. Overflow at n=10_000_000 transparently falls back to exact Python BigInt!
    assert!(out.stdout.contains("sum_sq_bigint: 333333283333335000000"));
    // 3. Zero-copy f64_array dot product
    assert!(out.stdout.contains("dot_f64: 100000.0"));
    // 4. Moat #1: Packed C++20 struct lowering on scalar `interface Point`
    assert!(out.stdout.contains("struct_loop: 50000.0"));
    // 5. Python-exact negative floor division & modulo: (-7 // 2 == -4, -7 % 2 == 1 -> -399)
    assert!(out.stdout.contains("neg_divmod: -399"));
    // 6. IEEE-754 float parity (`-ffp-contract=off`): 0.1 * 10 + -1 == 0.0 (not 5.55e-17!)
    assert!(out.stdout.contains("fma_zero: 0.0"));
    // 7. Banker's rounding (`std::llrint`): round(2.5) == 2, round(3.5) == 4
    assert!(out.stdout.contains("banker_round: 2 4"));
    // 8. Bit-shift overflow `1 << 65` -> exact Python BigInt
    assert!(out.stdout.contains("shift_bigint: 36893488147419103232"));
    // 9. Zero-copy `PyUnicode_AsUTF8AndSize`: 'A'(65)+'B'(66)+'C'(67) = 198
    assert!(out.stdout.contains("str_bytes: 198"));
}

#[test]
fn safe_traps_raise_python_exceptions_never_segfault() {
    let src = r#"
@pure
def div_zero(a: int, b: int) -> int:
    r = 0
    for i in range(1):
        r = a // b
    return r

@pure
def oob_read(arr: i64_array, idx: int) -> int:
    r = 0
    for i in range(1):
        r = arr[idx]
    return r

@pure
def neg_shift(a: int, b: int) -> int:
    r = 0
    for i in range(1):
        r = a << b
    return r

caught = []
try:
    div_zero(10, 0)
except ZeroDivisionError as e:
    caught.append("ZeroDivisionError")

try:
    oob_read(i64_array([1, 2, 3]), 99)
except IndexError as e:
    caught.append("IndexError")

try:
    neg_shift(1, -3)
except ValueError as e:
    caught.append("ValueError")

# INT64_MIN // -1 must fall back to Python BigInt (9223372036854775808), never SIGFPE!
min_div = div_zero(-9223372036854775808, -1)
print("TRAPS:", caught, "MIN_DIV:", min_div)
assert caught == ["ZeroDivisionError", "IndexError", "ValueError"]
assert min_div == 9223372036854775808
"#;
    let tmp = std::env::temp_dir().join(format!("pys_traps_{}.pys", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("MIN_DIV: 9223372036854775808"));
}

static CXX_ENV_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[test]
fn per_region_cache_hits_when_caller_changes_and_portable_builds_cleanly() {
    let _guard = CXX_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    if detect_cxx().is_none() {
        return;
    }
    let src1 = "@pure\ndef kernel(n: int) -> int:\n    s = 0\n    for i in range(n):\n        s += i\n    return s\nprint(kernel(10))\n";
    let src2 = "@pure\ndef kernel(n: int) -> int:\n    s = 0\n    for i in range(n):\n        s += i\n    return s\nprint('edited caller', kernel(20))\n";

    let c1 = compile_source(Path::new("cache_a.pys"), src1, false);
    let r1 = generate_cpp_regions(
        c1.hir.as_ref().unwrap(),
        c1.analysis.as_ref().unwrap(),
        src1,
        &c1.lowered_parse_source,
    );
    let _art1 = compile_or_load_region(&r1[0], TargetCpu::Portable)
        .unwrap()
        .unwrap();

    // Editing caller (`src2`) MUST hit the precompiled `.so` cache for `kernel` (0ms recompile!)
    let c2 = compile_source(Path::new("cache_b.pys"), src2, false);
    let r2 = generate_cpp_regions(
        c2.hir.as_ref().unwrap(),
        c2.analysis.as_ref().unwrap(),
        src2,
        &c2.lowered_parse_source,
    );
    let art2 = compile_or_load_region(&r2[0], TargetCpu::Portable)
        .unwrap()
        .unwrap();
    assert!(
        art2.cache_hit,
        "Expected 0ms per-region cache hit when only caller changed!"
    );
}

#[test]
fn graceful_tier3_fallback_works_when_no_cxx_compiler_available() {
    let _guard = CXX_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner());
    let prev = std::env::var("PYS_NO_CXX").ok();
    std::env::set_var("PYS_NO_CXX", "1");
    assert!(detect_cxx().is_none());

    let src = "@pure\ndef unique_nocxx_fn(n: int) -> int:\n    s = 0\n    for i in range(n):\n        s += i\n    return s\nprint('NOCXX_OK:', unique_nocxx_fn(100))\n";
    let tmp = std::env::temp_dir().join(format!("pys_nocxx_{}.pys", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    match prev {
        Some(v) => std::env::set_var("PYS_NO_CXX", v),
        None => std::env::remove_var("PYS_NO_CXX"),
    }

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("NOCXX_OK: 4950"));
}

#[test]
fn par_range_multicore_and_static_inline_helper_compile_and_match_python() {
    let src = r#"
@pure
def square_helper(x: int) -> int:
    return x * x

@pure
def par_sum_squares(n: int) -> int:
    acc = 0
    for i in par_range(n):
        acc += square_helper(i)
    return acc

@pure
def par_fill(out: i64_array, n: int) -> int:
    for i in par_range(n):
        out[i] = square_helper(i)
    return len(out)

arr = i64_array([0] * 30000)
n_filled = par_fill(arr, 30000)
total = par_sum_squares(30000)
expected = sum(i * i for i in range(30000))
print("PAR_OK:", total == expected, n_filled, arr[12345])
assert total == expected
assert arr[12345] == 12345 * 12345
"#;
    // Verify generated C++20 contains real `std::thread` and `static inline` helper!
    let c = compile_source(Path::new("par_inline.pys"), src, false);
    assert!(c.diagnostics.is_empty(), "diags: {:?}", c.diagnostics);
    let regions = generate_cpp_regions(
        c.hir.as_ref().unwrap(),
        c.analysis.as_ref().unwrap(),
        src,
        &c.lowered_parse_source,
    );
    let par_reg = regions
        .iter()
        .find(|r| r.spec.py_name == "par_sum_squares")
        .expect("par_sum_squares should compile to C++20");
    assert!(
        par_reg.cpp_source.contains("std::thread"),
        "Expected std::thread in par_range C++20 codegen"
    );
    assert!(
        par_reg
            .cpp_source
            .contains("static inline int64_t pys_helper_square_helper"),
        "Expected static inline helper inlining in C++20 codegen"
    );

    let tmp = std::env::temp_dir().join(format!("pys_par_inline_{}.pys", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("PAR_OK: True 30000 152399025"));
}

#[test]
fn list_of_interface_structs_lowers_to_contiguous_cpp20_slice() {
    let src = r#"
interface Point:
    x: float
    y: float
    weight: int

@pure
def sum_weighted_points(pts: list[Point]) -> float:
    acc = 0.0
    for i in range(len(pts)):
        p = pts[i]
        acc += (p["x"] + p["y"]) * float(p["weight"])
    return acc

pts: list[Point] = [
    {"x": 1.5, "y": 2.5, "weight": 2},
    {"x": 3.0, "y": 4.0, "weight": 3},
]
print("SLICE_STRUCT_OK:", sum_weighted_points(pts))
"#;
    let c = compile_source(Path::new("slice_struct.pys"), src, false);
    assert!(c.diagnostics.is_empty(), "diags: {:?}", c.diagnostics);
    let regions = generate_cpp_regions(
        c.hir.as_ref().unwrap(),
        c.analysis.as_ref().unwrap(),
        src,
        &c.lowered_parse_source,
    );
    let reg = regions
        .iter()
        .find(|r| r.spec.py_name == "sum_weighted_points")
        .expect("list[Point] function should compile to C++20");
    assert!(reg.cpp_source.contains("PysSliceStruct_Point"));

    let tmp = std::env::temp_dir().join(format!("pys_slice_struct_{}.pys", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    // (1.5+2.5)*2 + (3.0+4.0)*3 = 8.0 + 21.0 = 29.0
    assert!(out.stdout.contains("SLICE_STRUCT_OK: 29.0"));
}

#[test]
fn hoisted_range_proof_matches_cpython_and_preserves_bigint_overflow() {
    let src = r#"
@pure
def sum_sq(n: int) -> int:
    acc = 0
    for i in range(n):
        acc += i * i
    return acc

@pure
def sum_neg_range(a: int, b: int) -> int:
    acc = 0
    for i in range(a, b):
        acc += i * i - i
    return acc

@pure
def par_sum_sq(n: int) -> int:
    acc = 0
    for i in par_range(n):
        acc += i * i
    return acc

@pure
def sum_empty_min() -> int:
    acc = 0
    lo = -9223372036854775808
    for i in range(lo, lo):
        acc += i
    return acc

print("R1:", sum_sq(2000000))
print("R2:", sum_sq(5000000))
print("R3:", sum_neg_range(-1000, 1000))
print("R4:", par_sum_sq(2000000))
print("R5:", sum_empty_min())
"#;
    let c = compile_source(Path::new("hoisted_proof.pys"), src, false);
    assert!(c.diagnostics.is_empty(), "diags: {:?}", c.diagnostics);
    let regions = generate_cpp_regions(
        c.hir.as_ref().unwrap(),
        c.analysis.as_ref().unwrap(),
        src,
        &c.lowered_parse_source,
    );
    let reg = regions
        .iter()
        .find(|r| r.spec.py_name == "sum_sq")
        .expect("sum_sq should compile to C++20");
    assert!(
        reg.cpp_source.contains("__SIZEOF_INT128__"),
        "Expected hoisted __SIZEOF_INT128__ range proof in sum_sq"
    );

    let tmp = std::env::temp_dir().join(format!("pys_hoisted_proof_{}.pys", std::process::id()));
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);

    // Cross-check exact BigInt sums formula: n*(n-1)*(2n-1)//6
    // n=2_000_000 -> 2666664666667000000
    // n=5_000_000 -> 41666654166667500000 (exceeds int64_t!)
    assert!(
        out.stdout.contains("R1: 2666664666667000000"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("R2: 41666654166667500000"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("R3: 666668000"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("R4: 2666664666667000000"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("R5: 0"), "stdout: {}", out.stdout);
}
