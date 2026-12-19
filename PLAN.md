# Sabik (`sabik`) — Architecture & Engineering Plan

> **Workflow:** Use `Git` (`git status`, `git diff`, `git commit`) for line-level history, rollbacks, and branching, alongside [`PROJECT_INDEX.md`](./PROJECT_INDEX.md) as a fast project map (file roles, public symbols, task status, and test verification log).

---

## 1. Design Goals & Trade-Offs

Sabik (`sabik`) is a Rust CLI, static type checker, and hybrid C++20 loop compiler for Python 3.12+. It aims to sit cleanly alongside existing Python tooling (`uv`, `.venv`, PyPI packages) rather than replacing the Python ecosystem:

- **Works on existing `.py` files and `.pys` files:** Standard `.py` scripts run without modification, and annotated compute loops in `.py` can still be compiled to C++20. `.pys` files add `interface` declarations, inline `{ key: type }` annotations, strict-by-default checking, and an auto-imported typing prelude, and can be exported back to standard `.py` + `.pyi` via `sabik emit-py`.
- **Shared Typed HIR (`src/ir/hir.rs`):** A single intermediate representation (`HirModule`) feeds the Python backend, `sabik emit-py`, C++20 codegen, `sabik explain`, `sabik context`, `sabik schema`, `sabik lsp`, and `sabik mcp`.
- **Call-site-selective runtime validation:** Internal `.pys → .pys` calls proven by the static checker skip redundant runtime wrappers; untrusted entrypoints and `parse_json[T](raw)` validate against compile-time schema tables.
- **Static capability checks & Linux child-process sandboxing:** `@pure` and `@allow(...)` are checked transitively across the call graph (`E011`). On Linux, `sabik run --sandbox` isolates execution in a child process (`pre_exec`) using `env_clear`, POSIX `rlimit`, Landlock LSM, Seccomp-BPF socket filtering, and a Python audit hook blocking `ctypes`/`cffi` without restricting the parent `pys` / `sabik mcp` process.
- **Explicit non-goals:** `sabik add` delegates to `uv` or `python3 -m pip` inside `.venv`; GPU/tensor kernels remain in NumPy/PyTorch (passed via zero-copy buffer pointers); loop-free scalar functions stay in Python because measured `ctypes` call overhead (~939 ns) exceeds a pure Python call (~127 ns); and Sabik is **not** a blanket JIT for legacy untyped web/framework code.

### Positioning & Ecosystem Comparison
- **Category & Audience:** Strict Python superset + shared-HIR (`HirModule`) toolchain built for **AI engineering teams and Python production compute modules**, sitting cleanly inside existing `.venv` / `uv` / NumPy / FastAPI repositories with zero lock-in (`sabik emit-py` exports standard `.py` + `.pyi`).
- **Primary Real-World Alternative:** Not a single tool, but teams stitching together separate single-purpose tools (`Pyright/ty + Pydantic + Numba/Cython + Docker`).

| Category | Existing Tools | Where They Excel Today | What Sabik (`sabik`) Connects via Shared HIR |
|---|---|---|---|
| **Type Checkers** | `Pyright`, `Mypy`, `ty`, `Pyrefly` | Full `typeshed`, `ParamSpec`/`Protocol`/`@overload`, massive legacy repos | Feeds types directly into C++20 codegen, boundary erasure, and `@pure` verification |
| **Runtime Schemas** | `Pydantic v2`, `instructor` | Broad FastAPI ecosystem and rich custom validators | Skips internal call overhead, shares one `interface` across `parse_json[T]` + `sabik schema`, and compiles struct loops |
| **CPU Accelerators** | `Numba`, `Cython`, `Codon` | Battle-tested array JIT (`Numba`), C extension control (`Cython`) | Compiles `interface` & `list[Interface]` loops directly in `.pys` with Python BigInt overflow traps and `.venv`/PyPI interop |
| **AI Sandboxes** | `Docker`, `E2B` (Firecracker) | Hardware/VM isolation for hostile multi-tenant cloud workloads | `<5ms` Linux child-process `Landlock` + `Seccomp-BPF` + `rlimit` isolation locally paired with compile-time `@pure` checks |
| **Superset Languages** | `Mojo` | Low-level GPU/AI kernel authoring | Open-source MIT single Rust binary using standard CPython/PyPI with zero lock-in (`sabik emit-py`) |

---

## 2. Verified Host Constraints & Implementation Decisions

All assumptions were tested directly on the development machine (`Linux 7.0.0-44-generic x86_64`, `AVX2+FMA`, `rustc 1.100.1`, `Python 3.14.4`, `g++ 15.2.0`, `clang++ 21.1.8`):

