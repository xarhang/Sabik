use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum TargetCpu {
    #[default]
    Native,
    Portable,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProjectConfig {
    #[serde(default = "default_project_name")]
    pub name: String,
    #[serde(default = "default_python_version")]
    pub python_version: String,
    #[serde(default = "default_true")]
    pub strict_pys: bool,
    #[serde(default)]
    pub strict_py: bool,
    #[serde(default)]
    pub target_cpu: TargetCpu,
    #[serde(default)]
    pub fast_math: bool,
    #[serde(default)]
    pub extra_paths: Vec<String>,
}

fn default_project_name() -> String {
    "sabik-project".to_string()
}

fn default_python_version() -> String {
    "3.14".to_string()
}

fn default_true() -> bool {
    true
}

impl Default for ProjectConfig {
    fn default() -> Self {
        Self {
            name: default_project_name(),
            python_version: default_python_version(),
            strict_pys: true,
            strict_py: false,
            target_cpu: TargetCpu::Native,
            fast_math: false,
            extra_paths: Vec::new(),
        }
    }
}

/// Detect `# sabik: strict` or `# pys: strict` pragma within the top 10 lines of a `.py` file.
pub fn has_strict_pragma(source: &str) -> bool {
    for line in source.lines().take(10) {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("#!") {
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix('#') {
            let normalized: String = rest
                .chars()
                .filter(|c| !c.is_whitespace())
                .collect::<String>()
                .to_lowercase();
            if normalized.contains("sabik:strict") || normalized.contains("pys:strict") {
                return true;
            }
        }
    }
    false
}

/// Locate nearest `sabik.toml` (falling back to legacy `pys.toml`) walking upward from `start`.
pub fn discover_project(start: &Path) -> (PathBuf, ProjectConfig) {
    let dir = if start.is_file() {
        start.parent().unwrap_or_else(|| Path::new("."))
    } else {
        start
    };
    let mut cur = dir.to_path_buf();
    loop {
        for manifest_name in ["sabik.toml", "pys.toml"] {
            let manifest = cur.join(manifest_name);
            if manifest.is_file() {
                if let Ok(text) = std::fs::read_to_string(&manifest) {
                    if let Ok(cfg) = toml::from_str::<ProjectConfig>(&text) {
                        return (cur, cfg);
                    }
                }
                return (cur, ProjectConfig::default());
            }
        }
        if !cur.pop() {
            break;
        }
    }
    (dir.to_path_buf(), ProjectConfig::default())
}

/// Resolve the active Python interpreter: `VIRTUAL_ENV` -> project `.venv`/`venv` -> `python3`.
pub fn resolve_python_interpreter(project_root: &Path) -> PathBuf {
    if let Ok(venv) = std::env::var("VIRTUAL_ENV") {
        let candidate = PathBuf::from(&venv).join("bin").join("python");
        if candidate.is_file() {
            return candidate;
        }
        let win_candidate = PathBuf::from(&venv).join("Scripts").join("python.exe");
        if win_candidate.is_file() {
            return win_candidate;
        }
    }
    for venv_name in [".venv", "venv"] {
        let candidate = project_root.join(venv_name).join("bin").join("python");
        if candidate.is_file() {
            return candidate;
        }
    }
    if cfg!(windows) {
        PathBuf::from("python")
    } else {
        PathBuf::from("python3")
    }
}

/// Discover `.venv` / `venv` / `PYTHONPATH` site-packages directories (Unix & Windows) for PEP 561 stub loading.
pub fn resolve_site_packages(project_root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut roots = Vec::new();
    if let Ok(venv) = std::env::var("VIRTUAL_ENV") {
        roots.push(PathBuf::from(venv));
    }
    roots.push(project_root.join(".venv"));
    roots.push(project_root.join("venv"));

    for root in roots {
        for lib_name in ["lib", "lib64"] {
            let lib_dir = root.join(lib_name);
            if let Ok(entries) = std::fs::read_dir(&lib_dir) {
                for entry in entries.flatten() {
                    let sp = entry.path().join("site-packages");
                    if sp.is_dir() && !out.contains(&sp) {
                        out.push(sp);
                    }
                }
            }
        }
        let win_sp = root.join("Lib").join("site-packages");
        if win_sp.is_dir() && !out.contains(&win_sp) {
            out.push(win_sp);
        }
    }
    if let Some(pp) = std::env::var_os("PYTHONPATH") {
        for entry in std::env::split_paths(&pp) {
            if entry.is_dir() && !out.contains(&entry) {
                out.push(entry);
            }
        }
    }
    out
}
