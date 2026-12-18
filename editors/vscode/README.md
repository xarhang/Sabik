# PyStrict VS Code / Cursor Extension

Provides `.pys` syntax highlighting (`interface`, `i64_array`, `f64_array`, `par_range`, `parse_json`, `schema_of`, `@pure`, `@allow`, `@fast_math`, plus full Python 3.14 syntax), indentation rules, and a zero-dependency LSP client wired to `pys lsp` for live type/capability diagnostics and execution-tier hover info.

## Local Install

1. Install `pys` (e.g. via `./install.sh` so `pys` is on your `PATH`).
2. Copy or symlink this folder into your VS Code / Cursor extensions directory:
   ```bash
   ln -s "$(pwd)/editors/vscode" ~/.vscode/extensions/pystrict-vscode-0.1.0
   ```
3. Reload the editor window (`Developer: Reload Window`).

If `pys` is not on your `PATH`, set `"pystrict.lsp.path": "/path/to/pys"` in your editor `settings.json`.
