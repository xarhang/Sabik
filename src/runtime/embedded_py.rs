#[cfg(feature = "embedded")]
mod inner {
    use crate::backend_py::transformer::emit_runtime_python;
    use crate::codegen::bridge::{build_native_bridge, merge_native_bridge_into_python};
    use crate::codegen::compiler::compile_regions_parallel;
    use crate::codegen::cpp_gen::generate_cpp_regions;
    use crate::diagnostics::{CheckReport, Severity};
    use crate::frontend::compile_source;
    use crate::project::config::discover_project;
    use crate::runtime::executor::{remap_traceback, ExecOutput};
    use crate::runtime::native_stdlib::pys_native;
    use anyhow::{Context, Result};
    use pyo3::prelude::*;
    use pyo3::types::PyDict;
    use std::ffi::CString;
    use std::path::Path;
    use std::sync::{Mutex, Once};

    static INIT_INITTAB: Once = Once::new();
    static EMBEDDED_STDIO_LOCK: Mutex<()> = Mutex::new(());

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

        let regions =
            generate_cpp_regions(&hir, &analysis, &source, &compiled.lowered_parse_source);
        let compiled_pairs = compile_regions_parallel(&regions, cfg.target_cpu);
        let bridge = build_native_bridge(&file.display().to_string(), &compiled_pairs);
        let (final_py, active_sm) = merge_native_bridge_into_python(&hir, &transformed, &bridge);

        ensure_embedded_python_ready();

        let file_str = file.display().to_string();
        let parent_dir = file
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .display()
            .to_string();

        let _guard = EMBEDDED_STDIO_LOCK
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let result = Python::attach(|py| -> PyResult<ExecOutput> {
            // Install `.pys` import hook and add parent_dir to sys.path (without duplicating)
            let hook_cstr = CString::new(PYS_META_PATH_HOOK).unwrap();
            py.run(&hook_cstr, None, None)?;

            let sys = py.import("sys")?;
            let sys_path = sys.getattr("path")?;
            let present: bool = sys_path.contains(&parent_dir)?;
            if !present {
                sys_path.call_method1("insert", (0, &parent_dir))?;
            }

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
            globals.set_item("__file__", &file_str)?;

            let builtins = py.import("builtins")?;
            let run_res = match builtins
                .call_method1("compile", (final_py.as_str(), file_str.as_str(), "exec"))
            {
                Ok(code_obj) => builtins
                    .call_method1("exec", (code_obj, &globals, &globals))
                    .map(|_| ()),
                Err(e) => Err(e),
            };

            // Always restore stdout & stderr before propagating or formatting results
            let _ = sys.setattr("stdout", &old_out);
            let _ = sys.setattr("stderr", &old_err);

            let stdout: String = out_buf.call_method0("getvalue")?.extract()?;
            let mut stderr: String = err_buf.call_method0("getvalue")?.extract()?;

            match run_res {
                Ok(()) => Ok(ExecOutput {
                    exit_code: 0,
                    stdout,
                    stderr,
                }),
                Err(e) => {
                    let formatted_tb = if let Ok(tb_mod) = py.import("traceback") {
                        if let Ok(lines_obj) = tb_mod.call_method1(
                            "format_exception",
                            (e.get_type(py), e.value(py), e.traceback(py)),
                        ) {
                            lines_obj
                                .extract::<Vec<String>>()
                                .map(|v| v.concat())
                                .unwrap_or_else(|_| format!("{e}\n"))
                        } else {
                            format!("{e}\n")
                        }
                    } else {
                        format!("{e}\n")
                    };
                    let remapped = remap_traceback(&formatted_tb, &file_str, &file_str, &active_sm);
                    stderr.push_str(&remapped);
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
}

#[cfg(feature = "embedded")]
pub use inner::{ensure_embedded_python_ready, execute_embedded};

#[cfg(not(feature = "embedded"))]
pub fn ensure_embedded_python_ready() {}

#[cfg(not(feature = "embedded"))]
pub fn execute_embedded(
    _file: &std::path::Path,
    _force_strict: bool,
) -> anyhow::Result<crate::runtime::executor::ExecOutput> {
    anyhow::bail!(
        "`--embedded` requires Sabik built with `--features embedded` (PyO3 linked to a specific libpython). \
         Run without `--embedded` instead — `sabik run <file>` already supports multi-file `.pys` imports and C++20 native loops on any Python 3.12+."
    )
}
