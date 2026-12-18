# Changelog

All notable changes to PyStrict (`pys`) are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Open-source governance and documentation: `SECURITY.md`, `CHANGELOG.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`, GitHub issue/PR templates, and `docs/` (`language-guide.md`, `cli-reference.md`, `error-codes.md`).
- World-class verification suite (`80` tests total): AddressSanitizer + UndefinedBehaviorSanitizer + `-Wall -Wextra -Werror` on generated C++20, ThreadSanitizer (`-fsanitize=thread`) on multi-core `par_range`, Csmith-style 50-program random differential fuzzer, 8-thread concurrent `.so` cache race test, Landlock symlink escape & memory-bomb containment, 1,000-case no-panic UTF-8/syntax fuzz harness, 100% host Python stdlib top-level corpus, and adversarial torture tests.
- CI enforcement for `cargo fmt --check` and `cargo clippy --all-targets -- -D warnings`.

### Fixed
- Eliminate signed-overflow UB in `pys_shl_i64` (now uses `__builtin_mul_overflow`) and prevent nullptr/OOB dereferences on empty slices in `pys_load_elem` / `pys_bounds_idx` (verified under ASan + UBSan).
- Escape C++20 reserved keywords (`auto`, `switch`, `template`, `double`, `new`, `this`, `namespace`, `virtual`, etc.) in `src/codegen/cpp_gen.rs` so valid Python variables, parameters, loop variables, and `interface` fields compile natively without `g++`/`clang++` collisions.
- Report `E001` return type mismatch diagnostics at the exact `return` statement line and column instead of the `def` header.
- Preserve container type when slicing `list[T]`, `i64_array`, `f64_array`, and `bytes` (`squares[:3]` now infers `list[int]` instead of `int`).
- Allow structural `ObjectShape` literals (e.g. `{"count": 1}`) to assign to typed `dict[str, V]` when all field types are assignable to `V`.
- Detect outer local `float` variables in `par_range` `E012` determinism checks (not only function parameters).

## [0.1.0] - 2026-12-18

### Added
- **Frontend & Type Checker (`.pys` and `.py`):**
  - Lexer-verified 0-byte-shift `.pys` preprocessor (`interface` declarations and inline `{ key: type }` annotations) paired with `ruff_python_parser = "=0.0.24"` targeting Python 3.14 syntax.
  - Strict static checking for `.pys` (and `# pys: strict` `.py` files) with `E001`–`E012` diagnostics, machine-applicable `FixPatch` (`--fix`), `--json` output, and `--stdin --as <path>` support.
  - `None` and `isinstance()` union narrowing, `async def` / `await` checking, auto-imported typing prelude, and UTF-8 / Unicode column-accurate `SourceMap` with traceback remapping.
  - Transitive static capability checking (`@pure`, `@allow(...)`, `E011`) and `par_range` parallel safety analysis (`E012`).
- **Python Backend & Interop:**
  - Zero-cost internal call erasure, PEP-649-safe `TypedDict` lowering (including reserved-keyword keys), `parse_json[T]` and `schema_of[T]`, and `pys emit-py` for exporting plain `.py` + `.pyi` files.
- **Hybrid C++20 Hot-Loop Compiler:**
  - Selective C++20 codegen for pure numeric loops, typed contiguous buffers (`i64_array`, `f64_array`, `memoryview`, NumPy), scalar `interface` and `list[Interface]` slices, `static inline` helpers, and multi-threaded `par_range`.
  - Python-compatible math semantics (`-ffp-contract=off`, negative floor division/modulo, ties-to-even `round`, checked `int64` overflow fallback to Python `int`, and trap-to-exception translation).
  - Per-region SHA-256 cache under `~/.pys/cache/` with clean Tier-3 Python fallback when no C++ compiler is available (`PYS_NO_CXX=1`).
- **Embedded Runtime & Linux Sandbox:**
  - In-process embedded CPython (`PyO3 0.30.1`) with dynamic `build.rs` `sysconfig` linking, `sys.meta_path` multi-file `.pys` import hook, and `pys_native` Rust shims (`json_loads`, `sha256_hex_py`, `read_text`).
  - Child-process Linux sandbox (`pys run --sandbox`) using Landlock, `x86_64`/`aarch64` Seccomp-BPF, environment scrubbing, `rlimit`, and `ctypes`/`cffi` import audit hooks.
- **Tooling & Editor Support:**
  - `pys mcp` stdio MCP server, `pys lsp` incremental stdio Language Server, `pys context`, `pys schema` (`mcp`, `openai`, `gemini`), `pys test --fuzz`, `pys explain`, `pys inspect`, `pys fmt`, `pys add`, `pys build`, `pys init`, and `pys docs --llm`.
  - Local VS Code / Cursor `.pys` TextMate grammar under `editors/vscode/`.
