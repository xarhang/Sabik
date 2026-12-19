use crate::backend_py::transformer::emit_runtime_python;
use crate::diagnostics::{CheckReport, Severity};
use crate::frontend::compile_source;
use crate::project::config::{discover_project, resolve_python_interpreter};
use crate::runtime::executor::{remap_traceback, ExecOutput};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};

static SBX_NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SandboxPolicy {
    pub allow_read: Vec<PathBuf>,
    pub allow_write: Vec<PathBuf>,
    pub allow_net: bool,
    pub allow_env: Vec<String>,
    pub max_time_ms: u64,
    pub max_mem_mb: u64,
}

impl Default for SandboxPolicy {
    fn default() -> Self {
        Self {
            allow_read: Vec::new(),
            allow_write: Vec::new(),
            allow_net: false,
            allow_env: Vec::new(),
            max_time_ms: 5000,
            max_mem_mb: 512,
        }
    }
}

/// Execute a `.pys` or `.py` file inside an isolated child sandbox:
/// 1. Parent `pys` / `pys mcp` process is NEVER restricted (`restrict_self()` is ONLY called in child `pre_exec`),
/// 2. `Command::env_clear()` scrubs all host secrets unless explicitly listed in `policy.allow_env`,
/// 3. Linux Kernel Landlock LSM restricts filesystem reads/writes/execs to Python runtime + allowlists,
/// 4. Linux Kernel Seccomp-BPF blocks `SYS_socket` (UDP, TCP, UNIX sockets) & `SYS_ptrace` when `!allow_net`,
/// 5. POSIX `setrlimit` caps CPU seconds & address space, and Python `sys.addaudithook` blocks `ctypes`/`cffi`.
pub fn execute_in_sandbox(
    file: &Path,
    args: &[String],
    policy: &SandboxPolicy,
    force_strict: bool,
) -> Result<ExecOutput> {
    let source = std::fs::read_to_string(file)
        .with_context(|| format!("Failed to read '{}'", file.display()))?;
    let compiled = compile_source(file, &source, force_strict);

    if compiled
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        let report = CheckReport::new(file.display().to_string(), compiled.diagnostics);
        return Ok(ExecOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: report.format_human(Some(&source)),
        });
    }

    let (project_root, _) = discover_project(file);
    let python_bin = resolve_python_interpreter(&project_root);
    let hir = compiled.hir.expect("HIR exists");
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);

    // Write script to an isolated per-invocation temp directory (PID + AtomicU64 prevents collisions)
    let seq = SBX_NONCE.fetch_add(1, Ordering::Relaxed);
    let nonce = format!(
        "pys_sbx_{}_{}_{}",
        std::process::id(),
        seq,
        &hir.hashes.source_sha256[..10]
    );
    let sbx_dir = std::env::temp_dir().join(&nonce);
    std::fs::create_dir_all(&sbx_dir)?;
    let script_path = sbx_dir.join("entry.py");

    // Layer-2 application-level audit hook blocking ctypes/cffi/dlopen (and network/writes on non-Linux hosts)
    let net_block = if !policy.allow_net { "True" } else { "False" };
    let mut allowed_write_strs: Vec<String> = vec![sbx_dir.display().to_string()];
    for p in &policy.allow_write {
        allowed_write_strs.push(p.display().to_string());
    }
    let audit_prelude = format!(
        r#"import sys as _pys_sys, os as _pys_os
_PYS_BLOCK_NET = {net_block}
_PYS_ALLOW_WRITES = {allowed_writes:?}
def _pys_sandbox_audit(event, args):
    if event in ("ctypes.dlopen", "ctypes.dlsym", "ctypes.set_errno", "ctypes.call_function", "os.system", "subprocess.Popen"):
        raise PermissionError(f"E011 CapabilityViolation: blocked by sabik sandbox ({{event}})")
    if event == "import" and args and str(args[0]).split(".")[0] in ("ctypes", "_ctypes", "cffi"):
        raise PermissionError(f"E011 CapabilityViolation: blocked FFI import '{{args[0]}}' in sandbox")
    if _PYS_BLOCK_NET and event in ("socket.__new__", "socket.connect", "socket.bind", "urllib.Request"):
        raise PermissionError(f"E011 CapabilityViolation: blocked network operation ({{event}}) in sandbox")
    if event == "open" and len(args) >= 2 and isinstance(args[0], (str, bytes)):
        _mode = str(args[1])
        if any(_c in _mode for _c in ("w", "a", "x", "+")):
            _p = args[0].decode("utf-8", "ignore") if isinstance(args[0], bytes) else args[0]
            _ap = _pys_os.path.abspath(_p)
            if not any(_ap == _pys_os.path.abspath(_r) or _ap.startswith(_pys_os.path.abspath(_r) + _pys_os.sep) for _r in _PYS_ALLOW_WRITES):
                raise PermissionError(f"E011 CapabilityViolation: blocked file write outside allowlist ({{_p}})")
_pys_sys.addaudithook(_pys_sandbox_audit)
"#,
        net_block = net_block,
        allowed_writes = allowed_write_strs,
    );
    let body_without_future = transformed
        .python_source
        .strip_prefix("from __future__ import annotations\n")
        .unwrap_or(&transformed.python_source);
    let full_script = format!(
        "from __future__ import annotations\n{}{}",
        audit_prelude, body_without_future
    );
    std::fs::write(&script_path, &full_script)?;

    #[cfg(target_os = "linux")]
    let py_bin_resolved = resolve_executable_path(&python_bin);
    #[cfg(target_os = "linux")]
    let (extra_rx, extra_ro, py_ld_lib_dir) = {
        let mut rx = Vec::new();
        let mut ro = Vec::new();
        let mut ld_dir: Option<PathBuf> = None;
        if let Some(prefix) = py_bin_resolved.parent().and_then(|p| p.parent()) {
            if prefix != Path::new("/usr") && prefix != Path::new("/") {
                let lib_d = prefix.join("lib");
                if lib_d.exists() {
                    ld_dir = Some(lib_d.clone());
                    rx.push(lib_d);
                }
                let lib64_d = prefix.join("lib64");
                if lib64_d.exists() {
                    rx.push(lib64_d);
                }
                for sub in ["bin", "share"] {
                    let sd = prefix.join(sub);
                    if sd.exists() {
                        ro.push(sd);
                    }
                }
            }
        }
        // Also allow unresolved venv prefix if running inside `.venv`/`venv`
        if let Some(venv_prefix) = python_bin.parent().and_then(|p| p.parent()) {
            if venv_prefix.is_dir()
                && venv_prefix != Path::new("/usr")
                && venv_prefix != Path::new("/")
            {
                ro.push(venv_prefix.to_path_buf());
            }
        }
        (rx, ro, ld_dir)
    };
    #[cfg(target_os = "linux")]
    let mut cmd = Command::new(&py_bin_resolved);
    #[cfg(target_os = "macos")]
    let mut cmd = {
        let profile_path = sbx_dir.join("policy.sb");
        let mut sb = String::from(
            "(version 1)\n(deny default)\n(allow process-exec)\n(allow process-fork)\n(allow sysctl-read)\n(allow mach-lookup)\n(allow signal (target self))\n(allow file-read* (subpath \"/System\") (subpath \"/usr\") (subpath \"/Library\") (subpath \"/opt/homebrew\") (subpath \"/private/var\") (subpath \"/dev\"))\n(allow file-write* (literal \"/dev/null\"))\n",
        );
        sb.push_str(&format!(
            "(allow file-read* (subpath {:?}))\n(allow file-write* (subpath {:?}))\n",
            sbx_dir.display().to_string(),
            sbx_dir.display().to_string()
        ));
        if let Some(prefix) = python_bin.parent().and_then(|p| p.parent()) {
            sb.push_str(&format!(
                "(allow file-read* (subpath {:?}))\n",
                prefix.display().to_string()
            ));
        }
        for p in &policy.allow_read {
            sb.push_str(&format!(
                "(allow file-read* (subpath {:?}))\n",
                p.display().to_string()
            ));
        }
        for p in &policy.allow_write {
            sb.push_str(&format!(
                "(allow file-read* file-write* (subpath {:?}))\n",
                p.display().to_string()
            ));
        }
        if policy.allow_net {
            sb.push_str("(allow network*)\n");
        } else {
            sb.push_str("(deny network*)\n");
        }
        let _ = std::fs::write(&profile_path, sb);
        if Path::new("/usr/bin/sandbox-exec").is_file() {
            let mut c = Command::new("/usr/bin/sandbox-exec");
            c.arg("-f").arg(&profile_path).arg(&python_bin);
            c
        } else {
            Command::new(&python_bin)
        }
    };
    #[cfg(not(any(target_os = "linux", target_os = "macos")))]
    let mut cmd = Command::new(&python_bin);
    cmd.arg("-I") // Isolated mode: ignores user site-packages and PYTHONPATH env
        .arg(&script_path)
        .args(args);

    // Scrub ALL host environment variables (prevents stealing OPENAI_API_KEY / AWS keys!)
    cmd.env_clear();
    cmd.env("LANG", "C.UTF-8");
    cmd.env("PYTHONUTF8", "1");
    #[cfg(target_os = "linux")]
    if let Some(ref ld_d) = py_ld_lib_dir {
        cmd.env("LD_LIBRARY_PATH", ld_d);
    }
    for key in &policy.allow_env {
        if let Ok(val) = std::env::var(key) {
            cmd.env(key, val);
        }
    }

    // Install kernel-level Landlock + Seccomp-BPF + rlimit ONLY in the forked child before exec!
    #[cfg(target_os = "linux")]
    {
        use std::os::unix::process::CommandExt;
        let policy_clone = policy.clone();
        let sbx_dir_clone = sbx_dir.clone();
        let py_exec_clone = py_bin_resolved.clone();
        unsafe {
            cmd.pre_exec(move || {
                apply_linux_child_sandbox(
                    &policy_clone,
                    &sbx_dir_clone,
                    &py_exec_clone,
                    &extra_rx,
                    &extra_ro,
                )
            });
        }
    }

    #[cfg(windows)]
    let (output, timed_out) = {
        use std::io::Read;
        cmd.stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped());
        let mut child = cmd
            .spawn()
            .with_context(|| format!("Failed to launch sandboxed '{}'", python_bin.display()))?;
        // Job Object: per-process memory cap + kill-on-close (best effort; ignored if the host forbids nesting).
        let _job = {
            use std::os::windows::io::AsRawHandle;
            win_job::WinJobGuard::attach(
                child.as_raw_handle() as *mut std::ffi::c_void,
                policy.max_mem_mb,
            )
        };
        let deadline = std::time::Instant::now()
            + std::time::Duration::from_millis(policy.max_time_ms.max(100));
        let mut timed_out = false;
        let status = loop {
            match child.try_wait()? {
                Some(st) => break st,
                None if std::time::Instant::now() >= deadline => {
                    timed_out = true;
                    let _ = child.kill();
                    break child.wait()?;
                }
                None => std::thread::sleep(std::time::Duration::from_millis(10)),
            }
        };
        let mut stdout = Vec::new();
        let mut stderr = Vec::new();
        if let Some(mut s) = child.stdout.take() {
            let _ = s.read_to_end(&mut stdout);
        }
        if let Some(mut s) = child.stderr.take() {
            let _ = s.read_to_end(&mut stderr);
        }
        (
            std::process::Output {
                status,
                stdout,
                stderr,
            },
            timed_out,
        )
    };
    #[cfg(not(windows))]
    let (output, timed_out) = (
        cmd.output()
            .with_context(|| format!("Failed to launch sandboxed '{}'", python_bin.display()))?,
        false,
    );

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let raw_stderr = if timed_out {
        format!(
            "TimeoutError: sandboxed process exceeded max_time_ms ({} ms)\n",
            policy.max_time_ms
        )
    } else {
        String::from_utf8_lossy(&output.stderr).to_string()
    };
    let stderr = remap_traceback(
        &raw_stderr,
        &script_path.display().to_string(),
        &file.display().to_string(),
        &transformed.source_map,
    );
    let _ = std::fs::remove_dir_all(&sbx_dir);

    #[cfg(unix)]
    let exit_code = if timed_out {
        124
    } else {
        use std::os::unix::process::ExitStatusExt;
        output
            .status
            .code()
            .unwrap_or_else(|| output.status.signal().map(|s| 128 + s).unwrap_or(1))
    };
    #[cfg(not(unix))]
    let exit_code = if timed_out {
        124
    } else {
        output.status.code().unwrap_or(1)
    };

    Ok(ExecOutput {
        exit_code,
        stdout,
        stderr,
    })
}

