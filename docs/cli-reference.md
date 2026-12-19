# Sabik (`sabik`) CLI Reference

## `sabik check`
Statically type-check a `.pys` or `.py` file.

```bash
sabik check <file> [--json] [--fix] [--strict]
sabik check --stdin --as <virtual_path.pys> [--json] [--strict]
```

- `--json` — emit structured JSON diagnostics (`status`, `file`, `diagnostics[]` with `line`, `column`, `code`, `message`, `suggested_fix`, `fix_patch`).
- `--fix` — apply deterministic `FixPatch` edits in-place.
- `--stdin --as <path>` — check source from stdin without writing a temporary file.
- `--strict` — enforce strict `.pys` rules on a `.py` file even without `# sabik: strict`.

---

## `sabik run`
Compile and execute a `.pys` or `.py` file.

```bash
sabik run <file> [--strict] [--embedded] [--sandbox [SANDBOX FLAGS]] [-- <script args>]
```

- `--embedded` — run in-process via embedded CPython (`PyO3`), enabling the `sys.meta_path` multi-file `.pys` import hook and `pys_native` Rust stdlib shims.
- `--sandbox` — execute in an isolated child process (Linux Landlock + Seccomp-BPF + `env_clear` + `rlimit` + `ctypes`/`cffi` audit hook).
  - `--allow-read <path>` (repeatable)
  - `--allow-write <path>` (repeatable)
  - `--allow-net` (permit network sockets; blocked by Seccomp-BPF when omitted)
  - `--allow-env <VAR>` (repeatable)
  - `--max-time-ms <ms>` (default `5000`)
  - `--max-mem-mb <mb>` (default `512`)

Environment variables:
- `SABIK_NO_CXX=1` — disable C++20 compilation and force Tier-3 Python fallback.

---

## `sabik test`
Discover and run `test_*.pys` and `test_*.py` suites, or run the deterministic type-directed fuzzer.

```bash
sabik test [target] [--json] [--fuzz]
```

- `--fuzz` — generate edge-case inputs (`0`, `-1`, `INT64_MAX`, `NaN`, empty strings, Unicode) for pure typed functions and check for unexpected crashes.

---

## `sabik explain` & `sabik inspect`
Inspect compilation decisions and generated code.

```bash
sabik explain <file> [--json]
sabik inspect <file> --target py|cpp
```

---

## `sabik emit-py`
Export plain `.py` and `.pyi` files with zero Sabik runtime dependency.

```bash
sabik emit-py <file> [--out-dir <dir>]
```

---

## `sabik build`
Bundle a `.pys` or `.py` script (and any compiled native `.so` regions) into a self-contained executable.

```bash
sabik build <file> [-o <output>] [--target-cpu portable|native]
```

---

## `sabik context`, `sabik schema`, `sabik mcp`, `sabik docs`
Tooling for editors and coding agents.

```bash
sabik context <file>[:<symbol>] [--json]
sabik schema <file> --target mcp|openai|gemini
sabik mcp
sabik docs [--llm]
```

---

## `sabik lsp`, `sabik fmt`, `sabik add`, `sabik init`
Project workflow utilities.

```bash
sabik lsp                         # Start incremental stdio Language Server
sabik fmt <file> [--check]        # Format .pys / .py source
sabik add <pkg1> [pkg2...]        # Install packages into .venv via uv or pip
sabik init [dir] [--force]        # Scaffold sabik.toml, .vscode/settings.json, .mcp.json, AGENTS.md
```
