# Security Policy

## Supported Versions

PyStrict is currently in `v0.1.x` early release. Security fixes are applied to the `main` branch and the latest `0.1.x` release.

| Version | Supported |
| ------- | --------- |
| `0.1.x` | Yes |

## Reporting a Vulnerability

If you discover a security issue — particularly a sandbox escape, C++20 codegen memory-safety bug, or command-injection bug in the CLI/compiler — please **do not** open a public GitHub issue.

Instead:
1. Use GitHub's **Private Vulnerability Reporting** (Security Advisories) on this repository if enabled, or
2. Email the maintainer directly at `xarhang@hotmail.com` with:
   - A minimal `.pys` or `.py` reproducer
   - Your OS, kernel version (`uname -a`), Python version (`python3 --version`), and `pys --version`
   - Expected vs. actual behavior

You can expect an acknowledgment within 72 hours.

---

## Sandbox Threat Model (`pys run --sandbox`)

PyStrict's `--sandbox` mode is designed to limit accidental damage and common exfiltration paths when running untrusted or AI-generated Python scripts. It is **not** a substitute for a hardware VM (such as Firecracker or gVisor) when running hostile multi-tenant workloads.

### What `--sandbox` enforces on Linux (`x86_64` and `aarch64`)

All kernel restrictions are applied inside a forked child process (`pre_exec`) so the parent `pys` or `pys mcp` process is never affected:

1. **Environment scrubbing:** Clears inherited environment variables (`env_clear`), passing only minimal safe runtime variables (`PATH`, `HOME` redirected to the sandbox temp dir).
2. **Resource limits (`setrlimit`):** Caps virtual address space, CPU time, and process/file descriptors.
3. **Filesystem isolation (Landlock LSM):** Denies writes outside explicitly allowed paths and restricts reads to system runtime libraries and `--allow-read` paths.
4. **Network isolation (Seccomp-BPF + Landlock):**
   - When `--allow-net` is **omitted**, a Seccomp-BPF filter blocks `socket()` syscalls (preventing TCP, UDP, and UNIX domain sockets) and blocks `ptrace()`.
   - When `--allow-net` is **passed**, Landlock TCP port rules still apply where supported by the host kernel.
5. **FFI audit hook:** Installs a Python `sys.addaudithook` handler that blocks importing `ctypes` and `cffi`.

### Known Limitations & Out-of-Scope Threats

- **Non-Linux platforms (macOS / Windows):** Landlock and Seccomp-BPF are Linux-only. On other platforms, `--sandbox` only provides environment scrubbing and the Python audit hook; it does **not** enforce kernel filesystem or network isolation.
- **Older Linux kernels:** Landlock requires Linux 5.13+ (TCP rules require ABI v4+ / Linux 6.7+). If the kernel lacks Landlock support, PyStrict logs a warning rather than silently claiming full isolation.
- **CPython interpreter CVEs & side-channels:** Memory-corruption bugs inside CPython itself or hardware side-channels (Spectre/Meltdown) are outside the scope of process-level Landlock/Seccomp sandboxing.
- **C++20 compiler invocation:** Codegen invokes the local C++ compiler (`g++` / `clang++` / `zig c++`) outside the sandbox on generated C++20 source. Any bug in the C++ emitter that allows injecting arbitrary C++ code from `.pys` source is treated as a high-severity security vulnerability.