#[cfg(target_os = "linux")]
fn resolve_executable_path(bin: &Path) -> PathBuf {
    if bin.is_absolute() {
        return std::fs::canonicalize(bin).unwrap_or_else(|_| bin.to_path_buf());
    }
    if let Ok(path_env) = std::env::var("PATH") {
        for dir in path_env.split(':') {
            let cand = Path::new(dir).join(bin);
            if cand.is_file() {
                return std::fs::canonicalize(&cand).unwrap_or(cand);
            }
        }
    }
    PathBuf::from("/usr/bin/python3")
}

#[cfg(target_os = "linux")]
fn apply_linux_child_sandbox(
    policy: &SandboxPolicy,
    sbx_dir: &Path,
    python_exec: &Path,
    extra_rx: &[PathBuf],
    extra_ro: &[PathBuf],
) -> std::io::Result<()> {
    use landlock::{
        Access, AccessFs, AccessNet, PathBeneath, PathFd, Ruleset, RulesetAttr, RulesetCreatedAttr,
        ABI,
    };

    // 1. POSIX rlimit: CPU time, file-write size, and virtual memory caps
    // (Note: `RLIMIT_NOFILE` is applied AFTER Landlock opens its `PathFd` handles!)
    let cpu_secs = policy.max_time_ms.div_ceil(1000).max(1);
    let cpu_lim = libc::rlimit {
        rlim_cur: cpu_secs,
        rlim_max: cpu_secs + 1,
    };
    let fsize_lim = libc::rlimit {
        rlim_cur: 64 * 1024 * 1024,
        rlim_max: 64 * 1024 * 1024,
    };
    unsafe {
        libc::setrlimit(libc::RLIMIT_CPU, &cpu_lim);
        libc::setrlimit(libc::RLIMIT_FSIZE, &fsize_lim);
        if policy.max_mem_mb > 0 {
            let mem_bytes = policy.max_mem_mb.saturating_mul(1024 * 1024);
            let mem_lim = libc::rlimit {
                rlim_cur: mem_bytes,
                rlim_max: mem_bytes,
            };
            libc::setrlimit(libc::RLIMIT_AS, &mem_lim);
        }
    }

    // 2. Linux Kernel Landlock LSM (FS + TCP)
    let abi = ABI::V5;
    let mut ruleset_builder = Ruleset::default()
        .handle_access(AccessFs::from_all(abi))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    if !policy.allow_net {
        ruleset_builder = ruleset_builder
            .handle_access(AccessNet::from_all(abi))
            .map_err(|e| std::io::Error::other(e.to_string()))?;
    }

    let mut ruleset = ruleset_builder
        .create()
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    // Minimal read-only runtime paths required for CPython dynamic linking & stdlib
    let ro_access = AccessFs::ReadFile | AccessFs::ReadDir;
    let rx_access = AccessFs::ReadFile | AccessFs::ReadDir | AccessFs::Execute;

    // Allow executing ONLY the Python interpreter binary and shared libraries
    let py_fd = PathFd::new(python_exec).map_err(|e| std::io::Error::other(e.to_string()))?;
    ruleset = ruleset
        .add_rule(PathBeneath::new(py_fd, rx_access))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    for exec_path in [
        Path::new("/lib"),
        Path::new("/lib64"),
        Path::new("/usr/lib"),
    ] {
        if exec_path.exists() {
            let fd = PathFd::new(exec_path).map_err(|e| std::io::Error::other(e.to_string()))?;
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, rx_access))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
    }
    for exec_path in extra_rx {
        if exec_path.exists() {
            let fd = PathFd::new(exec_path).map_err(|e| std::io::Error::other(e.to_string()))?;
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, rx_access))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
    }
    let sbx_fd = PathFd::new(sbx_dir).map_err(|e| std::io::Error::other(e.to_string()))?;
    ruleset = ruleset
        .add_rule(PathBeneath::new(sbx_fd, ro_access))
        .map_err(|e| std::io::Error::other(e.to_string()))?;
    for ro_path in [
        Path::new("/usr/bin"),
        Path::new("/usr/share"),
        Path::new("/etc/ld.so.cache"),
        Path::new("/etc/alternatives"),
        Path::new("/dev/null"),
        Path::new("/dev/urandom"),
    ] {
        if ro_path.exists() {
            let fd = PathFd::new(ro_path).map_err(|e| std::io::Error::other(e.to_string()))?;
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, ro_access))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
    }
    for ro_path in extra_ro {
        if ro_path.exists() {
            let fd = PathFd::new(ro_path).map_err(|e| std::io::Error::other(e.to_string()))?;
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, ro_access))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
    }
    for p in &policy.allow_read {
        if let Ok(fd) = PathFd::new(p) {
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, ro_access))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
    }
    let rw_access = AccessFs::from_all(abi) & !AccessFs::Execute;
    for p in &policy.allow_write {
        if let Ok(fd) = PathFd::new(p) {
            ruleset = ruleset
                .add_rule(PathBeneath::new(fd, rw_access))
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
    }

    ruleset
        .restrict_self()
        .map_err(|e| std::io::Error::other(e.to_string()))?;

    // 3. Unprivileged Linux Seccomp-BPF:
    //    - Rejects foreign architectures and x86_64 x32-ABI syscalls (>= 0x40000000)
    //    - Always blocks `SYS_ptrace` and `SYS_io_uring_setup`
    //    - When `!policy.allow_net`, blocks `SYS_socket` & `SYS_socketpair` (TCP, UDP, UNIX sockets)
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    install_seccomp_policy(policy.allow_net)?;

    // 4. Cap open file descriptors after Landlock PathFd setup so inherited O_CLOEXEC FDs
    //    from parent multi-threaded processes never cause spurious EMFILE during sandbox setup.
    let nofile_lim = libc::rlimit {
        rlim_cur: 128,
        rlim_max: 128,
    };
    unsafe {
        libc::setrlimit(libc::RLIMIT_NOFILE, &nofile_lim);
    }

    Ok(())
}

