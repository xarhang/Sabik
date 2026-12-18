use crate::backend_py::transformer::emit_runtime_python;
use crate::ir::hir::HirModule;

#[derive(Debug, Clone)]
pub struct EmittedPythonPackage {
    pub py_source: String,
    pub pyi_stub: String,
}

/// Emit clean, zero-`pys`-dependency standard `.py` + `.pyi` files for PyPI library publishing (`pys emit-py`).
pub fn emit_distributable_py_and_pyi(
    hir: &HirModule,
    original_source: &str,
    lowered_parse_source: &str,
) -> EmittedPythonPackage {
    let transformed = emit_runtime_python(hir, original_source, lowered_parse_source);

    let mut pyi = String::new();
    pyi.push_str("from __future__ import annotations\n");
    pyi.push_str("from array import array\n");
    pyi.push_str("from typing import Any, Callable, Optional, TypedDict, Union\n\n");

    for shape in hir.interfaces.values() {
        pyi.push_str(&format!("class {}(TypedDict, total=False):\n", shape.name));
        if shape.fields.is_empty() {
            pyi.push_str("    ...\n");
        } else {
            for f in &shape.fields {
                pyi.push_str(&format!(
                    "    {}: {}\n",
                    f.name,
                    f.ty.canonical_python_annotation()
                ));
            }
        }
        pyi.push('\n');
    }

    for hf in &hir.functions {
        let params: Vec<String> = hf
            .sig
            .params
            .iter()
            .map(|p| {
                let ann = p.ty.canonical_python_annotation();
                if p.has_default {
                    format!("{}: {} = ...", p.name, ann)
                } else {
                    format!("{}: {}", p.name, ann)
                }
            })
            .collect();
        pyi.push_str(&format!(
            "def {}({}) -> {}: ...\n",
            hf.name,
            params.join(", "),
            hf.sig.return_type.canonical_python_annotation()
        ));
    }

    EmittedPythonPackage {
        py_source: transformed.python_source,
        pyi_stub: pyi,
    }
}
