use crate::diagnostics::{Diagnostic, ErrorCode};
use crate::frontend::types::PysType;
use crate::ir::effects::EffectReport;
use crate::ir::hir::HirModule;
use crate::project::cache_db::sha256_hex;
use crate::source_map::SourceMap;
use ruff_python_ast::{Expr, ModModule, Operator, Stmt};
use ruff_text_size::Ranged;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeSet, HashMap};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ExecTier {
    NativeSimdNogil,
    NativeScalar,
    PythonZeroCost,
    PythonFallback,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FallbackReason {
    pub line: usize,
    pub reason: String,
    pub hint: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct FunctionRegionInfo {
    pub name: String,
    pub line: usize,
    pub tier: ExecTier,
    pub region_sha256: String,
    pub effects: Vec<String>,
    pub marshaling_warnings: Vec<String>,
    pub fallback: Option<FallbackReason>,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct RegionAnalysis {
    pub functions: Vec<FunctionRegionInfo>,
}

/// Analyze `HirModule` functions for:
/// 1. Native C++20 eligibility (loop-gated to beat the measured 939ns `ctypes` FFI floor),
/// 2. Boxed `list[int]` / `list[float]` marshaling cost warnings recommending `i64_array`/`f64_array`,
/// 3. Compile-time `par_range` parallel race & float-determinism verification (`E012 ParallelSafetyError`).
pub fn analyze_hir_regions(
    hir: &HirModule,
    module: &ModModule,
    effects: &EffectReport,
    original_source: &str,
) -> (RegionAnalysis, Vec<Diagnostic>) {
    let sm = SourceMap::from_source(original_source);
    let mut analysis = RegionAnalysis::default();
    let mut diags = Vec::new();

    for hf in &hir.functions {
        let fn_effects = effects
            .functions
            .get(&hf.name)
            .map(|e| e.effective_labels())
            .unwrap_or_else(|| vec!["pure".to_string()]);
        let is_pure = fn_effects.len() == 1 && fn_effects[0] == "pure";

        let ast_fn = module.body.iter().find_map(|s| match s {
            Stmt::FunctionDef(f) if f.name.as_str() == hf.name => Some(f),
            _ => None,
        });

        // Verify `par_range` parallel safety (`E012`)
        if let Some(f) = ast_fn {
            if hf.has_par_range {
                verify_par_range_in_stmts(
                    &f.body,
                    &hf.name,
                    hf.is_fast_math,
                    &hf.sig.params,
                    original_source,
                    &sm,
                    &mut diags,
                );
            }
        }

        // Check parameter and return types for native C++20 compatibility
        let mut marshaling_warnings = Vec::new();
        let mut non_native_param: Option<(String, String)> = None;
        let mut uses_buffer_or_struct = false;

        for p in &hf.sig.params {
            match &p.ty {
                PysType::Int | PysType::Float | PysType::Bool | PysType::Str => {}
                PysType::I64Array | PysType::F64Array => {
                    uses_buffer_or_struct = true;
                }
                PysType::Object(shape) if shape.is_all_native_scalars() => {
                    uses_buffer_or_struct = true;
                }
                PysType::List(inner) if matches!(inner.as_ref(), PysType::Object(sh) if sh.is_all_native_scalars()) =>
                {
                    uses_buffer_or_struct = true;
                }
                PysType::List(inner) if matches!(**inner, PysType::Int | PysType::Float) => {
                    let rec = if matches!(**inner, PysType::Float) {
                        "f64_array"
                    } else {
                        "i64_array"
                    };
                    marshaling_warnings.push(format!(
                        "Parameter '{}' has boxed Python type '{}'; converting boxed list pays O(N) unbox cost (~165ms/5M items). Use '{}' or memoryview for O(1) zero-copy C++20 handoff.",
                        p.name, p.ty, rec
                    ));
                    uses_buffer_or_struct = true;
                }
                other => {
                    non_native_param = Some((p.name.clone(), other.to_string()));
                }
            }
        }

        let ret_native = matches!(
            hf.sig.return_type,
            PysType::Int | PysType::Float | PysType::Bool | PysType::NoneType
        ) || matches!(&hf.sig.return_type, PysType::Object(s) if s.is_all_native_scalars());

        // Per-subgraph independent hash so editing `main()` never recompiles untouched kernels
        let body_slice = &original_source
            [hf.start_byte.min(original_source.len())..hf.end_byte.min(original_source.len())];
        let region_sha256 = sha256_hex(body_slice.as_bytes())[..16].to_string();

        let (tier, fallback) = if !is_pure {
            (
                ExecTier::PythonFallback,
                Some(FallbackReason {
                    line: hf.start_line,
                    reason: format!("Non-pure side effects: [{}]", fn_effects.join(", ")),
                    hint: "Extract pure compute loop into a @pure helper function to unlock C++20 SIMD.".to_string(),
                }),
            )
        } else if let Some((pname, pty)) = non_native_param {
            (
                ExecTier::PythonFallback,
                Some(FallbackReason {
                    line: hf.start_line,
                    reason: format!("Parameter '{}' has dynamic/non-native type '{}'", pname, pty),
                    hint: "Annotate with int/float/bool/str, i64_array/f64_array, or a scalar interface.".to_string(),
                }),
            )
        } else if !ret_native {
            (
                ExecTier::PythonFallback,
                Some(FallbackReason {
                    line: hf.start_line,
                    reason: format!(
                        "Return type '{}' is not native-unboxable",
                        hf.sig.return_type
                    ),
                    hint: "Return int/float/bool/None or a scalar interface for C++20 lowering."
                        .to_string(),
                }),
            )
        } else if !hf.has_loop {
            // Measured floor: ctypes FFI = 939ns vs Python call = 127ns -> keep loop-free scalar glue in zero-cost Python!
            (ExecTier::PythonZeroCost, None)
        } else if hf.has_par_range || uses_buffer_or_struct {
            (ExecTier::NativeSimdNogil, None)
        } else {
            (ExecTier::NativeScalar, None)
        };

        analysis.functions.push(FunctionRegionInfo {
            name: hf.name.clone(),
            line: hf.start_line,
            tier,
            region_sha256,
            effects: fn_effects,
            marshaling_warnings,
            fallback,
        });
    }

    (analysis, diags)
}

fn verify_par_range_in_stmts(
    stmts: &[Stmt],
    fn_name: &str,
    is_fast_math: bool,
    params: &[crate::frontend::types::ParamSig],
    source: &str,
    sm: &SourceMap,
    diags: &mut Vec<Diagnostic>,
) {
    let mut outer_floats: BTreeSet<String> = params
        .iter()
        .filter(|p| p.ty == PysType::Float)
        .map(|p| p.name.clone())
        .collect();

    for stmt in stmts {
        match stmt {
            Stmt::AnnAssign(aa) => {
                if let Expr::Name(n) = aa.target.as_ref() {
                    if matches!(aa.annotation.as_ref(), Expr::Name(t) if t.id.as_str() == "float") {
                        outer_floats.insert(n.id.to_string());
                    }
                }
            }
            Stmt::Assign(a) => {
                if matches!(a.value.as_ref(), Expr::NumberLiteral(nl) if matches!(nl.value, ruff_python_ast::Number::Float(_)))
                {
                    for target in &a.targets {
                        if let Expr::Name(n) = target {
                            outer_floats.insert(n.id.to_string());
                        }
                    }
                }
            }
            Stmt::For(f) => {
                let is_par = match f.iter.as_ref() {
                    Expr::Call(c) => {
                        matches!(c.func.as_ref(), Expr::Name(n) if n.id.as_str() == "par_range")
                    }
                    _ => false,
                };
                if is_par {
                    let induction = match f.target.as_ref() {
                        Expr::Name(n) => Some(n.id.as_str()),
                        _ => None,
                    };
                    let mut locals: BTreeSet<String> = BTreeSet::new();
                    if let Some(ind) = induction {
                        locals.insert(ind.to_string());
                    }
                    let mut inner_ranges: HashMap<String, String> = HashMap::new();
                    check_par_body(
                        &f.body,
                        induction,
                        fn_name,
                        is_fast_math,
                        &outer_floats,
                        &mut locals,
                        &mut inner_ranges,
                        source,
                        sm,
                        diags,
                    );
                } else {
                    verify_par_range_in_stmts(
                        &f.body,
                        fn_name,
                        is_fast_math,
                        params,
                        source,
                        sm,
                        diags,
                    );
                }
            }
            _ => {}
        }
    }
}

fn is_disjoint_2d_index(slice: &Expr, ind: &str, inner_ranges: &HashMap<String, String>) -> bool {
    let Expr::BinOp(bo) = slice else {
        return false;
    };
    if bo.op != Operator::Add {
        return false;
    }
    let check_pair = |mul_expr: &Expr, j_expr: &Expr| -> bool {
        let Expr::Name(jn) = j_expr else {
            return false;
        };
        let Some(bound) = inner_ranges.get(jn.id.as_str()) else {
            return false;
        };
        let Expr::BinOp(mbo) = mul_expr else {
            return false;
        };
        if mbo.op != Operator::Mult {
            return false;
        }
        matches!(
            (mbo.left.as_ref(), mbo.right.as_ref()),
            (Expr::Name(a), Expr::Name(b))
                if (a.id.as_str() == ind && b.id.as_str() == bound.as_str())
                    || (b.id.as_str() == ind && a.id.as_str() == bound.as_str())
        )
    };
    check_pair(&bo.left, &bo.right) || check_pair(&bo.right, &bo.left)
}

#[allow(clippy::too_many_arguments)]
fn check_par_body(
    body: &[Stmt],
    induction: Option<&str>,
    fn_name: &str,
    is_fast_math: bool,
    outer_floats: &BTreeSet<String>,
    locals: &mut BTreeSet<String>,
    inner_ranges: &mut HashMap<String, String>,
    source: &str,
    sm: &SourceMap,
    diags: &mut Vec<Diagnostic>,
) {
    for stmt in body {
        match stmt {
            Stmt::Assign(a) => {
                for target in &a.targets {
                    match target {
                        Expr::Name(n) => {
                            locals.insert(n.id.to_string());
                        }
                        Expr::Subscript(s) => {
                            // Allow `out[i] = ...` (1D) or `out[i * cols + j] = ...` (2D row-disjoint)
                            let safe_idx = match induction {
                                Some(ind) => match s.slice.as_ref() {
                                    Expr::Name(idx) => idx.id.as_str() == ind,
                                    other => is_disjoint_2d_index(other, ind, inner_ranges),
                                },
                                None => false,
                            };
                            if !safe_idx {
                                let pos = sm.byte_to_pos(source, usize::from(s.range().start()));
                                diags.push(Diagnostic::error(
                                    pos.line,
                                    pos.column,
                                    ErrorCode::E012,
                                    format!(
                                        "Parallel safety error in '{}': indexed write inside par_range must use induction variable '{}' directly (or `{} * cols + j`) to avoid data races",
                                        fn_name,
                                        induction.unwrap_or("i"),
                                        induction.unwrap_or("i")
                                    ),
                                    Some("Write only to `arr[i]`, `arr[i * cols + j]`, or replace `par_range` with `range`".to_string()),
                                ));
                            }
                        }
                        _ => {}
                    }
                }
            }
            Stmt::AugAssign(aa) => {
                if let Expr::Name(n) = aa.target.as_ref() {
                    if !locals.contains(n.id.as_str()) {
                        // Outer variable reduction: only associative `+=` on non-float (unless @fast_math) is allowed
                        let is_float_var = outer_floats.contains(n.id.as_str());
                        if aa.op != Operator::Add {
                            let pos = sm.byte_to_pos(source, usize::from(aa.range().start()));
                            diags.push(Diagnostic::error(
                                pos.line,
                                pos.column,
                                ErrorCode::E012,
                                format!(
                                    "Parallel safety error in '{}': non-associative mutation on outer variable '{}' inside par_range",
                                    fn_name, n.id
                                ),
                                Some("Use `+=` reduction or replace `par_range` with `range`".to_string()),
                            ));
                        } else if is_float_var && !is_fast_math {
                            let pos = sm.byte_to_pos(source, usize::from(aa.range().start()));
                            diags.push(Diagnostic::error(
                                pos.line,
                                pos.column,
                                ErrorCode::E012,
                                format!(
                                    "Parallel safety error in '{}': floating-point reduction on '{}' inside par_range is non-deterministic without @fast_math",
                                    fn_name, n.id
                                ),
                                Some("Add `@fast_math` decorator to permit parallel float reduction, or use `range`".to_string()),
                            ));
                        }
                    }
                }
            }
            Stmt::AnnAssign(aa) => {
                if let Expr::Name(n) = aa.target.as_ref() {
                    locals.insert(n.id.to_string());
                }
            }
            Stmt::For(f) => {
                let mut added_inner: Option<String> = None;
                if let Expr::Name(n) = f.target.as_ref() {
                    let jname = n.id.to_string();
                    locals.insert(jname.clone());
                    if let Expr::Call(c) = f.iter.as_ref() {
                        if matches!(c.func.as_ref(), Expr::Name(rn) if rn.id.as_str() == "range")
                            && c.arguments.args.len() == 1
                        {
                            if let Expr::Name(bound_n) = &c.arguments.args[0] {
                                inner_ranges.insert(jname.clone(), bound_n.id.to_string());
                                added_inner = Some(jname);
                            }
                        }
                    }
                }
                check_par_body(
                    &f.body,
                    induction,
                    fn_name,
                    is_fast_math,
                    outer_floats,
                    locals,
                    inner_ranges,
                    source,
                    sm,
                    diags,
                );
                if let Some(jname) = added_inner {
                    inner_ranges.remove(&jname);
                }
            }
            Stmt::If(if_s) => {
                check_par_body(
                    &if_s.body,
                    induction,
                    fn_name,
                    is_fast_math,
                    outer_floats,
                    locals,
                    inner_ranges,
                    source,
                    sm,
                    diags,
                );
                for clause in &if_s.elif_else_clauses {
                    check_par_body(
                        &clause.body,
                        induction,
                        fn_name,
                        is_fast_math,
                        outer_floats,
                        locals,
                        inner_ranges,
                        source,
                        sm,
                        diags,
                    );
                }
            }
            Stmt::Expr(e) => {
                // Disallow mutating list methods like `.append(...)` on shared containers inside par_range
                if let Expr::Call(c) = e.value.as_ref() {
                    if let Expr::Attribute(attr) = c.func.as_ref() {
                        if matches!(
                            attr.attr.as_str(),
                            "append" | "extend" | "pop" | "clear" | "insert"
                        ) {
                            let pos = sm.byte_to_pos(source, usize::from(c.range().start()));
                            diags.push(Diagnostic::error(
                                pos.line,
                                pos.column,
                                ErrorCode::E012,
                                format!(
                                    "Parallel safety error in '{}': mutating method '.{}()' inside par_range causes data races",
                                    fn_name, attr.attr
                                ),
                                Some("Pre-allocate an output array and assign `out[i] = ...`, or use `range`".to_string()),
                            ));
                        }
                    }
                }
            }
            _ => {}
        }
    }
}
