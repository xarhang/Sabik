# PyStrict (`pys`) CLI Reference

## `pys check`
Statically type-check a `.pys` or `.py` file.

```bash
pys check <file> [--json] [--fix] [--strict]
pys check --stdin --as <virtual_path.pys> [--json] [--strict]
```

- `--json` — emit structured JSON diagnostics (`status`, `file`, `diagnostics[]` with `line`, `column`, `code`, `message`, `suggested_fix`, `fix_patch`).
- `--fix` — apply deterministic `FixPatch` edits in-place.
- `--stdin --as <path>` — check source from stdin without writing a temporary file.
- `--strict` — enforce strict `.pys` rules on a `.py` file even without `# pys: strict`.

---

## `pys run`
Compile and execute a `.pys` or `.py` file.

```bash
pys run <file> [--strict] [--embedded] [--sandbox [SANDBOX FLAGS]] [-- <script args>]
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
- `PYS_NO_CXX=1` — disable C++20 compilation and force Tier-3 Python fallback.

---

## `pys test`
Discover and run `test_*.pys` and `test_*.py` suites, or run the deterministic type-directed fuzzer.

```bash
pys test [target] [--json] [--fuzz]
```

- `--fuzz` — generate edge-case inputs (`0`, `-1`, `INT64_MAX`, `NaN`, empty strings, Unicode) for pure typed functions and check for unexpected crashes.

---

## `pys explain` & `pys inspect`
Inspect compilation decisions and generated code.

```bash
pys explain <file> [--json]
pys inspect <file> --target py|cpp
```

---

## `pys emit-py`
Export plain `.py` and `.pyi` files with zero PyStrict runtime dependency.

```bash
pys emit-py <file> [--out-dir <dir>]
```

---

## `pys build`
Bundle a `.pys` or `.py` script (and any compiled native `.so` regions) into a self-contained executable.

```bash
pys build <file> [-o <output>] [--target-cpu portable|native]
```

---

## `pys context`, `pys schema`, `pys mcp`, `pys docs`
Tooling for editors and coding agents.

```bash
pys context <file>[:<symbol>] [--json]
pys schema <file> --target mcp|openai|gemini
pys mcp
pys docs [--llm]
```

---

## `pys lsp`, `pys fmt`, `pys add`, `pys init`
Project workflow utilities.

```bash
pys lsp                         # Start incremental stdio Language Server
pys fmt <file> [--check]        # Format .pys / .py source
pys add <pkg1> [pkg2...]        # Install packages into .venv via uv or pip
pys init [dir] [--force]        # Scaffold pys.toml, .vscode/settings.json, .mcp.json, AGENTS.md
```