#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
fn install_seccomp_policy(allow_net: bool) -> std::io::Result<()> {
    #[repr(C)]
    struct SockFilter {
        code: u16,
        jt: u8,
        jf: u8,
        k: u32,
    }
    #[repr(C)]
    struct SockFprog {
        len: u16,
        filter: *const SockFilter,
    }

    #[cfg(target_arch = "x86_64")]
    const AUDIT_ARCH: u32 = 0xC000_003E;
    #[cfg(target_arch = "aarch64")]
    const AUDIT_ARCH: u32 = 0xC000_00B7;

    #[cfg(target_arch = "x86_64")]
    const SYS_SOCKET: u32 = 41;
    #[cfg(target_arch = "aarch64")]
    const SYS_SOCKET: u32 = 198;

    #[cfg(target_arch = "x86_64")]
    const SYS_SOCKETPAIR: u32 = 53;
    #[cfg(target_arch = "aarch64")]
    const SYS_SOCKETPAIR: u32 = 199;

    #[cfg(target_arch = "x86_64")]
    const SYS_PTRACE: u32 = 101;
    #[cfg(target_arch = "aarch64")]
    const SYS_PTRACE: u32 = 117;

    const SYS_IO_URING_SETUP: u32 = 425;

    const BPF_LD: u16 = 0x00;
    const BPF_W: u16 = 0x00;
    const BPF_ABS: u16 = 0x20;
    const BPF_JMP: u16 = 0x05;
    const BPF_JEQ: u16 = 0x10;
    #[cfg(target_arch = "x86_64")]
    const BPF_JGE: u16 = 0x30;
    const BPF_K: u16 = 0x00;
    const BPF_RET: u16 = 0x06;
    const SECCOMP_RET_KILL_PROCESS: u32 = 0x8000_0000;
    const SECCOMP_RET_ALLOW: u32 = 0x7FFF_0000;
    const SECCOMP_RET_ERRNO: u32 = 0x0005_0000;
    const EPERM: u32 = 1;

    let mut denied: Vec<u32> = vec![SYS_PTRACE, SYS_IO_URING_SETUP];
    if !allow_net {
        denied.push(SYS_SOCKET);
        denied.push(SYS_SOCKETPAIR);
    }

    let mut filter = vec![
        // Load arch (offset 4 in seccomp_data)
        SockFilter {
            code: BPF_LD | BPF_W | BPF_ABS,
            jt: 0,
            jf: 0,
            k: 4,
        },
        SockFilter {
            code: BPF_JMP | BPF_JEQ | BPF_K,
            jt: 1,
            jf: 0,
            k: AUDIT_ARCH,
        },
        SockFilter {
            code: BPF_RET | BPF_K,
            jt: 0,
            jf: 0,
            k: SECCOMP_RET_KILL_PROCESS,
        },
        // Load syscall nr (offset 0 in seccomp_data)
        SockFilter {
            code: BPF_LD | BPF_W | BPF_ABS,
            jt: 0,
            jf: 0,
            k: 0,
        },
    ];

    // Block x32 ABI syscalls (>= 0x40000000) on x86_64
    #[cfg(target_arch = "x86_64")]
    {
        filter.push(SockFilter {
            code: BPF_JMP | BPF_JGE | BPF_K,
            jt: 0,
            jf: 1,
            k: 0x4000_0000,
        });
        filter.push(SockFilter {
            code: BPF_RET | BPF_K,
            jt: 0,
            jf: 0,
            k: SECCOMP_RET_KILL_PROCESS,
        });
    }

    let n = denied.len();
    for (idx, &nr) in denied.iter().enumerate() {
        filter.push(SockFilter {
            code: BPF_JMP | BPF_JEQ | BPF_K,
            jt: (n - idx) as u8,
            jf: 0,
            k: nr,
        });
    }
    filter.push(SockFilter {
        code: BPF_RET | BPF_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ALLOW,
    });
    filter.push(SockFilter {
        code: BPF_RET | BPF_K,
        jt: 0,
        jf: 0,
        k: SECCOMP_RET_ERRNO | EPERM,
    });

    let prog = SockFprog {
        len: filter.len() as u16,
        filter: filter.as_ptr(),
    };
    unsafe {
        if libc::prctl(libc::PR_SET_NO_NEW_PRIVS, 1, 0, 0, 0) != 0 {
            return Err(std::io::Error::last_os_error());
        }
        if libc::prctl(
            libc::PR_SET_SECCOMP,
            libc::SECCOMP_MODE_FILTER,
            &prog as *const SockFprog,
        ) != 0
        {
            return Err(std::io::Error::last_os_error());
        }
    }
    Ok(())
}

