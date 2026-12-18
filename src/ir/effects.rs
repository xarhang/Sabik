use crate::diagnostics::{Diagnostic, ErrorCode};
use crate::ir::hir::HirModule;
use crate::source_map::SourceMap;
use ruff_python_ast::{Expr, ModModule, Stmt};
use ruff_text_size::Ranged;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EffectKind {
    Pure,
    FsRead,
    FsWrite,
    Net,
    Env,
    Subprocess,
    FfiCtypes,
    DynamicExec,
}

impl EffectKind {
    pub fn as_str(&self) -> &'static str {
        match self {
            EffectKind::Pure => "pure",
            EffectKind::FsRead => "fs_read",
            EffectKind::FsWrite => "fs_write",
            EffectKind::Net => "net",
            EffectKind::Env => "env",
            EffectKind::Subprocess => "subprocess",
            EffectKind::FfiCtypes => "ffi_ctypes",
            EffectKind::DynamicExec => "dynamic_exec",
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct FunctionEffects {
    pub direct: BTreeSet<EffectKind>,
    pub transitive: BTreeSet<EffectKind>,
    /// Maps each transitive effect to a human-readable source cause (e.g. `helper_a -> os.environ`).
    pub origins: BTreeMap<EffectKind, String>,
}

impl FunctionEffects {
    pub fn is_pure(&self) -> bool {
        self.transitive.is_empty()
            || (self.transitive.len() == 1 && self.transitive.contains(&EffectKind::Pure))
    }

    pub fn effective_labels(&self) -> Vec<String> {
        if self.is_pure() {
            vec!["pure".to_string()]
        } else {
            self.transitive
                .iter()
                .filter(|e| !matches!(e, EffectKind::Pure))
                .map(|e| e.as_str().to_string())
                .collect()
        }
    }
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
pub struct EffectReport {
    pub module_effects: BTreeSet<EffectKind>,
    pub functions: BTreeMap<String, FunctionEffects>,
}

/// Statically infer direct + transitive effects across the call graph,
/// and enforce `@pure` and `@allow(...)` capability contracts (`E011 CapabilityViolation`).
pub fn analyze_effects(
    hir: &HirModule,
    module: &ModModule,
    original_source: &str,
) -> (EffectReport, Vec<Diagnostic>) {
    let sm = SourceMap::from_source(original_source);
    let mut report = EffectReport::default();
    let mut diags = Vec::new();

    // Detect imported sensitive modules at module scope
    let mut imported_modules: BTreeSet<String> = BTreeSet::new();
    for imp in &hir.imports {
        imported_modules.insert(imp.module.clone());
        match imp.module.as_str() {
            "ctypes" | "_ctypes" | "cffi" => {
                report.module_effects.insert(EffectKind::FfiCtypes);
            }
            "subprocess" => {
                report.module_effects.insert(EffectKind::Subprocess);
            }
            "socket" | "urllib" | "urllib.request" | "http" | "http.client" | "requests"
            | "httpx" | "aiohttp" => {
                report.module_effects.insert(EffectKind::Net);
            }
            _ => {}
        }
    }

    // Step 1: Collect direct effects per function
    for stmt in &module.body {
        if let Stmt::FunctionDef(f) = stmt {
            let mut fe = FunctionEffects::default();
            scan_stmts_for_effects(&f.body, &mut fe.direct, &mut fe.origins);
            if fe.direct.is_empty() {
                fe.direct.insert(EffectKind::Pure);
            }
            fe.transitive = fe.direct.clone();
            report.functions.insert(f.name.to_string(), fe);
        }
    }

    // Step 2: Transitive fixed-point propagation over call graph
    let mut changed = true;
    while changed {
        changed = false;
        for hf in &hir.functions {
            let mut inherited: Vec<(EffectKind, String)> = Vec::new();
            for callee in &hf.callees {
                if let Some(callee_fx) = report.functions.get(callee) {
                    for &eff in &callee_fx.transitive {
                        if eff != EffectKind::Pure {
                            let origin = callee_fx
                                .origins
                                .get(&eff)
                                .cloned()
                                .unwrap_or_else(|| callee.clone());
                            inherited.push((eff, format!("{} -> {}", callee, origin)));
                        }
                    }
                }
            }
            if let Some(caller_fx) = report.functions.get_mut(&hf.name) {
                for (eff, origin) in inherited {
                    if caller_fx.transitive.insert(eff) {
                        caller_fx.transitive.remove(&EffectKind::Pure);
                        caller_fx.origins.entry(eff).or_insert(origin);
                        changed = true;
                    }
                }
            }
        }
    }

    for fx in report.functions.values() {
        for &eff in &fx.transitive {
            if eff != EffectKind::Pure {
                report.module_effects.insert(eff);
            }
        }
    }
    if report.module_effects.is_empty() {
        report.module_effects.insert(EffectKind::Pure);
    }

    // Step 3: Enforce `@pure` and `@allow(...)` compile-time contracts (`E011`)
    for hf in &hir.functions {
        let Some(fx) = report.functions.get(&hf.name) else {
            continue;
        };
        let pos = sm.byte_to_pos(original_source, hf.start_byte);

        if hf.is_pure_contract {
            for &eff in &fx.transitive {
                if eff != EffectKind::Pure {
                    let cause = fx
                        .origins
                        .get(&eff)
                        .cloned()
                        .unwrap_or_else(|| "side effect".to_string());
                    diags.push(Diagnostic::error(
                        pos.line,
                        pos.column,
                        ErrorCode::E011,
                        format!(
                            "Capability violation in @pure function '{}': disallowed effect '{}' via {}",
                            hf.name,
                            eff.as_str(),
                            cause
                        ),
                        Some(format!(
                            "Remove '{}' operation or replace @pure with @allow(\"{}\")",
                            eff.as_str(),
                            eff.as_str()
                        )),
                    ));
                }
            }
        } else if let Some(allowed) = &hf.allowed_effects {
            for &eff in &fx.transitive {
                if eff != EffectKind::Pure && !allowed.contains(eff.as_str()) {
                    let cause = fx
                        .origins
                        .get(&eff)
                        .cloned()
                        .unwrap_or_else(|| "side effect".to_string());
                    diags.push(Diagnostic::error(
                        pos.line,
                        pos.column,
                        ErrorCode::E011,
                        format!(
                            "Capability violation in '{}': effect '{}' (via {}) is not permitted by @allow(...)",
                            hf.name,
                            eff.as_str(),
                            cause
                        ),
                        Some(format!(
                            "Add \"{}\" to @allow(...) or remove the side-effecting call",
                            eff.as_str()
                        )),
                    ));
                }
            }
        }
    }

    (report, diags)
}

fn scan_stmts_for_effects(
    stmts: &[Stmt],
    out: &mut BTreeSet<EffectKind>,
    origins: &mut BTreeMap<EffectKind, String>,
) {
    for stmt in stmts {
        match stmt {
            Stmt::Expr(e) => scan_expr(&e.value, out, origins),
            Stmt::Assign(a) => scan_expr(&a.value, out, origins),
            Stmt::AnnAssign(a) => {
                if let Some(v) = &a.value {
                    scan_expr(v, out, origins);
                }
            }
            Stmt::AugAssign(a) => scan_expr(&a.value, out, origins),
            Stmt::Return(r) => {
                if let Some(v) = &r.value {
                    scan_expr(v, out, origins);
                }
            }
            Stmt::If(i) => {
                scan_expr(&i.test, out, origins);
                scan_stmts_for_effects(&i.body, out, origins);
                for clause in &i.elif_else_clauses {
                    if let Some(t) = &clause.test {
                        scan_expr(t, out, origins);
                    }
                    scan_stmts_for_effects(&clause.body, out, origins);
                }
            }
            Stmt::For(f) => {
                scan_expr(&f.iter, out, origins);
                scan_stmts_for_effects(&f.body, out, origins);
                scan_stmts_for_effects(&f.orelse, out, origins);
            }
            Stmt::While(w) => {
                scan_expr(&w.test, out, origins);
                scan_stmts_for_effects(&w.body, out, origins);
                scan_stmts_for_effects(&w.orelse, out, origins);
            }
            Stmt::With(w) => {
                for item in &w.items {
                    scan_expr(&item.context_expr, out, origins);
                }
                scan_stmts_for_effects(&w.body, out, origins);
            }
            Stmt::Try(t) => {
                scan_stmts_for_effects(&t.body, out, origins);
                for h in &t.handlers {
                    let ruff_python_ast::ExceptHandler::ExceptHandler(eh) = h;
                    scan_stmts_for_effects(&eh.body, out, origins);
                }
                scan_stmts_for_effects(&t.orelse, out, origins);
                scan_stmts_for_effects(&t.finalbody, out, origins);
            }
            Stmt::Import(imp) => {
                for alias in &imp.names {
                    classify_module_import(alias.name.as_str(), out, origins);
                }
            }
            Stmt::ImportFrom(imp) => {
                if let Some(m) = &imp.module {
                    classify_module_import(m.as_str(), out, origins);
                }
            }
            _ => {}
        }
    }
}

fn classify_module_import(
    name: &str,
    out: &mut BTreeSet<EffectKind>,
    origins: &mut BTreeMap<EffectKind, String>,
) {
    let base = name.split('.').next().unwrap_or(name);
    match base {
        "ctypes" | "_ctypes" | "cffi" => {
            out.insert(EffectKind::FfiCtypes);
            origins
                .entry(EffectKind::FfiCtypes)
                .or_insert_with(|| format!("import {name}"));
        }
        "subprocess" => {
            out.insert(EffectKind::Subprocess);
            origins
                .entry(EffectKind::Subprocess)
                .or_insert_with(|| format!("import {name}"));
        }
        "socket" | "urllib" | "http" | "requests" | "httpx" | "aiohttp" => {
            out.insert(EffectKind::Net);
            origins
                .entry(EffectKind::Net)
                .or_insert_with(|| format!("import {name}"));
        }
        _ => {}
    }
}

fn expr_dotted_name(expr: &Expr) -> Option<String> {
    match expr {
        Expr::Name(n) => Some(n.id.to_string()),
        Expr::Attribute(a) => {
            let base = expr_dotted_name(&a.value)?;
            Some(format!("{base}.{}", a.attr))
        }
        _ => None,
    }
}

fn scan_expr(
    expr: &Expr,
    out: &mut BTreeSet<EffectKind>,
    origins: &mut BTreeMap<EffectKind, String>,
) {
    match expr {
        Expr::Call(c) => {
            if let Some(dotted) = expr_dotted_name(&c.func) {
                classify_call(&dotted, c, out, origins);
            }
            scan_expr(&c.func, out, origins);
            for arg in &c.arguments.args {
                scan_expr(arg, out, origins);
            }
            for kw in &c.arguments.keywords {
                scan_expr(&kw.value, out, origins);
            }
        }
        Expr::Attribute(a) => {
            if let Some(dotted) = expr_dotted_name(expr) {
                if dotted == "os.environ" || dotted.starts_with("os.environ.") {
                    out.insert(EffectKind::Env);
                    origins
                        .entry(EffectKind::Env)
                        .or_insert_with(|| dotted.clone());
                }
            }
            scan_expr(&a.value, out, origins);
        }
        Expr::BinOp(b) => {
            scan_expr(&b.left, out, origins);
            scan_expr(&b.right, out, origins);
        }
        Expr::UnaryOp(u) => scan_expr(&u.operand, out, origins),
        Expr::BoolOp(b) => {
            for v in &b.values {
                scan_expr(v, out, origins);
            }
        }
        Expr::Compare(c) => {
            for op in &c.operands {
                scan_expr(op, out, origins);
            }
        }
        Expr::Subscript(s) => {
            scan_expr(&s.value, out, origins);
            scan_expr(&s.slice, out, origins);
        }
        Expr::List(l) => {
            for e in &l.elts {
                scan_expr(e, out, origins);
            }
        }
        Expr::Tuple(t) => {
            for e in &t.elts {
                scan_expr(e, out, origins);
            }
        }
        Expr::Dict(d) => {
            for item in &d.items {
                if let Some(k) = &item.key {
                    scan_expr(k, out, origins);
                }
                scan_expr(&item.value, out, origins);
            }
        }
        Expr::If(i) => {
            scan_expr(&i.test, out, origins);
            scan_expr(&i.body, out, origins);
            scan_expr(&i.orelse, out, origins);
        }
        _ => {}
    }
    let _ = expr.range();
}

fn classify_call(
    dotted: &str,
    call: &ruff_python_ast::ExprCall,
    out: &mut BTreeSet<EffectKind>,
    origins: &mut BTreeMap<EffectKind, String>,
) {
    match dotted {
        "eval" | "exec" | "__import__" => {
            out.insert(EffectKind::DynamicExec);
            origins
                .entry(EffectKind::DynamicExec)
                .or_insert_with(|| format!("{dotted}()"));
        }
        "open" => {
            let mut is_write = false;
            if let Some(Expr::StringLiteral(sl)) = call.arguments.args.get(1) {
                let mode = sl.value.to_str();
                if mode.contains('w')
                    || mode.contains('a')
                    || mode.contains('x')
                    || mode.contains('+')
                {
                    is_write = true;
                }
            }
            for kw in &call.arguments.keywords {
                if kw.arg.as_deref() == Some("mode") {
                    if let Expr::StringLiteral(sl) = &kw.value {
                        let mode = sl.value.to_str();
                        if mode.contains('w')
                            || mode.contains('a')
                            || mode.contains('x')
                            || mode.contains('+')
                        {
                            is_write = true;
                        }
                    }
                }
            }
            let kind = if is_write {
                EffectKind::FsWrite
            } else {
                EffectKind::FsRead
            };
            out.insert(kind);
            origins.entry(kind).or_insert_with(|| "open()".to_string());
        }
        "os.getenv" | "os.environ.get" | "os.environ.setdefault" => {
            out.insert(EffectKind::Env);
            origins
                .entry(EffectKind::Env)
                .or_insert_with(|| format!("{dotted}()"));
        }
        "os.system" | "os.popen" | "os.execv" | "os.execve" => {
            out.insert(EffectKind::Subprocess);
            origins
                .entry(EffectKind::Subprocess)
                .or_insert_with(|| format!("{dotted}()"));
        }
        "os.remove" | "os.unlink" | "os.mkdir" | "os.makedirs" | "os.rename" | "shutil.rmtree" => {
            out.insert(EffectKind::FsWrite);
            origins
                .entry(EffectKind::FsWrite)
                .or_insert_with(|| format!("{dotted}()"));
        }
        _ if dotted.starts_with("subprocess.") => {
            out.insert(EffectKind::Subprocess);
            origins
                .entry(EffectKind::Subprocess)
                .or_insert_with(|| format!("{dotted}()"));
        }
        _ if dotted.starts_with("socket.")
            || dotted.starts_with("urllib.")
            || dotted.starts_with("requests.")
            || dotted.starts_with("httpx.")
            || dotted.starts_with("http.") =>
        {
            out.insert(EffectKind::Net);
            origins
                .entry(EffectKind::Net)
                .or_insert_with(|| format!("{dotted}()"));
        }
        _ if dotted.starts_with("ctypes.") => {
            out.insert(EffectKind::FfiCtypes);
            origins
                .entry(EffectKind::FfiCtypes)
                .or_insert_with(|| format!("{dotted}()"));
        }
        _ if dotted.ends_with(".write_text") || dotted.ends_with(".write_bytes") => {
            out.insert(EffectKind::FsWrite);
            origins
                .entry(EffectKind::FsWrite)
                .or_insert_with(|| format!("{dotted}()"));
        }
        _ if dotted.ends_with(".read_text") || dotted.ends_with(".read_bytes") => {
            out.insert(EffectKind::FsRead);
            origins
                .entry(EffectKind::FsRead)
                .or_insert_with(|| format!("{dotted}()"));
        }
        _ => {}
    }
}