1. **Parser (`ruff_python_parser = "=0.0.24"`):** Verified against Python 3.10–3.14 syntax (PEP 695 generics, PEP 701 nested f-strings, PEP 696 TypeVar defaults, PEP 758/750). Inline `{ name: str }` and `{"from": str}` annotations parse natively as `ast::Expr::Dict`. Pinned with `=` to prevent internal AST changes across `0.0.x` updates.
2. **Zero-shift `.pys` preprocessing & PEP 649 safety:** `preprocessor.rs` uses the Ruff token stream at `paren_depth == 0` to replace `interface` (9 bytes) with `class    ` (9 bytes) only when followed by `Identifier` and `:` / `[` / `(`, leaving variables named `interface` untouched and preserving exact byte/line/column offsets. `backend_py/` rewrites inline `{ k: T }` annotations into generated `TypedDict` classes so Python 3.14 `typing.get_type_hints()` does not raise `NameError`.
3. **C++20 numeric parity:** Generated C++20 has no `<Python.h>` dependency and compiles with `-std=c++20 -O3 -pthread -ffp-contract=off -shared -fPIC`. Helpers implement Python negative floor division/modulo (`-7 // 2 == -4`, `-7 % 2 == 1`), `std::llrint` banker's rounding (`round(2.5) == 2`), checked shifts/powers, and `__builtin_*_overflow` falling back to Python BigInt on overflow (including `INT64_MIN // -1`).
4. **Memory & parallelism:** `i64_array` / `f64_array` (`array.array`), `memoryview`, and NumPy buffers pass $O(1)$ pointers; `str` uses `PyUnicode_AsUTF8AndSize` pinned for the call duration; boxed `list[int]` / `list[float]` parameters trigger a marshaling cost hint in `sabik explain`. `par_range` checks for data races and non-deterministic float reductions at compile time (`E012`) and spawns `std::thread` chunks when `n >= 16384`.
5. **Compiler discovery & portability:** `compiler.rs` checks `PYS_CXX` → `g++` → `clang++` → `zig c++`, caching per-function `.so` regions in `~/.sabik/cache/`. If no C++ compiler is present (`SABIK_NO_CXX=1`), execution falls back to Python. `sabik build` defaults to `--target-cpu=portable` and embeds compiled `.so` bytes via base64 so built executables do not depend on host cache paths.
6. **Embedded CPython (`PyO3 0.30.1`):** `build.rs` queries `python3` `sysconfig` (`LIBDIR`, `LDLIBRARY`, `INSTSONAME`) and symlinks `OUT_DIR/<LDLIBRARY>` when `-dev` symlinks are absent.

---

## 3. Repository Structure

```text
sabik/
├── PLAN.md                      # Architecture & roadmap (this file)
├── PROJECT_INDEX.md             # File/symbol/SHA-256 registry & verification log
├── README.md                    # Usage, benchmarks & current limitations
├── LICENSE                      # MIT License
├── Cargo.toml                   # `sabik` (lib) + `pys` (bin)
├── build.rs                     # Dynamic `sysconfig` libpython symlink helper
├── llms.txt                     # Compact CLI & `.pys` reference (`sabik docs --llm`)
├── benchmarks/bench.py          # Reproducible CPython vs Sabik benchmark
├── .github/workflows/ci.yml     # GitHub Actions CI
├── src/
│   ├── main.rs, lib.rs, cli.rs, diagnostics.rs, source_map.rs
│   ├── project/                 # config.rs, cache_db.rs, scaffold.rs
│   ├── frontend/                # preprocessor.rs, parser.rs, types.rs, stubs.rs, type_checker.rs
│   ├── ir/                      # hir.rs, effects.rs, analysis.rs, explain.rs
│   ├── backend_py/              # transformer.rs, emitter_py.rs, formatter.rs
│   ├── ai/                      # context_slicer.rs, schema_gen.rs, fuzzer.rs, mcp_server.rs
│   ├── codegen/                 # abi.rs, cpp_gen.rs, compiler.rs, bridge.rs, bundler.rs
│   ├── runtime/                 # executor.rs, sandbox.rs, embedded_py.rs, native_stdlib.rs, pkg_manager.rs
│   └── lsp/                     # server.rs
├── examples/                    # valid.pys, type_error.pys, legacy.py, hot_loop.pys
└── tests/                       # phase1a_core.rs, phase1b_ai_sandbox.rs, phase2_codegen.rs, phase3_runtime.rs, phase4_tooling.rs
```

---

## 4. Implementation Status (`v0.1.0` — 87/87 tests passing)

- **Core Frontend & Static Analysis:** `ruff_python_parser = "=0.0.24"` (`PY314`), UTF-8 `SourceMap`, `FixPatch`, `HirModule`, transitive `@pure`/`@allow` (`E011`), `par_range` verifier (`E012`), `sabik explain`, `sabik inspect`, `sabik emit-py`, `sabik init`, `sabik test`.
- **AI-Native Tooling & Linux Sandbox:** Child-isolated Linux Landlock + Seccomp-BPF + `env_clear` sandbox, `sabik context`, `sabik schema`, `sabik test --fuzz`, `sabik mcp` (`check_virtual`).
- **Bit-Exact C++20 Codegen:** Scalar `interface` & `list[Interface]` contiguous struct-slice lowering, `static inline` pure helper inlining, multi-core `std::thread` `par_range`, per-region cache, and Tier-3 compiler-less fallback.
- **Embedded Runtime & Tooling:** `PyO3 0.30.1` + dynamic `build.rs`, multi-file `.pys` `sys.meta_path` hook, `pys_native` shims (auto-wired into `parse_json[T]` in `--embedded` mode), `sabik fmt`, `sabik add`, portable embedded-`.so` `sabik build`, and incremental `sig_sha256` multi-file `sabik lsp`.

---

## 5. Development Workflow (`Git` + `PROJECT_INDEX.md`)

1. **Read `PROJECT_INDEX.md` first:** Gives humans and AI agents an immediate overview of all modules, public symbols, and last verified test status without scanning the entire repository or reading long commit histories.
2. **Use `Git` for safety & line-level diffs:** Run `git status` / `git diff` during active edits, commit verified milestones cleanly, and use branches for experimental changes so rollbacks are always one command away.
3. **No unilateral destructive Git commands:** NEVER run `git restore` (or `git checkout -- <file>` / `git reset --hard`) without explicit user approval, to prevent silently discarding uncommitted work.
4. **Keep `PROJECT_INDEX.md` in sync before committing:** After `cargo test` passes, update changed file entries and append a verification row to `PROJECT_INDEX.md` in the same commit.
