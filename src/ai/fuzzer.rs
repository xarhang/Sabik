use crate::backend_py::transformer::emit_runtime_python;
use crate::frontend::compile_source;
use crate::frontend::types::PysType;
use crate::project::config::{discover_project, resolve_python_interpreter};
use anyhow::Result;
use serde::{Deserialize, Serialize};
use std::path::Path;
use std::process::Command;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FuzzFailure {
    pub function: String,
    pub inputs: String,
    pub error: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FuzzReport {
    pub file: String,
    pub functions_fuzzed: usize,
    pub cases_executed: usize,
    pub failures: Vec<FuzzFailure>,
}

fn boundary_values_for_type(ty: &PysType) -> Vec<String> {
    match ty {
        PysType::Int => vec![
            "0".into(),
            "1".into(),
            "-1".into(),
            "42".into(),
            "1000000".into(),
            "-1000000".into(),
        ],
        PysType::Float => vec![
            "0.0".into(),
            "-0.0".into(),
            "1.0".into(),
            "-1.5".into(),
            "1e-9".into(),
            "1e9".into(),
        ],
        PysType::Bool => vec!["True".into(), "False".into()],
        PysType::Str => vec![
            "\"\"".into(),
            "\"a\"".into(),
            "\"ພາສາລາວ\"".into(),
            "\"hello\\nworld\"".into(),
        ],
        PysType::NoneType => vec!["None".into()],
        PysType::I64Array => vec!["i64_array([])".into(), "i64_array([0, -1, 7])".into()],
        PysType::F64Array => vec!["f64_array([])".into(), "f64_array([0.0, -1.5, 2.5])".into()],
        PysType::List(inner) => {
            let elem = boundary_values_for_type(inner)
                .into_iter()
                .next()
                .unwrap_or_else(|| "0".into());
            vec!["[]".into(), format!("[{elem}]")]
        }
        PysType::Union(ts) => {
            let mut vals = Vec::new();
            for t in ts {
                if let Some(v) = boundary_values_for_type(t).into_iter().next() {
                    vals.push(v);
                }
            }
            if vals.is_empty() {
                vals.push("None".into());
            }
            vals
        }
        PysType::Object(shape) => {
            let fields: Vec<String> = shape
                .fields
                .iter()
                .map(|f| {
                    let v = boundary_values_for_type(&f.ty)
                        .into_iter()
                        .next()
                        .unwrap_or_else(|| "None".into());
                    format!("{:?}: {}", f.name, v)
                })
                .collect();
            vec![format!("{{{}}}", fields.join(", "))]
        }
        PysType::Literal(vals) => {
            let mut out: Vec<String> = vals.iter().map(|v| v.python_repr()).collect();
            if out.is_empty() {
                out.push("None".into());
            }
            out
        }
        PysType::NewType(_, base) => boundary_values_for_type(base),
        PysType::VarTuple(inner) => {
            let elem = boundary_values_for_type(inner)
                .into_iter()
                .next()
                .unwrap_or_else(|| "0".into());
            vec![
                "()".into(),
                format!("({elem},)"),
                format!("({elem}, {elem})"),
            ]
        }
        _ => vec!["None".into()],
    }
}

/// Deterministic type-directed boundary fuzzer (`pys test --fuzz`):
/// Automatically bombards pure typed functions with edge-case vectors (`0`, `-1`, `""`, `None`, Lao UTF-8, empty arrays)
/// to catch unhandled crashes (`ZeroDivisionError`, `IndexError`, `TypeError`) that AI-written happy-path unit tests miss.
pub fn run_type_directed_fuzzer(file: &Path) -> Result<FuzzReport> {
    let source = std::fs::read_to_string(file)?;
    let compiled = compile_source(file, &source, false);
    let Some(hir) = compiled.hir else {
        return Ok(FuzzReport {
            file: file.display().to_string(),
            functions_fuzzed: 0,
            cases_executed: 0,
            failures: vec![FuzzFailure {
                function: "<module>".into(),
                inputs: String::new(),
                error: "File has syntax/compile errors".into(),
            }],
        });
    };
    let effects = compiled.effects.unwrap_or_default();
    let analysis = compiled.analysis.unwrap_or_default();
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);
    let regions = crate::codegen::cpp_gen::generate_cpp_regions(
        &hir,
        &analysis,
        &source,
        &compiled.lowered_parse_source,
    );
    let compiled_pairs = crate::codegen::compiler::compile_regions_parallel(
        &regions,
        crate::project::config::TargetCpu::Portable,
    );
    let bridge =
        crate::codegen::bridge::build_native_bridge(&file.display().to_string(), &compiled_pairs);
    let (native_py, _) =
        crate::codegen::bridge::merge_native_bridge_into_python(&hir, &transformed, &bridge);
    let native_fn_names: std::collections::BTreeSet<String> = compiled_pairs
        .iter()
        .map(|(s, _)| s.py_name.clone())
        .collect();

    let mut script = transformed.python_source.clone();
    script.push_str("\nimport json as _fjson, math as _fmath\n_fuzz_fails = []\n_fuzz_cases = 0\n");

    let mut functions_fuzzed = 0usize;
    let mut diff_checks = Vec::new();
    for hf in &hir.functions {
        if hf.name.starts_with('_') || hf.name.starts_with("test_") || hf.sig.params.is_empty() {
            continue;
        }
        let is_pure = effects
            .functions
            .get(&hf.name)
            .map(|e| e.is_pure())
            .unwrap_or(false);
        if !is_pure {
            continue;
        }
        functions_fuzzed += 1;
        let param_vecs: Vec<Vec<String>> = hf
            .sig
            .params
            .iter()
            .map(|p| boundary_values_for_type(&p.ty))
            .collect();
        let max_len = param_vecs.iter().map(|v| v.len()).max().unwrap_or(1);

        // Generate deterministic zipped + diagonal edge-case vectors (capped per function for <50ms speed)
        for idx in 0..max_len.min(12) {
            let args: Vec<String> = param_vecs
                .iter()
                .map(|v| v[idx % v.len()].clone())
                .collect();
            let args_str = args.join(", ");
            script.push_str(&format!(
                "_fuzz_cases += 1\ntry:\n    {fname}({args_str})\nexcept Exception as _fe:\n    _fuzz_fails.append({{\"function\": \"{fname}\", \"inputs\": {inputs:?}, \"error\": f\"{{type(_fe).__name__}}: {{_fe}}\"}})\n",
                fname = hf.name,
                args_str = args_str,
                inputs = args_str
            ));
            if native_fn_names.contains(&hf.name) {
                diff_checks.push((hf.name.clone(), args_str));
            }
        }
    }

    script.push_str(
        "print('__PYS_FUZZ__' + _fjson.dumps({'cases': _fuzz_cases, 'failures': _fuzz_fails}))\n",
    );

    let (project_root, _) = discover_project(file);
    let python_bin = resolve_python_interpreter(&project_root);
    let tmp = std::env::temp_dir().join(format!(
        "pys_fuzz_{}_{}.py",
        std::process::id(),
        &hir.hashes.source_sha256[..8]
    ));
    std::fs::write(&tmp, &script)?;
    let out = Command::new(&python_bin).arg(&tmp).output()?;
    let _ = std::fs::remove_file(&tmp);

    let stdout = String::from_utf8_lossy(&out.stdout);
    let mut cases_executed = 0usize;
    let mut failures = Vec::new();
    for line in stdout.lines() {
        if let Some(payload) = line.strip_prefix("__PYS_FUZZ__") {
            if let Ok(v) = serde_json::from_str::<serde_json::Value>(payload) {
                cases_executed = v["cases"].as_u64().unwrap_or(0) as usize;
                if let Some(arr) = v["failures"].as_array() {
                    for item in arr {
                        failures.push(FuzzFailure {
                            function: item["function"].as_str().unwrap_or("").to_string(),
                            inputs: item["inputs"].as_str().unwrap_or("").to_string(),
                            error: item["error"].as_str().unwrap_or("").to_string(),
                        });
                    }
                }
            }
        }
    }

    // Differential C++20 vs CPython parity check on native-compiled functions
    if !diff_checks.is_empty() {
        let mut diff_script = format!(
            "import json as _fjson, math as _fmath\n_py_ns = {{}}\nexec({:?}, _py_ns)\n_nat_ns = {{}}\nexec({:?}, _nat_ns)\n_diff_fails = []\ndef _eq(a, b):\n    if type(a) is float and type(b) is float and _fmath.isnan(a) and _fmath.isnan(b): return True\n    return a == b\n",
            transformed.python_source,
            native_py
        );
        for (fname, args_str) in &diff_checks {
            diff_script.push_str(&format!(
                "try:\n    _pr = _py_ns[{fname:?}]({args_str}); _pe = None\nexcept Exception as _e:\n    _pr = None; _pe = type(_e).__name__\ntry:\n    _nr = _nat_ns[{fname:?}]({args_str}); _ne = None\nexcept Exception as _e:\n    _nr = None; _ne = type(_e).__name__\nif _pe != _ne or (_pe is None and not _eq(_pr, _nr)):\n    _diff_fails.append({{\"function\": {fname:?}, \"inputs\": {args_str:?}, \"error\": f\"Differential mismatch: py=({{_pr!r}}, {{_pe}}) vs native=({{_nr!r}}, {{_ne}})\"}})\n"
            ));
        }
        diff_script.push_str("print('__PYS_DIFF__' + _fjson.dumps(_diff_fails))\n");
        let dtmp = std::env::temp_dir().join(format!(
            "pys_diff_fuzz_{}_{}.py",
            std::process::id(),
            &hir.hashes.source_sha256[..8]
        ));
        if std::fs::write(&dtmp, &diff_script).is_ok() {
            if let Ok(dout) = Command::new(&python_bin).arg(&dtmp).output() {
                for line in String::from_utf8_lossy(&dout.stdout).lines() {
                    if let Some(payload) = line.strip_prefix("__PYS_DIFF__") {
                        if let Ok(arr) = serde_json::from_str::<Vec<serde_json::Value>>(payload) {
                            for item in arr {
                                failures.push(FuzzFailure {
                                    function: item["function"].as_str().unwrap_or("").to_string(),
                                    inputs: item["inputs"].as_str().unwrap_or("").to_string(),
                                    error: item["error"].as_str().unwrap_or("").to_string(),
                                });
                            }
                        }
                    }
                }
            }
            let _ = std::fs::remove_file(&dtmp);
        }
    }

    Ok(FuzzReport {
        file: file.display().to_string(),
        functions_fuzzed,
        cases_executed,
        failures,
    })
}
