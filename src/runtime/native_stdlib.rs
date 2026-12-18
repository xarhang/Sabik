use crate::backend_py::transformer::emit_runtime_python;
use crate::codegen::bridge::{build_native_bridge, merge_native_bridge_into_python};
use crate::codegen::compiler::compile_or_load_region;
use crate::codegen::cpp_gen::generate_cpp_regions;
use crate::diagnostics::Severity;
use crate::frontend::compile_source;
use crate::project::cache_db::sha256_hex;
use crate::project::config::discover_project;
use pyo3::exceptions::{PyRuntimeError, PyValueError};
use pyo3::prelude::*;
use pyo3::types::{PyBool, PyDict, PyFloat, PyInt, PyList, PyNone, PyString};
use std::path::Path;

fn serde_to_py<'py>(py: Python<'py>, v: &serde_json::Value) -> PyResult<Bound<'py, PyAny>> {
    match v {
        serde_json::Value::Null => Ok(PyNone::get(py).to_owned().into_any()),
        serde_json::Value::Bool(b) => Ok(PyBool::new(py, *b).to_owned().into_any()),
        serde_json::Value::Number(n) => {
            if let Some(i) = n.as_i64() {
                Ok(PyInt::new(py, i).into_any())
            } else if let Some(u) = n.as_u64() {
                Ok(PyInt::new(py, u).into_any())
            } else if let Some(f) = n.as_f64() {
                Ok(PyFloat::new(py, f).into_any())
            } else {
                Ok(PyNone::get(py).to_owned().into_any())
            }
        }
        serde_json::Value::String(s) => Ok(PyString::new(py, s).into_any()),
        serde_json::Value::Array(arr) => {
            let list = PyList::empty(py);
            for item in arr {
                list.append(serde_to_py(py, item)?)?;
            }
            Ok(list.into_any())
        }
        serde_json::Value::Object(map) => {
            let dict = PyDict::new(py);
            for (k, val) in map {
                dict.set_item(k, serde_to_py(py, val)?)?;
            }
            Ok(dict.into_any())
        }
    }
}

/// Rust-accelerated SHA-256 hex digest (`pys_native.sha256_hex`).
#[pyfunction]
fn sha256_hex_py(data: &str) -> String {
    sha256_hex(data.as_bytes())
}

/// Rust-accelerated JSON parser (`serde_json`) returning native Python objects.
#[pyfunction]
fn json_loads<'py>(py: Python<'py>, raw: &str) -> PyResult<Bound<'py, PyAny>> {
    let val: serde_json::Value = serde_json::from_str(raw)
        .map_err(|e| PyValueError::new_err(format!("JSON decode error: {e}")))?;
    serde_to_py(py, &val)
}

/// Rust-accelerated UTF-8 file read (`std::fs::read_to_string`).
#[pyfunction]
fn read_text(path: &str) -> PyResult<String> {
    std::fs::read_to_string(path).map_err(|e| PyRuntimeError::new_err(e.to_string()))
}

/// Compile a sibling `.pys` module on demand for the `sys.meta_path` import hook.
#[pyfunction]
fn compile_pys_module(path: &str) -> PyResult<String> {
    let p = Path::new(path);
    let source = std::fs::read_to_string(p)
        .map_err(|e| PyRuntimeError::new_err(format!("Cannot read '{}': {e}", path)))?;
    let compiled = compile_source(p, &source, false);
    if compiled
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        let msgs: Vec<String> = compiled
            .diagnostics
            .iter()
            .map(|d| format!("{}:{}: {} {}", d.line, d.column, d.code.as_str(), d.message))
            .collect();
        return Err(PyRuntimeError::new_err(format!(
            "PyStrict compile error in '{}':\n{}",
            path,
            msgs.join("\n")
        )));
    }
    let (_, cfg) = discover_project(p);
    let hir = compiled
        .hir
        .ok_or_else(|| PyRuntimeError::new_err("Missing HIR"))?;
    let analysis = compiled.analysis.unwrap_or_default();
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);

    let regions = generate_cpp_regions(&hir, &analysis, &source, &compiled.lowered_parse_source);
    let mut compiled_pairs = Vec::new();
    for region in &regions {
        if let Ok(Some(artifact)) = compile_or_load_region(region, cfg.target_cpu) {
            compiled_pairs.push((region.spec.clone(), artifact));
        }
    }
    let bridge = build_native_bridge(path, &compiled_pairs);
    let (final_py, _) = merge_native_bridge_into_python(&hir, &transformed, &bridge);
    Ok(final_py)
}

#[pymodule]
pub fn pys_native(m: &Bound<'_, PyModule>) -> PyResult<()> {
    m.add_function(wrap_pyfunction!(sha256_hex_py, m)?)?;
    m.add_function(wrap_pyfunction!(json_loads, m)?)?;
    m.add_function(wrap_pyfunction!(read_text, m)?)?;
    m.add_function(wrap_pyfunction!(compile_pys_module, m)?)?;
    Ok(())
}
