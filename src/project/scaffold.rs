use anyhow::Result;
use std::path::{Path, PathBuf};

/// Scaffold `pys.toml`, `.vscode/settings.json`, `.mcp.json`, and `AGENTS.md`
/// so IDEs and AI coding agents work seamlessly on Day 1.
pub fn init_project(dir: &Path, force: bool) -> Result<Vec<PathBuf>> {
    std::fs::create_dir_all(dir)?;
    let mut created = Vec::new();

    let project_name = dir
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("pystrict-app");

    let pys_toml = dir.join("pys.toml");
    if force || !pys_toml.exists() {
        let content = format!(
            "name = \"{project_name}\"\n\
             python_version = \"3.14\"\n\
             strict_pys = true\n\
             strict_py = false\n\
             target_cpu = \"native\"\n\
             fast_math = false\n"
        );
        std::fs::write(&pys_toml, content)?;
        created.push(pys_toml);
    }

    let vscode_dir = dir.join(".vscode");
    std::fs::create_dir_all(&vscode_dir)?;
    let vscode_settings = vscode_dir.join("settings.json");
    if force || !vscode_settings.exists() {
        let content = r#"{
  "files.associations": {
    "*.pys": "python"
  },
  "pystrict.lsp.enable": true
}
"#;
        std::fs::write(&vscode_settings, content)?;
        created.push(vscode_settings);
    }

    let mcp_json = dir.join(".mcp.json");
    if force || !mcp_json.exists() {
        let content = r#"{
  "mcpServers": {
    "pystrict": {
      "command": "pys",
      "args": ["mcp"]
    }
  }
}
"#;
        std::fs::write(&mcp_json, content)?;
        created.push(mcp_json);
    }

    let agents_md = dir.join("AGENTS.md");
    if force || !agents_md.exists() {
        let content = r#"# AI Coding Agent Instructions (PyStrict)

1. Run `pys docs --llm` once to load the concise `.pys` language & CLI rules (<2,000 tokens).
2. Prefer `pys context <file>:<symbol> --json` or the `pystrict` MCP server (`pys mcp`) over reading entire files.
3. Validate candidate edits in memory via `pys check --stdin --as <path> --json` before writing to disk.
4. Run `pys check <file> --json` (and `pys check <file> --fix` for deterministic patches) after edits.
5. Run `pys explain <file> --json` to verify native C++20 tiers, static effects, and zero marshaling cliffs.
6. Run `pys test --json` (and `pys test --fuzz` for boundary checks) before finishing.
"#;
        std::fs::write(&agents_md, content)?;
        created.push(agents_md);
    }

    Ok(created)
}
