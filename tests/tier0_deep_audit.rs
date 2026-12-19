use sabik::codegen::compiler::detect_cxx;
use sabik::codegen::cpp_gen::generate_cpp_regions;
use sabik::frontend::compile_source;
#[cfg(feature = "embedded")]
use sabik::runtime::embedded_py::execute_embedded;
use sabik::runtime::executor::execute_file;
use sabik::runtime::sandbox::{execute_in_sandbox, SandboxPolicy};
use std::process::Command;

fn pys_bin() -> &'static str {
    env!("CARGO_BIN_EXE_sabik")
}

// ============================================================================
// TIER-0 AUDIT #1: C++20 UB & Semantic Parity (abs(INT64_MIN), range step=0,
// int(NaN/Inf/1e30), float % float, literal -9223372036854775808, UBSan check)
// ============================================================================

#[test]
fn tier0_cpp20_abs_min_range_zero_step_int_nan_float_mod_and_ubsan() {
    let src = r#"
def abs_loop(x: int) -> int:
    res: int = 0
    for _ in range(1):
        res = abs(x)
    return res

def zero_step_loop(n: int, step: int) -> int:
    acc: int = 0
    for i in range(0, n, step):
        acc = acc + i
    return acc

def int_cast_loop(x: float) -> int:
    res: int = 0
    for _ in range(1):
        res = int(x)
    return res

def float_mod_loop(a: float, b: float) -> float:
    res: float = 0.0
    for _ in range(1):
        res = a % b
    return res

def literal_i64_min(x: int) -> int:
    res: int = 0
    for _ in range(1):
        res = (-9223372036854775808) + x
    return res

print("ABS_MIN:", abs_loop(-9223372036854775808))

try:
    zero_step_loop(5, 0)
except ValueError:
    print("RANGE_ZERO_STEP: ValueError")

try:
    int_cast_loop(float("nan"))
except ValueError:
    print("INT_NAN: ValueError")

print("INT_HUGE:", int_cast_loop(1e30))
print("FMOD:", repr(float_mod_loop(1.5, -0.4)), repr(float_mod_loop(-1.5, 0.4)))
try:
    float_mod_loop(1.5, 0.0)
except ZeroDivisionError:
    print("FMOD_ZERO: ZeroDivisionError")

print("LIT_MIN:", literal_i64_min(8))
"#;
    let tmp = std::env::temp_dir().join("pys_tier0_semantics.pys");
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
    let n_out = String::from_utf8_lossy(&native.stdout);
    let f_out = String::from_utf8_lossy(&fallback.stdout);
    assert!(n_out.contains("ABS_MIN: 9223372036854775808"));
    assert!(n_out.contains("RANGE_ZERO_STEP: ValueError"));
    assert!(n_out.contains("INT_NAN: ValueError"));
    assert!(n_out.contains("FMOD_ZERO: ZeroDivisionError"));
    assert!(n_out.contains("LIT_MIN: -9223372036854775800"));
    assert_eq!(n_out, f_out, "Native C++20 diverged from CPython!");

    // Also compile emitted regions under ASan+UBSan and exercise INT64_MIN abs & NaN int() directly
    if detect_cxx().is_some() {
        let comp = compile_source(&tmp, src, false);
        let regions = generate_cpp_regions(
            comp.hir.as_ref().unwrap(),
            comp.analysis.as_ref().unwrap(),
            src,
            &comp.lowered_parse_source,
        );
        let abs_region = regions
            .iter()
            .find(|r| r.spec.py_name == "abs_loop")
            .expect("abs_loop should compile natively");
        let driver = r#"
int main() {
    PysTrapInfo t{0,0,0};
    pys_native_abs_loop(INT64_MIN, &t);
    if (t.status != PYS_TRAP_OVERFLOW) return 1;
    t = {0,0,0};
    pys_cast_f64_to_i64(NAN, &t, 1, 1);
    if (t.status != PYS_TRAP_VALUE_ERR) return 2;
    t = {0,0,0};
    if (pys_pymod_f64(1.5, 0.0, &t, 1, 1) != 0.0 || t.status != PYS_TRAP_ZERO_DIV) return 3;
    return 0;
}
"#;
        let dir = std::env::temp_dir().join(format!("pys_tier0_ubsan_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let cpp = dir.join("test.cpp");
        let bin = dir.join("test_bin");
        std::fs::write(&cpp, format!("{}\n{}", abs_region.cpp_source, driver)).unwrap();

        let cc = Command::new("g++")
            .args([
                "-std=c++20",
                "-O2",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
            ])
            .arg(&cpp)
            .arg("-o")
            .arg(&bin)
            .output()
            .unwrap();
        assert!(
            cc.status.success(),
            "UBSan compile failed: {}",
            String::from_utf8_lossy(&cc.stderr)
        );
        let run = Command::new(&bin).output().unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            run.status.success(),
            "UBSan runtime failure: {}",
            String::from_utf8_lossy(&run.stderr)
        );
    }

    let _ = std::fs::remove_file(&tmp);
}

// ============================================================================
// TIER-0 AUDIT #2: Non-ASCII Lao/Emoji String Indexing Parity
// ============================================================================

#[test]
fn tier0_non_ascii_lao_string_indexing_matches_cpython() {
    let src = r#"
def first_codepoint(s: str) -> int:
    acc: int = 0
    for i in range(1):
        acc = ord(s[i])
    return acc

print("ASCII:", first_codepoint("ABC"))
print("LAO:", first_codepoint("ສະບາຍດີ"))
"#;
    let tmp = std::env::temp_dir().join("pys_tier0_lao_str.pys");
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
        "stderr: {}",
        String::from_utf8_lossy(&native.stderr)
    );
    let n_out = String::from_utf8_lossy(&native.stdout);
    let f_out = String::from_utf8_lossy(&fallback.stdout);
    assert!(n_out.contains("ASCII: 65"));
    assert!(
        n_out.contains("LAO: 3754"),
        "Expected Lao ord('ສ')==3754, got {n_out}"
    );
    assert_eq!(n_out, f_out);
}

