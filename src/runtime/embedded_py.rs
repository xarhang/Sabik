use crate::backend_py::transformer::emit_runtime_python;
use crate::codegen::bridge::build_native_bridge;
use crate::codegen::compiler::compile_or_load_region;
use crate::codegen::cpp_gen::generate_cpp_regions;
use crate::diagnostics::{CheckReport, Severity};
use crate::frontend::compile_source;
use crate::project::config::discover_project;
use crate::runtime::executor::ExecOutput;
use crate::runtime::native_stdlib::pys_native;
use anyhow::{Context, Result};
use pyo3::prelude::*;
use pyo3::types::PyDict;
use std::ffi::CString;
use std::path::Path;
use std::sync::Once;

static INIT_INITTAB: Once = Once::new();

pub fn ensure_embedded_python_ready() {
    INIT_INITTAB.call_once(|| {
        pyo3::append_to_inittab!(pys_native);
    });
}

const PYS_META_PATH_HOOK: &str = r#"
import sys as _sys, os as _os, importlib.abc as _abc, importlib.machinery as _mach, pys_native as _pn

class _PysLoader(_abc.Loader):
    def __init__(self, path):
        self.path = path
    def create_module(self, spec):
        return None
    def exec_module(self, module):
        py_src = _pn.compile_pys_module(self.path)
        code = compile(py_src, self.path, "exec")
        exec(code, module.__dict__)

class _PysFinder(_abc.MetaPathFinder):
    def find_spec(self, fullname, path, target=None):
        search_dirs = list(path) if path else list(_sys.path)
        rel = fullname.replace(".", _os.sep)
        for d in search_dirs:
            if not d:
                d = "."
            cand = _os.path.join(d, rel + ".pys")
            if _os.path.isfile(cand):
                return _mach.ModuleSpec(fullname, _PysLoader(cand), origin=cand)
        return None

if not any(type(f).__name__ == "_PysFinder" for f in _sys.meta_path):
    _sys.meta_path.insert(0, _PysFinder())
"#;

/// Execute a `.pys` or `.py` file IN-PROCESS via embedded `PyO3 0.30.1` (zero subprocess spawns!)
/// with `pys_native` Rust stdlib shims, multi-file `.pys` `sys.meta_path` import hook,
/// and Phase 2 compiled C++20 `.so` hot-loop bindings!
pub fn execute_embedded(file: &Path, force_strict: bool) -> Result<ExecOutput> {
    let source = std::fs::read_to_string(file)
        .with_context(|| format!("Failed to read '{}'", file.display()))?;
    let compiled = compile_source(file, &source, force_strict);

    if compiled
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        let rep = CheckReport::new(file.display().to_string(), compiled.diagnostics);
        return Ok(ExecOutput {
            exit_code: 1,
            stdout: String::new(),
            stderr: rep.format_human(Some(&source)),
        });
    }

    let (_, cfg) = discover_project(file);
    let hir = compiled.hir.expect("HIR exists");
    let analysis = compiled.analysis.unwrap_or_default();
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);

    let regions = generate_cpp_regions(&hir, &analysis, &source, &compiled.lowered_parse_source);
    let mut compiled_pairs = Vec::new();
    for region in &regions {
        if let Ok(Some(artifact)) = compile_or_load_region(region, cfg.target_cpu) {
            compiled_pairs.push((region.spec.clone(), artifact));
        }
    }
    let bridge = build_native_bridge(&file.display().to_string(), &compiled_pairs);

    let final_py = if !bridge.post_def_bindings.is_empty() {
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
        let mut insertions: Vec<(usize, String)> = Vec::new();
        for (py_name, bind_stmt) in &bridge.post_def_bindings {
            if let Some(hf) = hir.get_function(py_name) {
                let idx = (header_offset + hf.end_line).min(lines.len());
                insertions.push((idx, bind_stmt.clone()));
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

    ensure_embedded_python_ready();

    let parent_dir = file
        .parent()
        .unwrap_or_else(|| Path::new("."))
        .display()
        .to_string();

    let result = Python::attach(|py| -> PyResult<ExecOutput> {
        // Install `.pys` import hook and add parent_dir to sys.path
        let hook_cstr = CString::new(PYS_META_PATH_HOOK).unwrap();
        py.run(&hook_cstr, None, None)?;

        let sys = py.import("sys")?;
        let sys_path = sys.getattr("path")?;
        sys_path.call_method1("insert", (0, &parent_dir))?;

        // Capture stdout & stderr in-process
        let io_mod = py.import("io")?;
        let out_buf = io_mod.call_method0("StringIO")?;
        let err_buf = io_mod.call_method0("StringIO")?;
        let old_out = sys.getattr("stdout")?;
        let old_err = sys.getattr("stderr")?;
        sys.setattr("stdout", &out_buf)?;
        sys.setattr("stderr", &err_buf)?;

        let globals = PyDict::new(py);
        globals.set_item("__name__", "__main__")?;
        globals.set_item("__file__", file.display().to_string())?;

        let code_cstr =
            CString::new(final_py.as_str()).unwrap_or_else(|_| CString::new("").unwrap());
        let run_res = py.run(&code_cstr, Some(&globals), Some(&globals));

        let stdout: String = out_buf.call_method0("getvalue")?.extract()?;
        let mut stderr: String = err_buf.call_method0("getvalue")?.extract()?;

        // Restore stdout & stderr cleanly
        sys.setattr("stdout", old_out)?;
        sys.setattr("stderr", old_err)?;

        match run_res {
            Ok(()) => Ok(ExecOutput {
                exit_code: 0,
                stdout,
                stderr,
            }),
            Err(e) => {
                stderr.push_str(&format!("{e}\n"));
                Ok(ExecOutput {
                    exit_code: 1,
                    stdout,
                    stderr,
                })
            }
        }
    })
    .map_err(|e| anyhow::anyhow!("Embedded Python error: {e}"))?;

    Ok(result)
}
