use std::path::PathBuf;
use std::process::{Command, Output};

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sabik_p5f_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn python_include() -> Option<PathBuf> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('include') or '')",
        ])
        .output()
        .ok()?;
    let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    p.join("Python.h").is_file().then_some(p)
}

fn have_cxx() -> bool {
    sabik::codegen::compiler::detect_cxx().is_some()
}

const BUF_SRC: &str = r#"import array

@pure
def dot(a: f64_array, b: f64_array) -> float:
    acc = 0.0
    for i in range(len(a)):
        acc += a[i] * b[i]
    return acc

@pure
def fill(out: i64_array, n: int) -> int:
    for i in range(n):
        out[i] = i * 3
    return n

x = array.array('d', [1.0, 2.0, 3.0])
y = array.array('d', [4.0, 5.0, 6.0])
print("dot", dot(x, y))

o = array.array('q', [0] * 5)
print("fill", fill(o, 5), list(o))

try:
    dot(array.array('b', [1, 2, 3]), array.array('b', [1, 2, 3]))
    print("itemsize NO ERROR")
except TypeError:
    print("itemsize TypeError")

try:
    fill(memoryview(bytes(40)).cast('q'), 5)
    print("readonly NO ERROR")
except TypeError:
    print("readonly TypeError")

mv = memoryview(array.array('d', [1.0, 2.0, 3.0, 4.0, 5.0, 6.0]))[::2]
print("strided", dot(mv, mv))
"#;

fn run_sabik(file: &PathBuf, no_capi: bool) -> Output {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_sabik"));
    cmd.arg("run").arg(file);
    if no_capi {
        cmd.env("SABIK_NO_CAPI", "1");
    }
    cmd.output().expect("run sabik")
}

