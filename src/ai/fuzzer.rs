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
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);

    let mut script = transformed.python_source;
    script.push_str("\nimport json as _fjson\n_fuzz_fails = []\n_fuzz_cases = 0\n");

    let mut functions_fuzzed = 0usize;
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

    Ok(FuzzReport {
        file: file.display().to_string(),
        functions_fuzzed,
        cases_executed,
        failures,
    })
}
