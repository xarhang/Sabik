use crate::backend_py::transformer::emit_runtime_python;
use crate::codegen::bridge::build_native_bridge;
use crate::codegen::compiler::compile_or_load_region;
use crate::codegen::cpp_gen::generate_cpp_regions;
use crate::diagnostics::{CheckReport, Severity};
use crate::frontend::compile_source;
use crate::project::config::{discover_project, resolve_python_interpreter};
use crate::source_map::SourceMap;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::process::Command;

#[derive(Debug, Clone)]
pub struct ExecOutput {
    pub exit_code: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Remap generated temp-file traceback lines back to exact original `.pys` file & line numbers.
pub fn remap_traceback(stderr: &str, temp_path: &str, orig_path: &str, sm: &SourceMap) -> String {
    let mut out = String::with_capacity(stderr.len());
    for line in stderr.lines() {
        if line.contains(temp_path) {
            let replaced = line.replace(temp_path, orig_path);
            if let Some(pos) = replaced.find(", line ") {
                let after = &replaced[pos + 7..];
                let num_end = after
                    .find(|c: char| !c.is_ascii_digit())
                    .unwrap_or(after.len());
                if let Ok(gen_line) = after[..num_end].parse::<usize>() {
                    if let Some(orig_line) = sm.map_generated_line(gen_line) {
                        let mut fixed = String::new();
                        fixed.push_str(&replaced[..pos + 7]);
                        fixed.push_str(&orig_line.to_string());
                        fixed.push_str(&after[num_end..]);
                        out.push_str(&fixed);
                        out.push('\n');
                        continue;
                    }
                }
            }
            out.push_str(&replaced);
            out.push('\n');
        } else {
            out.push_str(line);
            out.push('\n');
        }
    }
    out
}

/// Compile and execute a `.pys` or `.py` file via the discovered `.venv` or system `python3`.
pub fn execute_file(file: &Path, args: &[String], force_strict: bool) -> Result<ExecOutput> {
    let source = std::fs::read_to_string(file)
        .with_context(|| format!("Failed to read '{}'", file.display()))?;
    let compiled = compile_source(file, &source, force_strict);

    let has_errors = compiled
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error);
    if has_errors {
        let report = CheckReport::new(file.display().to_string(), compiled.diagnostics);
        return Ok(ExecOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: report.format_human(Some(&source)),
        });
    }

    let (project_root, cfg) = discover_project(file);
    let python_bin = resolve_python_interpreter(&project_root);

    let hir = compiled.hir.expect("HIR must exist when 0 errors");
    let analysis = compiled.analysis.unwrap_or_default();
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);

    // Phase 2 Hybrid Router: compile/load per-region C++20 `.so` artifacts for BOTH `.pys` and `.py`!
    let regions = generate_cpp_regions(&hir, &analysis, &source, &compiled.lowered_parse_source);
    let mut compiled_pairs = Vec::new();
    for region in &regions {
        if let Ok(Some(artifact)) = compile_or_load_region(region, cfg.target_cpu) {
            compiled_pairs.push((region.spec.clone(), artifact));
        }
    }

    let bridge = build_native_bridge(&file.display().to_string(), &compiled_pairs);
    let has_native_bridge = !bridge.post_def_bindings.is_empty();

    let exec_path: PathBuf;
    let mut temp_file_guard: Option<PathBuf> = None;

    if hir.is_pys || has_native_bridge {
        let mut final_py = if has_native_bridge {
            let body_no_future = transformed
                .python_source
                .strip_prefix("from __future__ import annotations\n")
                .unwrap_or(&transformed.python_source);
            let mut merged = String::new();
            if transformed
                .python_source
                .starts_with("from __future__ import annotations\n")
            {
                merged.push_str("from __future__ import annotations\n");
            }
            merged.push_str(&bridge.header_code);
            // Inject each `<name> = _pys_wrap_<name>(<name>)` right after its `def <name>` ends
            let mut lines: Vec<String> = body_no_future.lines().map(|l| l.to_string()).collect();
            let header_offset = transformed.header_line_count.saturating_sub(
                if transformed
                    .python_source
                    .starts_with("from __future__ import annotations\n")
                {
                    1
                } else {
                    0
                },
            );
            // Insert in reverse order of end_line so line indices remain valid
            let mut insertions: Vec<(usize, String)> = Vec::new();
            for (py_name, bind_stmt) in &bridge.post_def_bindings {
                if let Some(hf) = hir.get_function(py_name) {
                    let insert_idx = (header_offset + hf.end_line).min(lines.len());
                    insertions.push((insert_idx, bind_stmt.clone()));
                }
            }
            insertions.sort_by_key(|a| std::cmp::Reverse(a.0));
            for (idx, stmt) in insertions {
                lines.insert(idx, stmt);
            }
            merged.push_str(&lines.join("\n"));
            merged.push('\n');
            merged
        } else {
            transformed.python_source.clone()
        };
        if !final_py.ends_with('\n') {
            final_py.push('\n');
        }

        let tmp_name = format!(
            "pys_run_{}_{}.py",
            std::process::id(),
            &hir.hashes.source_sha256[..10]
        );
        let tmp_path = std::env::temp_dir().join(tmp_name);
        std::fs::write(&tmp_path, &final_py)?;
        exec_path = tmp_path.clone();
        temp_file_guard = Some(tmp_path);
    } else {
        exec_path = file.to_path_buf();
    }

    let mut cmd = Command::new(&python_bin);
    cmd.arg(&exec_path);
    cmd.args(args);
    if let Some(parent) = file.parent() {
        let existing_pp = std::env::var("PYTHONPATH").unwrap_or_default();
        let new_pp = if existing_pp.is_empty() {
            parent.display().to_string()
        } else {
            format!("{}:{}", parent.display(), existing_pp)
        };
        cmd.env("PYTHONPATH", new_pp);
    }

    let output = cmd
        .output()
        .with_context(|| format!("Failed to execute '{}'", python_bin.display()))?;

    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    let raw_stderr = String::from_utf8_lossy(&output.stderr).to_string();
    let stderr = if let Some(tmp) = &temp_file_guard {
        let remapped = remap_traceback(
            &raw_stderr,
            &tmp.display().to_string(),
            &file.display().to_string(),
            &transformed.source_map,
        );
        let _ = std::fs::remove_file(tmp);
        remapped
    } else {
        raw_stderr
    };

    Ok(ExecOutput {
        exit_code: output.status.code().unwrap_or(1),
        stdout,
        stderr,
    })
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestCaseResult {
    pub file: String,
    pub name: String,
    pub status: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct TestSuiteReport {
    pub status: String,
    pub passed: usize,
    pub failed: usize,
    pub type_errors: Vec<CheckReport>,
    pub results: Vec<TestCaseResult>,
}

/// Contract-first, mock-safe `pys test` runner:
/// 1. Statically type-checks every discovered test file BEFORE executing a single test.
/// 2. Runs every `def test_*()` function cleanly in Python (preserving `unittest.mock` compatibility).
pub fn run_test_suite(target: &Path) -> Result<TestSuiteReport> {
    let mut files = Vec::new();
    if target.is_file() {
        files.push(target.to_path_buf());
    } else if target.is_dir() {
        collect_test_files(target, &mut files);
    }
    files.sort();

    let mut type_errors = Vec::new();
    let mut results = Vec::new();
    let mut passed = 0usize;
    let mut failed = 0usize;

    let (project_root, _) = discover_project(target);
    let python_bin = resolve_python_interpreter(&project_root);

    for f in &files {
        let src = std::fs::read_to_string(f)?;
        let compiled = compile_source(f, &src, false);
        if compiled
            .diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
        {
            type_errors.push(CheckReport::new(
                f.display().to_string(),
                compiled.diagnostics,
            ));
            failed += 1;
            continue;
        }

        let hir = compiled.hir.expect("HIR exists");
        let transformed = emit_runtime_python(&hir, &src, &compiled.lowered_parse_source);
        let test_fns: Vec<String> = hir
            .functions
            .iter()
            .filter(|func| func.name.starts_with("test_"))
            .map(|func| func.name.clone())
            .collect();

        if test_fns.is_empty() {
            continue;
        }

        let mut harness = transformed.python_source.clone();
        harness.push_str("\nimport json as _tjson, traceback as _ttb\n_tres = []\n");
        for tname in &test_fns {
            harness.push_str(&format!(
                "try:\n    {tname}()\n    _tres.append({{\"name\": \"{tname}\", \"status\": \"passed\", \"error\": None}})\nexcept Exception as _e:\n    _tres.append({{\"name\": \"{tname}\", \"status\": \"failed\", \"error\": f\"{{type(_e).__name__}}: {{_e}}\"}})\n"
            ));
        }
        harness.push_str("print('__PYS_TEST_JSON__' + _tjson.dumps(_tres))\n");

        let tmp = std::env::temp_dir().join(format!(
            "pys_test_{}_{}.py",
            std::process::id(),
            &hir.hashes.source_sha256[..10]
        ));
        std::fs::write(&tmp, &harness)?;
        let out = Command::new(&python_bin).arg(&tmp).output()?;
        let _ = std::fs::remove_file(&tmp);

        let stdout = String::from_utf8_lossy(&out.stdout);
        let mut parsed_any = false;
        for line in stdout.lines() {
            if let Some(payload) = line.strip_prefix("__PYS_TEST_JSON__") {
                if let Ok(entries) = serde_json::from_str::<Vec<serde_json::Value>>(payload) {
                    parsed_any = true;
                    for entry in entries {
                        let name = entry["name"].as_str().unwrap_or("").to_string();
                        let st = entry["status"].as_str().unwrap_or("failed").to_string();
                        let err = entry["error"].as_str().map(|s| s.to_string());
                        if st == "passed" {
                            passed += 1;
                        } else {
                            failed += 1;
                        }
                        results.push(TestCaseResult {
                            file: f.display().to_string(),
                            name,
                            status: st,
                            error: err,
                        });
                    }
                }
            }
        }
        if !parsed_any && !out.status.success() {
            failed += 1;
            results.push(TestCaseResult {
                file: f.display().to_string(),
                name: "<module>".to_string(),
                status: "failed".to_string(),
                error: Some(String::from_utf8_lossy(&out.stderr).trim().to_string()),
            });
        }
    }

    Ok(TestSuiteReport {
        status: if failed == 0 && type_errors.is_empty() {
            "ok".to_string()
        } else {
            "error".to_string()
        },
        passed,
        failed,
        type_errors,
        results,
    })
}

fn collect_test_files(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let p = entry.path();
            if p.is_dir() {
                let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
                if !matches!(name, "target" | ".venv" | "venv" | ".git" | "__pycache__") {
                    collect_test_files(&p, out);
                }
            } else if let Some(fname) = p.file_name().and_then(|n| n.to_str()) {
                if fname.starts_with("test_") && (fname.ends_with(".pys") || fname.ends_with(".py"))
                {
                    out.push(p);
                }
            }
        }
    }
}