#[test]
fn fastcall_py_buffer_matches_ctypes_bit_for_bit_and_guards_errors() {
    if !have_cxx() {
        return;
    }
    let dir = temp_dir("buf");
    let file = dir.join("buf.pys");
    std::fs::write(&file, BUF_SRC).unwrap();

    let fast = run_sabik(&file, false);
    let slow = run_sabik(&file, true);
    let fo = String::from_utf8_lossy(&fast.stdout).to_string();
    let so = String::from_utf8_lossy(&slow.stdout).to_string();
    assert!(
        fast.status.success(),
        "fastcall run failed: {}",
        String::from_utf8_lossy(&fast.stderr)
    );
    assert!(
        slow.status.success(),
        "ctypes run failed: {}",
        String::from_utf8_lossy(&slow.stderr)
    );
    assert_eq!(fo, so, "METH_FASTCALL and ctypes outputs must match");
    assert!(fo.contains("dot 32.0"), "{fo}");
    assert!(fo.contains("fill 5 [0, 3, 6, 9, 12]"), "{fo}");
    assert!(fo.contains("itemsize TypeError"), "{fo}");
    assert!(fo.contains("readonly TypeError"), "{fo}");
    assert!(fo.contains("strided 35.0"), "{fo}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn fastcall_shim_is_emitted_for_buffers_and_compiles_warning_free() {
    let Some(inc) = python_include() else {
        return;
    };
    if !have_cxx() {
        return;
    }
    let dir = temp_dir("cpp");
    let file = dir.join("buf.pys");
    std::fs::write(&file, BUF_SRC).unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["inspect"])
        .arg(&file)
        .args(["--target", "cpp"])
        .output()
        .unwrap();
    let cpp = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(cpp.contains("PyObject_GetBuffer"), "buffer shim missing");
    assert!(cpp.contains("METH_FASTCALL"));

    let cxx = sabik::codegen::compiler::detect_cxx().unwrap();
    let mut regions_checked = 0usize;
    for (idx, chunk) in cpp.split("// === Region:").enumerate() {
        let trimmed = chunk.trim();
        if trimmed.is_empty() {
            continue;
        }
        let body = format!("// === Region: {trimmed}\n");
        let cpp_path = dir.join(format!("region_{idx}.cpp"));
        std::fs::write(&cpp_path, &body).unwrap();
        let st = Command::new(&cxx.program)
            .args(&cxx.extra_args)
            .args([
                "-std=c++20",
                "-Wall",
                "-Wextra",
                "-Werror",
                "-fsyntax-only",
                "-fPIC",
                "-DSABIK_HAS_PYTHON_H",
            ])
            .arg(format!("-I{}", inc.display()))
            .arg(&cpp_path)
            .output()
            .unwrap();
        assert!(
            st.status.success(),
            "region {idx} shim must compile with -Wall -Wextra -Werror:\n{}",
            String::from_utf8_lossy(&st.stderr)
        );
        regions_checked += 1;
    }
    assert!(
        regions_checked >= 2,
        "expected >= 2 generated C++20 regions"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn sandbox_policy_blocks_net_and_foreign_writes_cross_os() {
    let dir = temp_dir("sbx");
    let file = dir.join("s.pys");
    std::fs::write(
        &file,
        r#"import socket

def main() -> None:
    try:
        socket.socket()
        print("NET_OK")
    except Exception:
        print("NET_BLOCKED")
    try:
        open("sabik_forbidden_write.txt", "w").write("x")
        print("WRITE_OK")
    except Exception:
        print("WRITE_BLOCKED")

main()
"#,
    )
    .unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox"])
        .arg(&file)
        .current_dir(&dir)
        .output()
        .unwrap();
    let so = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        so.contains("NET_BLOCKED"),
        "rc={:?} stdout={so} stderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(so.contains("WRITE_BLOCKED"), "{so}");
    assert!(!dir.join("sabik_forbidden_write.txt").exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(windows)]
#[test]
fn windows_job_object_enforces_timeout_and_memory() {
    let dir = temp_dir("job");

    // 1. Clean execution works inside AppContainer/Job Object.
    let ok_file = dir.join("ok.pys");
    std::fs::write(&ok_file, "print('WIN_SBX_OK')\n").unwrap();
    let ok_out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox"])
        .arg(&ok_file)
        .output()
        .unwrap();
    assert!(
        ok_out.status.success(),
        "clean sandbox failed: {}",
        String::from_utf8_lossy(&ok_out.stderr)
    );
    assert!(String::from_utf8_lossy(&ok_out.stdout).contains("WIN_SBX_OK"));

    // 2. Infinite loop hits wall-clock timeout (exit 124).
    let file = dir.join("hog.pys");
    std::fs::write(&file, "while True:\n    pass\n").unwrap();
    let out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox", "--max-time-ms", "800"])
        .arg(&file)
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(124));

    // 3. Memory bomb exceeding `--max-mem-mb 64` fails cleanly.
    let mem_file = dir.join("mem.pys");
    std::fs::write(
        &mem_file,
        "b = bytearray(128 * 1024 * 1024)\nprint('MEM_UNBOUNDED')\n",
    )
    .unwrap();
    let mem_out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox", "--max-mem-mb", "64"])
        .arg(&mem_file)
        .output()
        .unwrap();
    assert!(
        !mem_out.status.success(),
        "memory bomb should fail under Job Object cap: stdout={}",
        String::from_utf8_lossy(&mem_out.stdout)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_seatbelt_rlimit_and_rss_watchdog() {
    let dir = temp_dir("macsbx");

    // 1. Clean execution works inside tightened Seatbelt profile.
    let ok_file = dir.join("ok.pys");
    std::fs::write(&ok_file, "print('MAC_SBX_OK')\n").unwrap();
    let ok_out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox"])
        .arg(&ok_file)
        .output()
        .unwrap();
    assert!(
        ok_out.status.success(),
        "clean macOS sandbox failed (rc={:?}): stdout={} stderr={}",
        ok_out.status.code(),
        String::from_utf8_lossy(&ok_out.stdout),
        String::from_utf8_lossy(&ok_out.stderr)
    );
    assert!(String::from_utf8_lossy(&ok_out.stdout).contains("MAC_SBX_OK"));

    // 2. Infinite loop killed by wall-clock watchdog (exit 124).
    let loop_file = dir.join("loop.pys");
    std::fs::write(&loop_file, "while True:\n    pass\n").unwrap();
    let loop_out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox", "--max-time-ms", "800"])
        .arg(&loop_file)
        .output()
        .unwrap();
    assert_eq!(loop_out.status.code(), Some(124));

    // 3. Memory bomb killed by RSS watchdog (`--max-mem-mb 64`).
    let mem_file = dir.join("mem.pys");
    std::fs::write(
        &mem_file,
        "import time\nb = bytearray(128 * 1024 * 1024)\nfor i in range(0, len(b), 4096):\n    b[i] = 1\ntime.sleep(1.0)\nprint('MEM_UNBOUNDED')\n",
    )
    .unwrap();
    let mem_out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox", "--max-mem-mb", "64"])
        .arg(&mem_file)
        .output()
        .unwrap();
    assert!(
        !mem_out.status.success(),
        "memory bomb should be killed on macOS: stdout={}",
        String::from_utf8_lossy(&mem_out.stdout)
    );

    // 4. Spawning `/bin/sh` via `os.execv` is blocked by Seatbelt `process-exec` restriction.
    let exec_file = dir.join("exec.pys");
    std::fs::write(
        &exec_file,
        "import os\ntry:\n    os.execv('/bin/sh', ['sh', '-c', 'echo ESCAPED'])\nexcept Exception:\n    print('EXEC_BLOCKED')\n",
    )
    .unwrap();
    let exec_out = Command::new(env!("CARGO_BIN_EXE_sabik"))
        .args(["run", "--sandbox"])
        .arg(&exec_file)
        .output()
        .unwrap();
    let eso = String::from_utf8_lossy(&exec_out.stdout);
    assert!(
        eso.contains("EXEC_BLOCKED"),
        "expected /bin/sh exec blocked: stdout={eso} stderr={}",
        String::from_utf8_lossy(&exec_out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}