// ============================================================================
// TIER-0 AUDIT #3: Buffer Bridge Validation (itemsize=8, readonly, strided)
// ============================================================================

#[test]
fn tier0_buffer_bridge_rejects_wrong_itemsize_and_readonly_write_and_handles_strided() {
    let src = r#"
import array

def sum_i64(arr: i64_array) -> int:
    total: int = 0
    for i in range(len(arr)):
        total = total + arr[i]
    return total

def zero_first(arr: i64_array) -> int:
    for i in range(1):
        arr[i] = 0
    return arr[0]

# 1. Wrong itemsize (`array('b')` is 1 byte, NOT 8 bytes!) must raise TypeError, never heap OOB read!
small = array.array("b", [1, 2, 3, 4])
try:
    sum_i64(small)
    print("BAD_ITEMSIZE_ACCEPTED")
except TypeError:
    print("WRONG_ITEMSIZE: TypeError")

# 2. Valid read-only 64-bit memoryview works safely for read-only loop
ro_bytes = bytes(array.array("q", [10, 20, 30]))
ro_mv = memoryview(ro_bytes).cast("q")
print("RO_SUM:", sum_i64(ro_mv))

# 3. Mutating a read-only buffer must raise TypeError, never segfault!
try:
    zero_first(ro_mv)
    print("RO_MUTATED_UNSAFELY")
except TypeError:
    print("RO_MUTATE: TypeError")

# 4. Strided non-contiguous memoryview (`[::2]`) falls back safely matching Python
rw_buf = array.array("q", [1, 99, 2, 99, 3, 99])
strided = memoryview(rw_buf)[::2]
print("STRIDED_SUM:", sum_i64(strided))
"#;
    let tmp = std::env::temp_dir().join("pys_tier0_buf_bridge.pys");
    std::fs::write(&tmp, src).unwrap();

    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout.contains("WRONG_ITEMSIZE: TypeError"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("RO_SUM: 60"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("RO_MUTATE: TypeError"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("STRIDED_SUM: 6"),
        "stdout: {}",
        out.stdout
    );
}

// ============================================================================
// TIER-0 AUDIT #4: Multi-Process 8-Way Cold-Cache Atomic `.so` Compilation
// ============================================================================

#[test]
fn tier0_multiprocess_8_way_cold_cache_atomic_so_stress() {
    let tag = std::process::id();
    let src = format!(
        "def mp_cold_{tag}(n: int) -> int:\n    s: int = 0\n    for i in range(n):\n        s = s + i * 2 + {tag}\n    return s\nprint(mp_cold_{tag}(100))\n"
    );
    let tmp = std::env::temp_dir().join(format!("pys_tier0_mp_{tag}.pys"));
    std::fs::write(&tmp, src).unwrap();

    let mut children = Vec::new();
    for _ in 0..8 {
        children.push(
            Command::new(pys_bin())
                .args(["run", tmp.to_str().unwrap()])
                .stdout(std::process::Stdio::piped())
                .stderr(std::process::Stdio::piped())
                .spawn()
                .unwrap(),
        );
    }

    let mut outputs = Vec::new();
    for child in children {
        let out = child.wait_with_output().unwrap();
        assert!(
            out.status.success(),
            "Concurrent child process failed! stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        outputs.push(String::from_utf8_lossy(&out.stdout).to_string());
    }
    let _ = std::fs::remove_file(&tmp);
    assert!(outputs.iter().all(|o| o == &outputs[0]));
}

// ============================================================================
// TIER-0 AUDIT #5: Runtime Validation for dict[K, V], list[User], and bytes
// ============================================================================

#[test]
fn tier0_parse_json_recursive_dict_list_union_and_bytes_validation() {
    let src = r#"
interface User:
    name: str
    age: int

errs: int = 0
for bad in [
    '{"a": "not_int"}',
    '{"a": true}',
]:
    try:
        _d: dict[str, int] = parse_json[dict[str, int]](bad)
    except TypeError:
        errs = errs + 1

try:
    _users: list[User] = parse_json[list[User]]('[{"name": "Ada", "age": 30}, {"name": "Bad", "age": "nope"}]')
except TypeError:
    errs = errs + 1

def takes_bytes(b: bytes) -> int:
    return len(b)

ok_dict: dict[str, int] = parse_json[dict[str, int]]('{"x": 10, "y": 20}')
ok_opt: User | None = parse_json[User | None]('null')
print(f"VALIDATION_OK errs={errs} sum={ok_dict['x'] + ok_dict['y']} opt={ok_opt} bytes={takes_bytes(b'abc')}")
"#;
    let tmp = std::env::temp_dir().join("pys_tier0_validation.pys");
    std::fs::write(&tmp, src).unwrap();
    let out = execute_file(&tmp, &[], false).unwrap();
    let _ = std::fs::remove_file(&tmp);

    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(
        out.stdout
            .contains("VALIDATION_OK errs=3 sum=30 opt=None bytes=3"),
        "stdout: {}",
        out.stdout
    );
}

// ============================================================================
// TIER-0 AUDIT #6: Linux Sandbox Seccomp (`socketpair`, `RLIMIT_FSIZE`, signals, concurrency)
// ============================================================================

#[cfg(target_os = "linux")]
#[test]
fn tier0_linux_sandbox_seccomp_socketpair_rlimit_fsize_signal_and_concurrency() {
    // 1. socketpair() blocked even without TCP/UDP connect
    let sp_src = r#"
import socket
try:
    a, b = socket.socketpair()
    a.close()
    b.close()
    print("SOCKETPAIR_ALLOWED")
except OSError:
    print("SOCKETPAIR_BLOCKED")
"#;
    let sp_file = std::env::temp_dir().join("pys_tier0_sbx_sp.pys");
    std::fs::write(&sp_file, sp_src).unwrap();
    let policy = SandboxPolicy::default();
    let sp_out = execute_in_sandbox(&sp_file, &[], &policy, false).unwrap();
    let _ = std::fs::remove_file(&sp_file);
    assert_eq!(sp_out.exit_code, 0, "stderr: {}", sp_out.stderr);
    assert!(
        sp_out.stdout.contains("SOCKETPAIR_BLOCKED"),
        "stdout: {}",
        sp_out.stdout
    );

    // 2. RLIMIT_FSIZE stops disk-fill bomb even inside --allow-write
    let wdir = std::env::temp_dir().join(format!("pys_tier0_fsize_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&wdir);
    std::fs::create_dir_all(&wdir).unwrap();
    let big_file = wdir.join("bomb.bin");
    let fsize_src = format!(
        "with open({:?}, 'wb') as f:\n    f.write(b'A' * (80 * 1024 * 1024))\nprint('WROTE_80MB')\n",
        big_file.to_string_lossy()
    );
    let fsize_script = std::env::temp_dir().join("pys_tier0_fsize.pys");
    std::fs::write(&fsize_script, fsize_src).unwrap();
    let w_policy = SandboxPolicy {
        allow_write: vec![wdir.clone()],
        ..SandboxPolicy::default()
    };
    let fsize_out = execute_in_sandbox(&fsize_script, &[], &w_policy, false).unwrap();
    let _ = std::fs::remove_file(&fsize_script);
    let _ = std::fs::remove_dir_all(&wdir);
    assert!(
        !fsize_out.stdout.contains("WROTE_80MB") && fsize_out.exit_code != 0,
        "RLIMIT_FSIZE failed to stop 80MB disk bomb! exit={} stdout={}",
        fsize_out.exit_code,
        fsize_out.stdout
    );

    // 3. Signal termination preserves 128 + signal (SIGXCPU = 24 -> >128 or non-zero)
    let inf_src = "while True:\n    pass\n";
    let inf_script = std::env::temp_dir().join("pys_tier0_sigxcpu.pys");
    std::fs::write(&inf_script, inf_src).unwrap();
    let cpu_pol = SandboxPolicy {
        max_time_ms: 1000,
        ..SandboxPolicy::default()
    };
    let inf_out = execute_in_sandbox(&inf_script, &[], &cpu_pol, false).unwrap();
    let _ = std::fs::remove_file(&inf_script);
    assert!(
        inf_out.exit_code > 128,
        "Expected Unix signal exit code > 128 (128+sig), got {} stderr={}",
        inf_out.exit_code,
        inf_out.stderr
    );

    // 4. 8 concurrent threads running identical sandbox script never collide on temp dir
    let conc_script = std::env::temp_dir().join("pys_tier0_sbx_conc.pys");
    std::fs::write(&conc_script, "print('CONC_OK')\n").unwrap();
    let mut handles = Vec::new();
    for _ in 0..8 {
        let p = conc_script.clone();
        handles.push(std::thread::spawn(move || {
            execute_in_sandbox(&p, &[], &SandboxPolicy::default(), false)
        }));
    }
    for h in handles {
        let res = h.join().unwrap().unwrap();
        assert_eq!(res.exit_code, 0, "stderr: {}", res.stderr);
        assert!(res.stdout.contains("CONC_OK"));
    }
    let _ = std::fs::remove_file(&conc_script);
}

// ============================================================================
// TIER-0 AUDIT #7: Embedded PyO3 Native `.pys` Imports + Remapped Tracebacks
// ============================================================================

#[cfg(feature = "embedded")]
#[test]
fn tier0_embedded_imported_pys_uses_native_cpp20_and_remaps_tracebacks() {
    let dir = std::env::temp_dir().join(format!("pys_tier0_emb_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Sibling `.pys` module with a C++20-eligible numeric loop
    std::fs::write(
        dir.join("fastmath_mod.pys"),
        "def sum_n(n: int) -> int:\n    s: int = 0\n    for i in range(n):\n        s = s + i\n    return s\n",
    )
    .unwrap();

    // Main `.pys` imports sibling module and verifies both native wrapper presence + execution
    let main_ok = dir.join("main_ok.pys");
    std::fs::write(
        &main_ok,
        "import fastmath_mod\nwrapped: bool = hasattr(fastmath_mod, '_pys_wrap_sum_n')\nprint('EMB_NATIVE:', fastmath_mod.sum_n(10), 'WRAPPED=', wrapped)\n",
    )
    .unwrap();
    let ok_out = execute_embedded(&main_ok, false).unwrap();
    assert_eq!(ok_out.exit_code, 0, "stderr: {}", ok_out.stderr);
    assert!(
        ok_out.stdout.contains("EMB_NATIVE: 45"),
        "stdout: {}",
        ok_out.stdout
    );
    if detect_cxx().is_some() {
        assert!(
            ok_out.stdout.contains("WRAPPED= True"),
            "Imported .pys module did not get native C++20 bridge! stdout: {}",
            ok_out.stdout
        );
    }

    // Main `.pys` triggers runtime ZeroDivisionError on exact line 3 -> traceback must remap to line 3!
    let main_err = dir.join("main_err.pys");
    std::fs::write(
        &main_err,
        "x: int = 1\ny: int = 0\nz: float = x / y\nprint(z)\n",
    )
    .unwrap();
    let err_out = execute_embedded(&main_err, false).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_ne!(err_out.exit_code, 0);
    assert!(
        err_out.stderr.contains(", line 3"),
        "Embedded traceback was NOT remapped to line 3! stderr:\n{}",
        err_out.stderr
    );
}
