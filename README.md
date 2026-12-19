# PyStrict (`pys`)

[![CI](https://github.com/xarhang/pystrict/actions/workflows/ci.yml/badge.svg)](https://github.com/xarhang/pystrict/actions/workflows/ci.yml)
[![Docs](https://img.shields.io/badge/Docs-GitHub%20Pages-0284c7.svg)](https://xarhang.github.io/pystrict/)
[![License: MIT](https://img.shields.io/badge/License-MIT-blue.svg)](./LICENSE)
[![Python 3.12+](https://img.shields.io/badge/Python-3.12%2B-3776AB.svg)](https://www.python.org/)

A Rust-based CLI, static type checker, hybrid C++20 hot-loop compiler, and Linux kernel sandbox built for **AI engineering teams and Python production compute modules**.

Rather than acting as an untyped drop-in JIT or forcing a rewrite away from Python, PyStrict runs alongside your existing `.venv`, `uv`, NumPy, PyTorch, and FastAPI setup. Existing `.py` files execute unchanged (zero lock-in), while `.pys` modules add `interface` declarations, inline `{ key: type }` annotations, and an auto-imported typing prelude—all backed by one shared typed HIR (`HirModule`) and exportable back to plain `.py` + `.pyi` via `pys emit-py`.

### Why One Shared HIR?
Because PyStrict keeps type, effect, and loop information inside a single `HirModule`, it handles four workflows that separate stacked tools cannot share cleanly:
1. **`interface` & `list[Interface]` in C++20 loops with BigInt safety:** Unlike Numba (which rejects `TypedDict`/Pydantic) or Cython (silent `int64` overflow in `.pyx`), scalar `interface` and `list[Interface]` loops compile to C++20 and trap integer overflow cleanly back to Python `int`.
2. **One type definition across three boundaries:** Static checks, zero-cost verified internal calls, recursive `parse_json[T]` validation on untrusted inputs, and `pys schema --target mcp|openai|gemini` all read the same type table.
3. **Compile-time `@pure`/`@allow` + `<5ms` Linux kernel sandbox:** Capability contracts (`E011`) and child-process `Landlock` + `Seccomp-BPF` isolation protect untrusted tool execution without Docker overhead.
4. **In-RAM AI verification (`pys mcp`):** Agents run `check_virtual` without writing temporary files and receive type errors, `FixPatch` edits, `@pure` violations, and C++→Python tier regressions in a single JSON response.

### Where PyStrict Fits in the Ecosystem
In practice, PyStrict does not try to replace `uv`, `PyTorch`, or `FastAPI`, nor does it act as a blanket JIT for untyped legacy frameworks. Its real-world alternative is a stacked pipeline of separate tools (`Pyright/ty + Pydantic + Cython/Numba + Docker`):

| Category | Existing Tools | Where They Excel | What PyStrict (`pys`) Connects |
|---|---|---|---|
| **Type Checkers** | `Pyright`, `Mypy`, `ty` | Large legacy repos, `typeshed`, `ParamSpec`/`@overload` | Keeps types alive after checking to drive C++20 loops, boundary checks & `@pure` |
| **Schemas** | `Pydantic v2`, `instructor` | FastAPI integration & rich Python validators | Zero-cost internal calls + `parse_json[T]` + `pys schema` + compilable `interface` loops |
| **CPU Loops** | `Numba`, `Cython`, `Codon` | Mature NumPy JIT / low-level `.pyx` C extensions | Compiles `interface` & `list[Interface]` loops with CPython BigInt overflow fallback |
| **Sandboxes** | `Docker`, `E2B` (Firecracker) | Multi-tenant cloud VM isolation | `<5ms` Linux kernel `Landlock` + `Seccomp-BPF` isolation locally with compile-time `@pure` |
| **Superset** | `Mojo` | Low-level GPU/AI kernel authoring | MIT single Rust binary on CPython/PyPI with clean exit back to `.py`/`.pyi` (`pys emit-py`) |

---

## What it does

- **Static checking for `.pys` and `.py` (`pys check`):** Uses `ruff_python_parser` (`Python 3.14` target) to check annotations, variable reassignment, structural `interface` / inline object shapes, `Literal[...]` values, `Generic` / `TypeVar` / PEP 695 `def f[T]` functions, `Protocol` structural conformance, `@dataclass` constructors/inheritance, class methods, `None` and `isinstance()` union narrowing, and `async def`/`await` types. Supports checking directories (`pys check <dir>`) and cross-module local `.pys` stubs. Outputs human-readable diagnostics or JSON (`--json`) with optional in-place fixes (`--fix`) and in-memory checking (`--stdin --as <path>`).
- **Selective C++20 compilation for numeric loops (`pys run`):** Pure functions containing numeric loops, contiguous typed arrays (`i64_array`, `f64_array`, `memoryview`, NumPy buffers), scalar `interface` or `list[Interface]` parameters, or `par_range` loops are compiled to C++20 shared libraries (`g++` / `clang++` / `zig c++`) and cached per function region under `~/.pys/cache/`. Dynamic Python code and non-loop functions continue running normally on CPython.
- **Python-compatible math semantics in compiled loops:**
  - Uses `-ffp-contract=off` by default so floating-point arithmetic matches CPython IEEE-754 rounding (`0.1 * 10 + -1 == 0.0`).
  - Matches Python negative floor division and modulo (`-7 // 2 == -4`, `-7 % 2 == 1`) and ties-to-even `round(2.5) == 2`.
  - Checks `int64` arithmetic with `__builtin_*_overflow` and falls back to Python's arbitrary-precision `int` on overflow (including `INT64_MIN // -1` and large left shifts).
  - Translates division by zero, out-of-bounds indexing, and negative bit-shifts into standard Python `ZeroDivisionError`, `IndexError`, and `ValueError` exceptions instead of crashing.
- **Boundary validation & schema generation:** Statically verified internal `.pys` calls skip redundant runtime type wrappers; untrusted entrypoints and `parse_json[User](raw)` validate against flat AOT-specialized compile-time schema tables (`Literal` emits JSON Schema `"enum"`, and `--embedded` mode streams via Rust `serde_json` / `pys_native.json_loads`). `pys schema` exports JSON Schema definitions for `mcp`, `openai`, and `gemini` tool/structured-output formats.
- **Static capability annotations & Linux sandbox:** Functions marked `@pure` or `@allow("fs_read")` are checked transitively across the call graph (`E011`). On Linux, `pys run --sandbox` executes code in an isolated child process with scrubbed environment variables, POSIX `rlimit` caps, Landlock filesystem/TCP rules, Seccomp-BPF socket filtering (blocking UDP/TCP/UNIX sockets when `--allow-net` is omitted), and a `ctypes`/`cffi` import audit hook.
- **Editor & coding-agent tooling:** Includes a stdio LSP server (`pys lsp`), a stdio MCP server (`pys mcp`), AST/signature context slicing (`pys context <file:symbol>`), code inspection (`pys inspect --target py|cpp`), type-directed boundary fuzzing (`pys test --fuzz`), a formatter (`pys fmt`), and a standalone bundler (`pys build`).

---

## Benchmarks

Reproducible locally with `python3 benchmarks/bench.py` after building the release binary.
Measured on Linux `x86_64` (AVX2) against `CPython 3.14.4` (warm `.pys` cache, 2,000,000 iterations each):

| Workload | CPython 3.14.4 | `pys run` (warm cache) | Speedup |
|---|---:|---:|---:|
| `sum_sq` (checked `int64` loop) | `124.96 ms` | `0.80 ms` | `156.2x` |
| `par_sum_sq` (`par_range` multi-thread) | `127.27 ms` | `0.95 ms` | `134.0x` |
| `dot_f64` (`f64_array` buffer) | `185.22 ms` | `2.63 ms` | `70.4x` |
| `struct_loop` (`interface Point` loop) | `385.68 ms` | `2.27 ms` | `169.9x` |

Note: These benchmarks measure pure CPU-bound loops where C++20 codegen applies. First-run cold compilation invokes `g++`/`clang++` in parallel per uncached region (`1,227 ms` wall time for a 4-region file in `benchmarks/bench_compare.py`). For 10,000 `parse_json[User]` validations, AOT streaming takes `16.69 ms` (`--embedded`) / `23.49 ms` (default). I/O-bound, database, or dynamic Python workloads run at normal CPython speed.

---

## Installation & Usage

Download prebuilt binaries with `.sha256` checksums from [GitHub Releases (`v0.1.0`)](https://github.com/xarhang/pystrict/releases/tag/v0.1.0) (linked against Python 3.13), or build from source for your local Python 3.12–3.14 via Rust (`cargo`) and optionally `g++` or `clang++` for native C++20 loop compilation (without a C++ compiler, `pys` falls back cleanly to Python):

```bash
# Build release binary (or run ./install.sh to install into ~/.local/bin/pys)
cargo build --release
```

For optional `.pys` syntax highlighting and real-time LSP diagnostics in VS Code / Cursor, see [editors/vscode/README.md](./editors/vscode/README.md). Using the VS Code extension is **optional**—CLI workflows (`pys check --json`) and AI coding agents (`pys mcp`) work directly without any editor extension.

### AI Agent Skill (`SKILL.md`)

Install the cross-agent PyStrict skill ([skills/pystrict/SKILL.md](./skills/pystrict/SKILL.md)) for Antigravity, Claude Code, Cursor, Codex, or OpenCode:

```bash
npx skills add xarhang/pystrict
# Or copy skills/pystrict/ manually into .agents/skills/pystrict/ (or ~/.gemini/antigravity/skills/pystrict/)
```

Common commands:

```bash
# Type-check a file or directory
./target/release/pys check examples/valid.pys --json
./target/release/pys check examples/multi_file_app
./target/release/pys check examples/type_error.pys --json

# Run .pys (including multi-file local .pys imports with C++20 acceleration) or standard .py files
./target/release/pys run examples/valid.pys
./target/release/pys run examples/multi_file_app/main.pys
./target/release/pys run examples/hot_loop.pys
./target/release/pys run examples/legacy.py

# Run in-process with embedded CPython (PyO3) and multi-file .pys import hook
./target/release/pys run --embedded examples/valid.pys

# Run inside the Linux child-process sandbox
./target/release/pys run --sandbox examples/valid.pys

# Inspect execution tiers, effects, and generated code
./target/release/pys explain examples/hot_loop.pys
./target/release/pys inspect examples/hot_loop.pys --target cpp

# Export plain .py and .pyi files (single file or directory)
./target/release/pys emit-py examples/valid.pys --out-dir dist/
./target/release/pys emit-py examples/multi_file_app --out-dir dist/

# Build a self-contained executable (embeds compiled .so regions)
./target/release/pys build examples/valid.pys -o ./valid_app

# Coding-agent utilities
./target/release/pys docs --llm
./target/release/pys context examples/valid.pys:format_user
./target/release/pys schema examples/valid.pys --target openai
./target/release/pys test examples/valid.pys --fuzz
```

---

## Current Limitations (`v0.1.0`)

- **Sandbox platform support:** Kernel Landlock and Seccomp-BPF enforcement is Linux-only (`x86_64` and `aarch64`). On other platforms, only environment scrubbing and Python audit hooks apply.
- **Package management:** `pys add` delegates to `uv` or `python3 -m pip` inside `.venv` rather than implementing a separate dependency resolver.
- **Dynamic Python constructs:** Functions using `eval()`, runtime reflection, or arbitrary untyped objects fall back to CPython (`1x` speed) while keeping full compatibility.

---

## Documentation

- **Website & Searchable Docs:** https://xarhang.github.io/pystrict/
- [docs/language-guide.md](./docs/language-guide.md) — `.pys` syntax, capabilities, and native loop guide.
- [docs/cli-reference.md](./docs/cli-reference.md) — CLI commands and flags.
- [docs/error-codes.md](./docs/error-codes.md) — `E001`–`E012` diagnostic reference.
- [SECURITY.md](./SECURITY.md) — Vulnerability reporting and `--sandbox` threat model.
- [CONTRIBUTING.md](./CONTRIBUTING.md) — Local development setup, guidelines, and PR checklist.
- [CHANGELOG.md](./CHANGELOG.md) — Version history.
- [PLAN.md](./PLAN.md) — Architecture, design trade-offs, and roadmap.
- [PROJECT_INDEX.md](./PROJECT_INDEX.md) — File/symbol registry and verification log.
- [llms.txt](./llms.txt) — Compact CLI and `.pys` syntax reference (`pys docs --llm`).
- [llms-full.txt](./llms-full.txt) — Complete single-file reference for AI coding agents (`pys docs --llm-full`).
- [skills/pystrict/SKILL.md](./skills/pystrict/SKILL.md) — Portable Agent Skill for Antigravity, Claude Code, Cursor, Codex, and OpenCode.
- [LICENSE](./LICENSE) — MIT License.
