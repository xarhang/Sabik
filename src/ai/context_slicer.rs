use crate::frontend::compile_source;
use crate::ir::hir::HirModule;
use serde::{Deserialize, Serialize};
use std::path::Path;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SymbolSignature {
    pub name: String,
    pub kind: String,
    pub line: usize,
    pub signature: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CallerSite {
    pub file: String,
    pub caller: String,
    pub line: usize,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ContextSlice {
    pub file: String,
    pub target_symbol: Option<String>,
    pub target_line_range: Option<(usize, usize)>,
    pub target_source: String,
    pub dependency_signatures: Vec<SymbolSignature>,
    pub caller_blast_radius: Vec<CallerSite>,
    pub estimated_token_savings_pct: u8,
}

/// Extract a compact, token-efficient AST + type-signature context slice for AI coding agents.
/// Works identically on BOTH `.py` and `.pys` repositories!
pub fn slice_symbol_context(
    file: &Path,
    symbol: Option<&str>,
    source: &str,
    hir: &HirModule,
) -> ContextSlice {
    let mut dep_sigs = Vec::new();
    let mut callers = Vec::new();

    if let Some(sym_name) = symbol {
        if let Some(hf) = hir.get_function(sym_name) {
            let body_slice =
                &source[hf.start_byte.min(source.len())..hf.end_byte.min(source.len())];

            // Collect compact signatures ONLY of interfaces and functions referenced by `sym_name`
            for (iname, shape) in &hir.interfaces {
                if !shape.is_inline && body_slice.contains(iname) {
                    let fields: Vec<String> = shape
                        .fields
                        .iter()
                        .map(|f| format!("{}: {}", f.name, f.ty))
                        .collect();
                    dep_sigs.push(SymbolSignature {
                        name: iname.clone(),
                        kind: "interface".to_string(),
                        line: hir
                            .interface_spans
                            .iter()
                            .find(|s| s.name == *iname)
                            .map(|s| s.start_line)
                            .unwrap_or(1),
                        signature: format!("interface {} {{ {} }}", iname, fields.join(", ")),
                    });
                }
            }
            for callee in &hf.callees {
                if let Some(cf) = hir.get_function(callee) {
                    dep_sigs.push(SymbolSignature {
                        name: cf.name.clone(),
                        kind: "function".to_string(),
                        line: cf.start_line,
                        signature: format_fn_sig(cf),
                    });
                }
            }

            // Local file callers
            for cs in &hir.call_sites {
                if cs.callee == sym_name {
                    callers.push(CallerSite {
                        file: file.display().to_string(),
                        caller: cs.caller.clone(),
                        line: cs.line,
                    });
                }
            }

            // Sibling `.pys` / `.py` file callers in same directory (blast radius)
            if let Some(parent) = file.parent() {
                if let Ok(entries) = std::fs::read_dir(parent) {
                    for entry in entries.flatten() {
                        let p = entry.path();
                        if p == file || !p.is_file() {
                            continue;
                        }
                        let is_py = p
                            .extension()
                            .and_then(|e| e.to_str())
                            .is_some_and(|e| e == "pys" || e == "py");
                        if !is_py {
                            continue;
                        }
                        if let Ok(sib_src) = std::fs::read_to_string(&p) {
                            if !sib_src.contains(sym_name) {
                                continue;
                            }
                            let sib = compile_source(&p, &sib_src, false);
                            if let Some(shir) = sib.hir {
                                for cs in &shir.call_sites {
                                    if cs.callee == sym_name {
                                        callers.push(CallerSite {
                                            file: p.display().to_string(),
                                            caller: cs.caller.clone(),
                                            line: cs.line,
                                        });
                                    }
                                }
                            }
                        }
                    }
                }
            }

            let saved = if source.is_empty() {
                0
            } else {
                let ratio = 100usize.saturating_sub((body_slice.len() * 100) / source.len().max(1));
                ratio.min(95) as u8
            };

            return ContextSlice {
                file: file.display().to_string(),
                target_symbol: Some(sym_name.to_string()),
                target_line_range: Some((hf.start_line, hf.end_line)),
                target_source: body_slice.to_string(),
                dependency_signatures: dep_sigs,
                caller_blast_radius: callers,
                estimated_token_savings_pct: saved,
            };
        }
    }

    // File-level outline mode (signatures ONLY, zero function bodies!)
    let mut outline = String::new();
    for (iname, shape) in &hir.interfaces {
        if !shape.is_inline {
            let fields: Vec<String> = shape
                .fields
                .iter()
                .map(|f| format!("{}: {}", f.name, f.ty))
                .collect();
            let sig = format!("interface {} {{ {} }}", iname, fields.join(", "));
            outline.push_str(&sig);
            outline.push('\n');
            dep_sigs.push(SymbolSignature {
                name: iname.clone(),
                kind: "interface".to_string(),
                line: 1,
                signature: sig,
            });
        }
    }
    for hf in &hir.functions {
        let sig = format_fn_sig(hf);
        outline.push_str(&format!("L{}-{}: {}\n", hf.start_line, hf.end_line, sig));
        dep_sigs.push(SymbolSignature {
            name: hf.name.clone(),
            kind: "function".to_string(),
            line: hf.start_line,
            signature: sig,
        });
    }

    let saved = if source.is_empty() {
        0
    } else {
        100usize
            .saturating_sub((outline.len() * 100) / source.len().max(1))
            .min(95) as u8
    };

    ContextSlice {
        file: file.display().to_string(),
        target_symbol: symbol.map(|s| s.to_string()),
        target_line_range: None,
        target_source: outline,
        dependency_signatures: dep_sigs,
        caller_blast_radius: callers,
        estimated_token_savings_pct: saved,
    }
}

fn format_fn_sig(hf: &crate::ir::hir::HirFunction) -> String {
    let params: Vec<String> = hf
        .sig
        .params
        .iter()
        .map(|p| format!("{}: {}", p.name, p.ty))
        .collect();
    format!(
        "def {}({}) -> {}",
        hf.name,
        params.join(", "),
        hf.sig.return_type
    )
}
