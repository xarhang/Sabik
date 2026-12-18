# Contributing to PyStrict (`pys`)

Contributions, bug reports, and test cases are welcome.

## Development Prerequisites

- **Rust** (stable toolchain with `cargo`, `rustfmt`, and `clippy`)
- **Python 3.12+** (with `libpython` shared library available; `build.rs` resolves `INSTSONAME` automatically via `python3 -c "import sysconfig; ..."`)
- **C++20 compiler** (`g++`, `clang++`, or `zig c++`) — optional for building `pys`, required to run native C++20 codegen tests and benchmarks

## Local Setup & Verification

```bash
git clone https://github.com/xarhang/pystrict.git
cd pystrict

# Check formatting and lints
cargo fmt --check
cargo clippy --all-targets -- -D warnings

# Run the full test suite
cargo test

# Build release binary
cargo build --release

# Run benchmarks (optional, requires g++ or clang++)
python3 benchmarks/bench.py
```

## Repository Structure

- `src/frontend/` — `.pys` preprocessor, `ruff_python_parser` wrapper, type system, stub loader, and static type checker
- `src/ir/` — HIR, transitive effect/capability analysis (`@pure`/`@allow`), native region & `par_range` safety analysis
- `src/backend_py/` — Python lowering, runtime boundary validation, `pys emit-py`, and `pys fmt`
- `src/codegen/` — C++20 ABI, code generator, per-region compiler cache, C-API bridge, and `pys build` bundler
- `src/runtime/` — hybrid executor, Linux Landlock/Seccomp sandbox, embedded CPython (`PyO3`), Rust `pys_native` shims, and `.venv` package delegation
- `src/ai/` — AST context slicer, JSON Schema synthesis, type-directed fuzzer, and MCP stdio server
- `src/lsp/` — incremental stdio Language Server
- `tests/` — end-to-end integration tests grouped by subsystem
- `PROJECT_INDEX.md` — architectural file/symbol registry and verification ledger

## Engineering Guidelines

1. **No stubs or `todo!()` in merged code.** Every new feature or bug fix must include focused unit or integration tests in `tests/`.
2. **Preserve Python semantics in C++20 codegen.** Native loops must match CPython behavior on negative floor division/modulo, IEEE-754 rounding (`-ffp-contract=off`), `int64` overflow fallback to BigInt, and standard Python exceptions (`ZeroDivisionError`, `IndexError`, `ValueError`).
3. **Keep error coordinates accurate.** All diagnostics must map back to original `.pys` / `.py` line and 1-based Unicode character columns via `SourceMap`.
4. **Update documentation when behavior changes.** If you add a CLI flag, error code, or module, update `README.md`, `docs/`, `llms.txt` (if relevant), `CHANGELOG.md`, and `PROJECT_INDEX.md`.

## Pull Request Checklist

- [ ] `cargo fmt --check` passes
- [ ] `cargo clippy --all-targets -- -D warnings` passes
- [ ] `cargo test` passes with zero failures and zero warnings
- [ ] New behavior or bug fix has a corresponding test case
- [ ] `CHANGELOG.md` (`[Unreleased]`) and `PROJECT_INDEX.md` are updated if files or public behavior changed