/// Windows Job Object containment (`--max-mem-mb` per-process cap + kill-on-close), zero extra dependencies.
#[cfg(windows)]
#[allow(dead_code)]
mod win_job {
    use std::ffi::c_void;

    const JOB_OBJECT_LIMIT_PROCESS_MEMORY: u32 = 0x0000_0100;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x0000_2000;
    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;

    #[repr(C)]
    struct IoCounters {
        read_operation_count: u64,
        write_operation_count: u64,
        other_operation_count: u64,
        read_transfer_count: u64,
        write_transfer_count: u64,
        other_transfer_count: u64,
    }

    #[repr(C)]
    struct BasicLimitInformation {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    struct ExtendedLimitInformation {
        basic: BasicLimitInformation,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            class: i32,
            info: *mut c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    /// RAII owner of a Windows Job Object handle; closing it kills any still-running assigned process.
    pub struct WinJobGuard(*mut c_void);

    impl WinJobGuard {
        /// Create a job (`KILL_ON_JOB_CLOSE` + per-process memory cap) and assign `process` to it.
        /// Returns `None` (without failing the run) if the host forbids job creation or assignment.
        pub fn attach(process: *mut c_void, max_mem_mb: u64) -> Option<Self> {
            // SAFETY: plain Win32 calls on handles we own; structs are `repr(C)` mirrors of the Win32 layouts.
            unsafe {
                let job = CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
                if job.is_null() {
                    return None;
                }
                let guard = WinJobGuard(job);
                let mut info: ExtendedLimitInformation = std::mem::zeroed();
                info.basic.limit_flags =
                    JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE | JOB_OBJECT_LIMIT_PROCESS_MEMORY;
                info.process_memory_limit = (max_mem_mb as usize).saturating_mul(1024 * 1024);
                let ok = SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
                    &mut info as *mut ExtendedLimitInformation as *mut c_void,
                    std::mem::size_of::<ExtendedLimitInformation>() as u32,
                );
                if ok == 0 {
                    return None;
                }
                if AssignProcessToJobObject(job, process) == 0 {
                    return None;
                }
                Some(guard)
            }
        }
    }

    impl Drop for WinJobGuard {
        fn drop(&mut self) {
            // SAFETY: `self.0` is a valid job handle created by `CreateJobObjectW`.
            unsafe {
                CloseHandle(self.0);
            }
        }
    }
}
