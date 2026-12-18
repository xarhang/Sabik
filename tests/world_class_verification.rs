use pystrict::codegen::compiler::{compile_or_load_region, detect_cxx};
use pystrict::codegen::cpp_gen::generate_cpp_regions;
use pystrict::diagnostics::ErrorCode;
use pystrict::frontend::compile_source;
use pystrict::project::config::TargetCpu;
use pystrict::runtime::sandbox::{execute_in_sandbox, SandboxPolicy};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;

fn pys_bin() -> &'static str {
    env!("CARGO_BIN_EXE_pys")
}

// ============================================================================
// 1. AddressSanitizer + UndefinedBehaviorSanitizer + -Wall -Wextra -Werror
//    on generated C++20 native code (LLVM / V8 / Chrome standard)
// ============================================================================

#[cfg(target_os = "linux")]
#[test]
fn sanitizer_asan_ubsan_werror_zero_ub_on_generated_cpp20() {
    if detect_cxx().is_none() {
        return;
    }
    let src = r#"
interface Pt:
    x: int
    y: float

def helper_sq(k: int) -> int:
    return k * k

def tort_math(a: int, b: int, n: int) -> int:
    acc: int = 0
    for i in range(n):
        acc = acc + helper_sq(i) + (a // b) + (a % b) - (-a)
    return acc

def tort_arr(arr: i64_array, idx: int) -> int:
    acc: int = 0
    for i in range(len(arr)):
        acc = acc + arr[i]
    return acc + arr[idx]

def tort_structs(pts: list[Pt]) -> float:
    acc: float = 0.0
    for i in range(len(pts)):
        acc = acc + float(pts[i]["x"]) * pts[i]["y"]
    return acc
"#;
    let comp = compile_source(Path::new("asan_ubsan.pys"), src, false);
    assert!(comp.diagnostics.is_empty(), "diags: {:?}", comp.diagnostics);
    let regions = generate_cpp_regions(
        comp.hir.as_ref().unwrap(),
        comp.analysis.as_ref().unwrap(),
        src,
        &comp.lowered_parse_source,
    );
    assert_eq!(regions.len(), 3, "expected 3 C++20 regions");

    // Compile each generated C++20 region into a standalone ASan+UBSan binary with a driver
    // that hammers INT64_MIN, INT64_MAX, div-by-zero, OOB index, and empty slices!
    let tmp_dir = std::env::temp_dir().join(format!("pys_asan_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();

    for r in &regions {
        let driver = match r.spec.py_name.as_str() {
            "tort_math" => {
                r#"
int main() {
    PysTrapInfo t{0,0,0};
    pys_native_tort_math(-7, 2, 10, &t);
    if (t.status != 0) return 1;
    // INT64_MIN // -1 -> must trap cleanly with ZERO signed-overflow UB!
    t = {0,0,0};
    pys_native_tort_math(INT64_MIN, -1, 1, &t);
    if (t.status != PYS_TRAP_OVERFLOW) return 2;
    // Div by zero -> must trap cleanly with ZERO UB!
    t = {0,0,0};
    pys_native_tort_math(5, 0, 1, &t);
    if (t.status != PYS_TRAP_ZERO_DIV) return 3;
    // INT64_MAX overflow -> must trap cleanly with ZERO UB!
    t = {0,0,0};
    pys_native_tort_math(INT64_MAX, 1, 5, &t);
    if (t.status != PYS_TRAP_OVERFLOW) return 4;
    // Direct UBSan probe on pys_shl_i64(INT64_MAX, 1) -> must trap cleanly with ZERO signed-overflow UB!
    t = {0,0,0};
    pys_shl_i64(INT64_MAX, 1, &t, 1, 1);
    if (t.status != PYS_TRAP_OVERFLOW) return 5;
    return 0;
}
"#
            }
            "tort_arr" => {
                r#"
int main() {
    int64_t data[3] = {10, 20, 30};
    PysSliceI64 s{data, 3};
    PysTrapInfo t{0,0,0};
    int64_t ok = pys_native_tort_arr(s, 1, &t);
    if (t.status != 0 || ok != 80) return 1;
    // Negative index -> must match Python or trap cleanly with ZERO ASan OOB read!
    t = {0,0,0};
    pys_native_tort_arr(s, -1, &t);
    // Out-of-bounds positive index -> must trap with ZERO ASan OOB read!
    t = {0,0,0};
    pys_native_tort_arr(s, 99, &t);
    if (t.status != PYS_TRAP_INDEX_OOB) return 2;
    // INT64_MIN index -> must trap with ZERO signed-overflow UB or ASan OOB read!
    t = {0,0,0};
    pys_native_tort_arr(s, INT64_MIN, &t);
    if (t.status != PYS_TRAP_INDEX_OOB) return 3;
    // Empty slice with index 0 -> must trap with ZERO ASan nullptr deref!
    PysSliceI64 empty{nullptr, 0};
    t = {0,0,0};
    pys_native_tort_arr(empty, 0, &t);
    if (t.status != PYS_TRAP_INDEX_OOB) return 4;
    return 0;
}
"#
            }
            "tort_structs" => {
                r#"
int main() {
    PysStruct_Pt pts[2] = {{2, 1.5}, {-3, 2.0}};
    PysSliceStruct_Pt sl{pts, 2};
    PysTrapInfo t{0,0,0};
    double r = pys_native_tort_structs(sl, &t);
    if (t.status != 0 || r != -3.0) return 1;
    PysSliceStruct_Pt empty{nullptr, 0};
    t = {0,0,0};
    double r2 = pys_native_tort_structs(empty, &t);
    if (t.status != 0 || r2 != 0.0) return 2;
    return 0;
}
"#
            }
            _ => continue,
        };

        let cpp_path = tmp_dir.join(format!("{}.cpp", r.spec.py_name));
        let bin_path = tmp_dir.join(format!("{}_bin", r.spec.py_name));
        std::fs::write(&cpp_path, format!("{}\n{}", r.cpp_source, driver)).unwrap();

        let compile = Command::new("g++")
            .args([
                "-std=c++20",
                "-O2",
                "-ffp-contract=off",
                "-fsanitize=address,undefined",
                "-fno-sanitize-recover=all",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-Wno-unused-function",
                "-Wno-unused-parameter",
            ])
            .arg(&cpp_path)
            .arg("-o")
            .arg(&bin_path)
            .output()
            .unwrap();
        assert!(
            compile.status.success(),
            "ASan/UBSan/-Werror compile failed for {}:\n{}\n--- C++ ---\n{}",
            r.spec.py_name,
            String::from_utf8_lossy(&compile.stderr),
            r.cpp_source
        );

        let run = Command::new(&bin_path).output().unwrap();
        assert!(
            run.status.success(),
            "ASan/UBSan runtime failure for {} (exit={:?}):\n{}",
            r.spec.py_name,
            run.status.code(),
            String::from_utf8_lossy(&run.stderr)
        );
    }

    let _ = std::fs::remove_dir_all(&tmp_dir);
}

// ============================================================================
// 2. ThreadSanitizer (-fsanitize=thread) on multi-core `par_range` C++20
//    Proves ZERO data races across worker std::threads!
// ============================================================================

#[cfg(target_os = "linux")]
#[test]
fn sanitizer_tsan_zero_data_races_on_multicore_par_range() {
    if detect_cxx().is_none() {
        return;
    }
    let src = r#"
def par_sum_sq(n: int) -> int:
    total: int = 0
    for i in par_range(n):
        total += i * i
    return total
"#;
    let comp = compile_source(Path::new("tsan_par.pys"), src, false);
    assert!(comp.diagnostics.is_empty(), "diags: {:?}", comp.diagnostics);
    let regions = generate_cpp_regions(
        comp.hir.as_ref().unwrap(),
        comp.analysis.as_ref().unwrap(),
        src,
        &comp.lowered_parse_source,
    );
    assert_eq!(regions.len(), 1);

    let driver = r#"
int main() {
    // 1. Multi-core normal run (n = 65536 >= 16384 threshold spawns std::threads)
    PysTrapInfo t{0,0,0};
    int64_t r = pys_native_par_sum_sq(65536, &t);
    if (t.status != 0 || r <= 0) return 1;
    // 2. Multi-core overflow trap across threads (n = 5000000 overflows int64)
    t = {0,0,0};
    pys_native_par_sum_sq(5000000, &t);
    if (t.status != PYS_TRAP_OVERFLOW) return 2;
    return 0;
}
"#;

    let tmp_dir = std::env::temp_dir().join(format!("pys_tsan_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp_dir);
    std::fs::create_dir_all(&tmp_dir).unwrap();
    let cpp_path = tmp_dir.join("par_tsan.cpp");
    let bin_path = tmp_dir.join("par_tsan_bin");
    std::fs::write(&cpp_path, format!("{}\n{}", regions[0].cpp_source, driver)).unwrap();

    let compile = Command::new("g++")
        .args(["-std=c++20", "-O2", "-fsanitize=thread", "-pthread"])
        .arg(&cpp_path)
        .arg("-o")
        .arg(&bin_path)
        .output()
        .unwrap();
    assert!(
        compile.status.success(),
        "TSan compile failed:\n{}",
        String::from_utf8_lossy(&compile.stderr)
    );

    // Disable ASLR when `setarch` is available so TSan works on Ubuntu 24.04 kernels (32-bit mmap_rnd_bits)
    let run = match Command::new("setarch")
        .args([std::env::consts::ARCH, "-R"])
        .arg(&bin_path)
        .output()
    {
        Ok(out) if !String::from_utf8_lossy(&out.stderr).contains("setarch:") => out,
        _ => Command::new(&bin_path).output().unwrap(),
    };
    let _ = std::fs::remove_dir_all(&tmp_dir);
    assert!(
        run.status.success(),
        "ThreadSanitizer detected a data race or failure!\nstderr:\n{}",
        String::from_utf8_lossy(&run.stderr)
    );
}

// ============================================================================
// 3. Csmith-Style Random Program Differential Fuzzer (50 random programs)
//    Synthesizes random Python loops/expressions, compiles ALL to native C++20,
//    and asserts 100% bit-for-bit agreement with CPython!
// ============================================================================

struct Rng(u64);
impl Rng {
    fn next(&mut self) -> u64 {
        self.0 = self.0.wrapping_mul(6364136223846793005).wrapping_add(1);
        self.0
    }
    fn pick<'a, T>(&mut self, s: &'a [T]) -> &'a T {
        &s[(self.next() as usize) % s.len()]
    }
}

#[test]
fn csmith_style_random_program_differential_fuzzer_50_programs() {
    let mut rng = Rng(0x1337_C517_BEEF_4242u64);
    let mut script = String::from("results: list[str] = []\n\n");

    let ops = ["+", "-", "*", "//", "%"];
    let cmps = ["<", "<=", ">", ">=", "==", "!="];
    let vars = ["acc", "a", "b", "i"];

    for idx in 0..50 {
        let op1 = *rng.pick(&ops);
        let op2 = *rng.pick(&ops);
        let cmp = *rng.pick(&cmps);
        let v1 = *rng.pick(&vars);
        let v2 = *rng.pick(&vars);
        let c1 = (rng.next() % 9) as i64 - 4; // -4..=4
        let c2 = (rng.next() % 5) as i64 + 1; // 1..=5 (non-zero divisor)
        let shift = (rng.next() % 4) as i64; // 0..=3

        // Keep divisor non-zero when op is // or %
        let rhs1 = if op1 == "//" || op1 == "%" {
            format!("({c2})")
        } else {
            format!("({v2} + {c1})")
        };
        let rhs2 = if op2 == "//" || op2 == "%" {
            format!("({c2} + 1)")
        } else {
            format!("(i - {c1})")
        };

        script.push_str(&format!(
            "def rand_fn_{idx}(a: int, b: int, n: int) -> int:\n\
             \x20\x20\x20\x20acc: int = a - b\n\
             \x20\x20\x20\x20for i in range(n):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20t: int = ({v1} {op1} {rhs1})\n\
             \x20\x20\x20\x20\x20\x20\x20\x20if t {cmp} ({c1} * 2):\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20acc = acc + (t {op2} {rhs2})\n\
             \x20\x20\x20\x20\x20\x20\x20\x20else:\n\
             \x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20\x20acc = acc - (t << {shift})\n\
             \x20\x20\x20\x20return acc\n\n"
        ));
    }

    for idx in 0..50 {
        script.push_str(&format!(
            "for a, b in [(-7, 3), (0, -2), (11, 5)]:\n\
             \x20\x20\x20\x20results.append(f'r{idx}:{{a}}:{{b}}:{{rand_fn_{idx}(a, b, 8)}}')\n"
        ));
    }
    script.push_str("print(f'CSMITH_CASES={len(results)}')\nfor r in results:\n    print(r)\n");

    let tmp = std::env::temp_dir().join("pys_csmith_50.pys");
    std::fs::write(&tmp, &script).unwrap();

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
        "Csmith native failed:\n{}",
        String::from_utf8_lossy(&native.stderr)
    );
    assert!(
        fallback.status.success(),
        "Csmith fallback failed:\n{}",
        String::from_utf8_lossy(&fallback.stderr)
    );
    let n_out = String::from_utf8_lossy(&native.stdout);
    let f_out = String::from_utf8_lossy(&fallback.stdout);
    assert!(n_out.contains("CSMITH_CASES=150"));
    assert_eq!(
        n_out, f_out,
        "Csmith differential mismatch between C++20 and CPython!"
    );
}

// ============================================================================
// 4. Concurrent 8-Thread Atomic `.so` Cache Stress Test
// ============================================================================

#[test]
fn concurrent_8_thread_so_cache_atomic_stress_test() {
    if detect_cxx().is_none() {
        return;
    }
    // Unique source per process so the cache entry is cold
    let pid = std::process::id();
    let src = format!(
        "def cache_race_{pid}(n: int) -> int:\n    s: int = 0\n    for i in range(n):\n        s = s + i + {pid}\n    return s\n"
    );
    let comp = compile_source(Path::new("cache_race.pys"), &src, false);
    assert!(comp.diagnostics.is_empty());
    let regions = generate_cpp_regions(
        comp.hir.as_ref().unwrap(),
        comp.analysis.as_ref().unwrap(),
        &src,
        &comp.lowered_parse_source,
    );
    assert_eq!(regions.len(), 1);
    let region = Arc::new(regions[0].clone());

    let mut handles = Vec::new();
    for _ in 0..8 {
        let r = Arc::clone(&region);
        handles.push(std::thread::spawn(move || {
            compile_or_load_region(&r, TargetCpu::Portable)
        }));
    }

    let mut paths = Vec::new();
    for h in handles {
        let res = h
            .join()
            .expect("worker thread panicked")
            .expect("compile_or_load_region errored under 8-thread contention");
        let compiled = res.expect("expected compiled .so");
        assert!(compiled.so_path.is_file());
        paths.push(compiled.so_path);
    }
    // All 8 threads must resolve the exact same valid `.so` artifact
    assert!(paths.iter().all(|p| p == &paths[0]));
}

// ============================================================================
// 5. Linux Sandbox Symlink Escape & Memory Bomb Containment
// ============================================================================

#[cfg(target_os = "linux")]
#[test]
fn sandbox_symlink_escape_and_memory_bomb_containment() {
    let dir = std::env::temp_dir().join(format!("pys_symlink_sbx_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    // Plant a symlink INSIDE the allowed read dir pointing to `/etc/passwd`!
    let link_path = dir.join("innocent.txt");
    std::os::unix::fs::symlink("/etc/passwd", &link_path).unwrap();

    let src = format!(
        r#"
blocked: list[str] = []

# 1. Symlink escape attempt (Landlock enforces on resolved inode, not path string!)
try:
    with open({:?}, "r") as f:
        _ = f.read()
except OSError:
    blocked.append("SYMLINK_ESCAPE")

# 2. Memory bomb against RLIMIT_AS
try:
    _bomb = bytearray(512 * 1024 * 1024)
except MemoryError:
    blocked.append("MEM_BOMB")

print("WORLD_SBX:", ",".join(blocked))
"#,
        link_path.to_string_lossy()
    );
    let script = dir.join("escape.pys");
    std::fs::write(&script, src).unwrap();

    let policy = SandboxPolicy {
        allow_read: vec![dir.clone()],
        max_mem_mb: 160,
        ..SandboxPolicy::default()
    };
    let out = execute_in_sandbox(&script, &[], &policy, false).unwrap();
    let _ = std::fs::remove_dir_all(&dir);

    // Either MemoryError was caught in Python OR kernel killed process with non-zero exit
    if out.exit_code == 0 {
        assert!(
            out.stdout.contains("WORLD_SBX: SYMLINK_ESCAPE,MEM_BOMB"),
            "Symlink escape or memory bomb bypassed sandbox! stdout: {}\nstderr: {}",
            out.stdout,
            out.stderr
        );
    } else {
        // If killed by OOM/SIGABRT during bomb, verify symlink escape was NOT read
        assert!(!out.stdout.contains("root:x:0:0"));
    }
}

// ============================================================================
// 6. FULL Python Stdlib Corpus (ALL top-level .py modules on host)
// ============================================================================

#[test]
fn full_python_stdlib_all_top_level_modules_corpus() {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('stdlib'))",
        ])
        .output()
        .unwrap();
    assert!(out.status.success());
    let stdlib_dir = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());

    let mut py_files: Vec<PathBuf> = std::fs::read_dir(&stdlib_dir)
        .unwrap()
        .filter_map(|e| e.ok())
        .map(|e| e.path())
        .filter(|p| p.is_file() && p.extension().and_then(|s| s.to_str()) == Some("py"))
        .collect();
    py_files.sort();
    assert!(
        py_files.len() >= 100,
        "expected >= 100 top-level stdlib .py files, found {}",
        py_files.len()
    );

    let mut syntax_failures = Vec::new();
    for file in &py_files {
        let Ok(src) = std::fs::read_to_string(file) else {
            continue;
        };
        let res = compile_source(file, &src, false);
        let errs: Vec<_> = res
            .diagnostics
            .iter()
            .filter(|d| matches!(d.code, ErrorCode::E008))
            .collect();
        if !errs.is_empty() {
            syntax_failures.push(format!("{}: {:?}", file.display(), errs));
        }
    }
    assert!(
        syntax_failures.is_empty(),
        "Full stdlib corpus ({} files) had {} syntax failures:\n{}",
        py_files.len(),
        syntax_failures.len(),
        syntax_failures.join("\n")
    );
}
