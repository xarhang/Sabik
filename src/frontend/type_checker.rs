use crate::diagnostics::{Diagnostic, ErrorCode, FixPatch};
use crate::frontend::stubs::StubLoader;
use crate::frontend::types::{
    FieldSig, FunctionSig, ObjectShape, ParamSig, PysType, TypeEnv, VarBinding,
};
use crate::ir::hir::{
    CallTrust, HirCallSite, HirFunction, HirImport, HirModule, InlineShapeSpan, InterfaceSpan,
    ModuleHashes,
};
use crate::project::cache_db::{compute_transitive_key, sha256_hex};
use crate::source_map::SourceMap;
use ruff_python_ast::{self as ast, CmpOp, Expr, ModModule, Operator, Stmt, UnaryOp};
use ruff_text_size::Ranged;
use std::collections::{BTreeMap, BTreeSet, HashSet};

pub fn check_and_build_hir(
    file: &str,
    original_source: &str,
    module: &ModModule,
    interface_offsets: &HashSet<u32>,
    is_pys: bool,
    strict_mode: bool,
    stub_loader: &StubLoader,
) -> (HirModule, Vec<Diagnostic>) {
    let mut checker = TypeChecker {
        file: file.to_string(),
        source: original_source,
        sm: SourceMap::from_source(original_source),
        interface_offsets,
        is_pys,
        strict_mode,
        stub_loader,
        env: TypeEnv::with_prelude(),
        diags: Vec::new(),
        interface_spans: Vec::new(),
        inline_shape_spans: Vec::new(),
        imports: Vec::new(),
        imported_sig_hashes: BTreeMap::new(),
        call_sites: Vec::new(),
        top_level_vars: BTreeMap::new(),
        current_fn_name: "<module>".to_string(),
        current_fn_callees: BTreeSet::new(),
        current_fn_has_loop: false,
        current_fn_has_par_range: false,
        current_fn_return_types: Vec::new(),
    };
    let hir = checker.run(module);
    (hir, checker.diags)
}

struct TypeChecker<'a> {
    file: String,
    source: &'a str,
    sm: SourceMap,
    interface_offsets: &'a HashSet<u32>,
    is_pys: bool,
    strict_mode: bool,
    stub_loader: &'a StubLoader,
    env: TypeEnv,
    diags: Vec<Diagnostic>,
    interface_spans: Vec<InterfaceSpan>,
    inline_shape_spans: Vec<InlineShapeSpan>,
    imports: Vec<HirImport>,
    imported_sig_hashes: BTreeMap<String, String>,
    call_sites: Vec<HirCallSite>,
    top_level_vars: BTreeMap<String, PysType>,
    current_fn_name: String,
    current_fn_callees: BTreeSet<String>,
    current_fn_has_loop: bool,
    current_fn_has_par_range: bool,
    current_fn_return_types: Vec<(PysType, usize)>,
}

impl<'a> TypeChecker<'a> {
    fn run(&mut self, module: &ModModule) -> HirModule {
        // Pass 1: Collect imports, interfaces, classes, and function signatures
        for stmt in &module.body {
            match stmt {
                Stmt::Import(imp) => self.register_import(imp),
                Stmt::ImportFrom(imp) => self.register_import_from(imp),
                Stmt::ClassDef(cls) => self.register_class_or_interface(cls),
                _ => {}
            }
        }

        for stmt in &module.body {
            if let Stmt::FunctionDef(f) = stmt {
                self.register_function_sig(f);
            }
        }

        // Pass 2: Check function bodies & top-level statements
        let mut hir_functions = Vec::new();
        for stmt in &module.body {
            match stmt {
                Stmt::FunctionDef(f) => {
                    let hf = self.check_function(f);
                    hir_functions.push(hf);
                }
                Stmt::ClassDef(cls) => {
                    let start_u32 = u32::from(cls.range().start());
                    if !self.interface_offsets.contains(&start_u32) {
                        self.check_class_methods(cls);
                    }
                }
                other => {
                    self.current_fn_name = "<module>".to_string();
                    self.check_stmt(other, true);
                }
            }
        }

        // Determine per-function CallTrust (VerifiedInternal if strict `.pys` and all known call sites are verified)
        for hf in &mut hir_functions {
            let called_from_untrusted = self
                .call_sites
                .iter()
                .any(|cs| cs.callee == hf.name && cs.trust == CallTrust::UntrustedBoundary);
            hf.internal_entry_trust = if self.is_pys && !called_from_untrusted {
                CallTrust::VerifiedInternal
            } else {
                CallTrust::UntrustedBoundary
            };
        }

        // Compute sig_sha256 (interfaces + function signatures ONLY) vs body_sha256
        let mut sig_buf = String::new();
        for (name, shape) in &self.env.interfaces {
            if !shape.is_inline {
                sig_buf.push_str(&format!("interface {}:", name));
                for f in &shape.fields {
                    sig_buf.push_str(&format!("{}:{}={};", f.name, f.ty, f.has_default));
                }
            }
        }
        for hf in &hir_functions {
            sig_buf.push_str(&format!("def {}(", hf.name));
            for p in &hf.sig.params {
                sig_buf.push_str(&format!("{}:{},", p.name, p.ty));
            }
            sig_buf.push_str(&format!(")->{};", hf.sig.return_type));
        }

        let source_sha256 = sha256_hex(self.source.as_bytes());
        let sig_sha256 = sha256_hex(sig_buf.as_bytes());
        let body_sha256 = sha256_hex(format!("{}|{}", source_sha256, sig_sha256).as_bytes());
        let transitive_key =
            compute_transitive_key(&source_sha256, &self.imported_sig_hashes, "hir-v8");

        HirModule {
            file: self.file.clone(),
            is_pys: self.is_pys,
            strict_mode: self.strict_mode,
            hashes: ModuleHashes {
                source_sha256,
                sig_sha256,
                body_sha256,
                imported_sig_hashes: self.imported_sig_hashes.clone(),
                transitive_key,
            },
            interfaces: self.env.interfaces.clone(),
            interface_spans: self.interface_spans.clone(),
            inline_shape_spans: self.inline_shape_spans.clone(),
            functions: hir_functions,
            call_sites: self.call_sites.clone(),
            imports: self.imports.clone(),
            top_level_vars: self.top_level_vars.clone(),
        }
    }

    fn register_import(&mut self, imp: &ast::StmtImport) {
        let pos = self
            .sm
            .byte_to_pos(self.source, usize::from(imp.range().start()));
        for alias in &imp.names {
            let mod_name = alias.name.to_string();
            let bind_name = alias
                .asname
                .as_ref()
                .map(|a| a.to_string())
                .unwrap_or_else(|| mod_name.split('.').next().unwrap_or(&mod_name).to_string());
            if let Some(stub) = self.stub_loader.load_module_stub(&mod_name) {
                self.imported_sig_hashes
                    .insert(mod_name.clone(), stub.sig_sha256);
            }
            self.env.define(
                bind_name,
                VarBinding {
                    ty: PysType::Module(mod_name.clone()),
                    is_explicit_annotation: false,
                    is_final: false,
                },
            );
            self.imports.push(HirImport {
                module: mod_name,
                names: Vec::new(),
                line: pos.line,
            });
        }
    }

    fn register_import_from(&mut self, imp: &ast::StmtImportFrom) {
        let pos = self
            .sm
            .byte_to_pos(self.source, usize::from(imp.range().start()));
        let mod_name = imp
            .module
            .as_ref()
            .map(|m| m.to_string())
            .unwrap_or_default();
        let stub = if !mod_name.is_empty() {
            self.stub_loader.load_module_stub(&mod_name)
        } else {
            None
        };
        if let Some(st) = &stub {
            self.imported_sig_hashes
                .insert(mod_name.clone(), st.sig_sha256.clone());
        }

        let mut imported_names = Vec::new();
        for alias in &imp.names {
            let orig = alias.name.to_string();
            let bind = alias
                .asname
                .as_ref()
                .map(|a| a.to_string())
                .unwrap_or_else(|| orig.clone());
            imported_names.push(orig.clone());

            if let Some(st) = &stub {
                if let Some(fn_sig) = st.functions.get(&orig) {
                    self.env.functions.insert(bind.clone(), fn_sig.clone());
                    self.env.define(
                        bind,
                        VarBinding {
                            ty: PysType::Callable {
                                params: fn_sig.params.iter().map(|p| p.ty.clone()).collect(),
                                ret: Box::new(fn_sig.return_type.clone()),
                            },
                            is_explicit_annotation: true,
                            is_final: false,
                        },
                    );
                    continue;
                }
                if let Some(iface) = st.interfaces.get(&orig) {
                    self.env.interfaces.insert(bind.clone(), iface.clone());
                    self.env.define(
                        bind,
                        VarBinding {
                            ty: PysType::Object(iface.clone()),
                            is_explicit_annotation: true,
                            is_final: false,
                        },
                    );
                    continue;
                }
                if let Some(vt) = st.variables.get(&orig) {
                    self.env.define(
                        bind,
                        VarBinding {
                            ty: vt.clone(),
                            is_explicit_annotation: true,
                            is_final: false,
                        },
                    );
                    continue;
                }
            }

            self.env.define(
                bind,
                VarBinding {
                    ty: PysType::Any,
                    is_explicit_annotation: false,
                    is_final: false,
                },
            );
        }

        self.imports.push(HirImport {
            module: mod_name,
            names: imported_names,
            line: pos.line,
        });
    }

    fn register_class_or_interface(&mut self, cls: &ast::StmtClassDef) {
        let start_byte = usize::from(cls.range().start());
        let end_byte = usize::from(cls.range().end());
        let is_interface = self.interface_offsets.contains(&(start_byte as u32));
        let is_typed_dict = cls.arguments.as_ref().is_some_and(|args| {
            args.args
                .iter()
                .any(|a| matches!(a, Expr::Name(n) if n.id.as_str() == "TypedDict"))
        });

        let mut fields = Vec::new();
        // Inherit fields from parent interface/TypedDict if listed in bases
        if let Some(args) = &cls.arguments {
            for base in &args.args {
                if let Expr::Name(bn) = base {
                    if let Some(parent_shape) = self.env.interfaces.get(bn.id.as_str()).cloned() {
                        fields.extend(parent_shape.fields);
                    }
                }
            }
        }

        let mut class_attrs = BTreeMap::new();
        for stmt in &cls.body {
            if let Stmt::AnnAssign(aa) = stmt {
                if let Expr::Name(n) = aa.target.as_ref() {
                    let ty = self.resolve_type_expr(&aa.annotation);
                    let doc = self.extract_trailing_comment(usize::from(aa.range().end()));
                    fields.push(FieldSig {
                        name: n.id.to_string(),
                        ty: ty.clone(),
                        has_default: aa.value.is_some(),
                        doc,
                    });
                    class_attrs.insert(n.id.to_string(), ty);
                }
            }
        }

        let name = cls.name.to_string();
        if is_interface || is_typed_dict {
            let shape = ObjectShape {
                name: name.clone(),
                is_inline: false,
                fields,
            };
            self.env.interfaces.insert(name.clone(), shape.clone());
            self.env.define(
                name.clone(),
                VarBinding {
                    ty: PysType::Object(shape),
                    is_explicit_annotation: true,
                    is_final: true,
                },
            );
            if is_interface {
                let p1 = self.sm.byte_to_pos(self.source, start_byte);
                let p2 = self.sm.byte_to_pos(self.source, end_byte);
                self.interface_spans.push(InterfaceSpan {
                    name,
                    start_byte,
                    end_byte,
                    start_line: p1.line,
                    end_line: p2.line,
                });
            }
        } else {
            self.env.classes.insert(name.clone(), class_attrs);
            self.env.define(
                name.clone(),
                VarBinding {
                    ty: PysType::Class(name),
                    is_explicit_annotation: true,
                    is_final: false,
                },
            );
        }
    }

    fn extract_trailing_comment(&self, end_byte: usize) -> Option<String> {
        let pos = self.sm.byte_to_pos(self.source, end_byte);
        let line = self.sm.line_text(self.source, pos.line)?;
        let (_, comment) = line.split_once('#')?;
        let trimmed = comment.trim();
        if trimmed.is_empty() {
            None
        } else {
            Some(trimmed.to_string())
        }
    }

    fn register_function_sig(&mut self, f: &ast::StmtFunctionDef) {
        let mut params = Vec::new();
        for p in f
            .parameters
            .posonlyargs
            .iter()
            .chain(f.parameters.args.iter())
            .chain(f.parameters.kwonlyargs.iter())
        {
            let pname = p.parameter.name.to_string();
            let ty = if let Some(ann) = &p.parameter.annotation {
                self.resolve_type_expr(ann)
            } else {
                if self.strict_mode && pname != "self" && pname != "cls" {
                    let start = usize::from(p.parameter.name.range().start());
                    let end = usize::from(p.parameter.name.range().end());
                    let p1 = self.sm.byte_to_pos(self.source, start);
                    let p2 = self.sm.byte_to_pos(self.source, end);
                    self.diags.push(
                        Diagnostic::error(
                            p1.line,
                            p1.column,
                            ErrorCode::E003,
                            format!(
                                "Missing type annotation for parameter '{}' in function '{}'",
                                pname, f.name
                            ),
                            Some(format!("Add explicit type annotation, e.g. '{pname}: int' or '{pname}: Any'")),
                        )
                        .with_end(p2.line, p2.column)
                        .with_fix_patch(FixPatch {
                            start_line: p1.line,
                            start_col: p1.column,
                            end_line: p2.line,
                            end_col: p2.column,
                            replacement: format!("{pname}: Any"),
                            confidence: "medium".to_string(),
                        }),
                    );
                }
                PysType::Any
            };
            params.push(ParamSig {
                name: pname,
                ty,
                has_default: p.default.is_some(),
            });
        }

        let return_type = if let Some(ret) = &f.returns {
            let resolved = self.resolve_type_expr(ret);
            if f.is_async {
                PysType::Awaitable(Box::new(resolved))
            } else {
                resolved
            }
        } else {
            PysType::Unknown
        };

        let sig = FunctionSig {
            name: f.name.to_string(),
            params: params.clone(),
            return_type: return_type.clone(),
            is_variadic: f.parameters.vararg.is_some(),
            has_kwargs: f.parameters.kwarg.is_some(),
        };
        self.env.functions.insert(f.name.to_string(), sig);
        self.env.define(
            f.name.to_string(),
            VarBinding {
                ty: PysType::Callable {
                    params: params.into_iter().map(|p| p.ty).collect(),
                    ret: Box::new(return_type),
                },
                is_explicit_annotation: true,
                is_final: true,
            },
        );
    }

    fn check_class_methods(&mut self, cls: &ast::StmtClassDef) {
        for stmt in &cls.body {
            if let Stmt::FunctionDef(f) = stmt {
                self.env.push_scope();
                self.env.define(
                    "self",
                    VarBinding {
                        ty: PysType::Class(cls.name.to_string()),
                        is_explicit_annotation: true,
                        is_final: true,
                    },
                );
                for p in &f.parameters.args {
                    let pname = p.parameter.name.to_string();
                    if pname == "self" || pname == "cls" {
                        continue;
                    }
                    let ty = p
                        .parameter
                        .annotation
                        .as_deref()
                        .map(|a| self.resolve_type_expr(a))
                        .unwrap_or(PysType::Any);
                    self.env.define(
                        pname,
                        VarBinding {
                            ty,
                            is_explicit_annotation: p.parameter.annotation.is_some(),
                            is_final: false,
                        },
                    );
                }
                for body_stmt in &f.body {
                    self.check_stmt(body_stmt, false);
                }
                self.env.pop_scope();
            }
        }
    }

    fn check_function(&mut self, f: &ast::StmtFunctionDef) -> HirFunction {
        let fn_name = f.name.to_string();
        let prev_fn = std::mem::replace(&mut self.current_fn_name, fn_name.clone());
        let prev_callees = std::mem::take(&mut self.current_fn_callees);
        let prev_loop = std::mem::replace(&mut self.current_fn_has_loop, false);
        let prev_par = std::mem::replace(&mut self.current_fn_has_par_range, false);
        let prev_rets = std::mem::take(&mut self.current_fn_return_types);

        let mut decorators = Vec::new();
        let mut is_pure_contract = false;
        let mut allowed_effects: Option<BTreeSet<String>> = None;
        let mut is_fast_math = false;

        for dec in &f.decorator_list {
            match &dec.expression {
                Expr::Name(n) => {
                    decorators.push(n.id.to_string());
                    if n.id.as_str() == "pure" {
                        is_pure_contract = true;
                    } else if n.id.as_str() == "fast_math" {
                        is_fast_math = true;
                    }
                }
                Expr::Call(c) => {
                    if let Expr::Name(n) = c.func.as_ref() {
                        decorators.push(n.id.to_string());
                        if n.id.as_str() == "allow" {
                            let mut set = BTreeSet::new();
                            for arg in &c.arguments.args {
                                if let Expr::StringLiteral(sl) = arg {
                                    set.insert(sl.value.to_str().to_string());
                                }
                            }
                            allowed_effects = Some(set);
                        }
                    }
                }
                _ => {}
            }
        }

        let docstring = f.body.first().and_then(|s| match s {
            Stmt::Expr(e) => match e.value.as_ref() {
                Expr::StringLiteral(sl) => Some(sl.value.to_str().trim().to_string()),
                _ => None,
            },
            _ => None,
        });

        let sig = self
            .env
            .functions
            .get(&fn_name)
            .cloned()
            .unwrap_or(FunctionSig {
                name: fn_name.clone(),
                params: Vec::new(),
                return_type: PysType::Unknown,
                is_variadic: false,
                has_kwargs: false,
            });

        self.env.push_scope();
        let mut boundary_guarded_params = Vec::new();
        for p in &sig.params {
            if !matches!(p.ty, PysType::Any | PysType::Unknown) {
                boundary_guarded_params.push((p.name.clone(), p.ty.clone()));
            }
            self.env.define(
                p.name.clone(),
                VarBinding {
                    ty: p.ty.clone(),
                    is_explicit_annotation: true,
                    is_final: false,
                },
            );
        }

        for stmt in &f.body {
            self.check_stmt(stmt, false);
        }

        self.env.pop_scope();

        // Infer return type if omitted (`Unknown`) or verify explicit return annotation
        let mut final_sig = sig;
        if final_sig.return_type == PysType::Unknown {
            let inferred = if self.current_fn_return_types.is_empty() {
                PysType::NoneType
            } else {
                PysType::union(
                    self.current_fn_return_types
                        .iter()
                        .map(|(ty, _)| ty.clone())
                        .collect(),
                )
            };
            final_sig.return_type = if f.is_async {
                PysType::Awaitable(Box::new(inferred))
            } else {
                inferred
            };
            self.env
                .functions
                .insert(fn_name.clone(), final_sig.clone());
        } else if self.strict_mode {
            let expected_ret = if f.is_async {
                match &final_sig.return_type {
                    PysType::Awaitable(inner) => (**inner).clone(),
                    other => other.clone(),
                }
            } else {
                final_sig.return_type.clone()
            };
            for (rt, ret_offset) in &self.current_fn_return_types {
                if !rt.is_assignable_to(&expected_ret) {
                    let pos = self.sm.byte_to_pos(self.source, *ret_offset);
                    self.diags.push(Diagnostic::error(
                        pos.line,
                        pos.column,
                        ErrorCode::E001,
                        format!(
                            "Return type mismatch in '{}': expected '{}', got '{}'",
                            fn_name, expected_ret, rt
                        ),
                        Some(format!(
                            "Update return annotation to '{}' or return a '{}' value",
                            rt, expected_ret
                        )),
                    ));
                }
            }
        }

        let start_byte = usize::from(f.range().start());
        let end_byte = usize::from(f.range().end());
        let p1 = self.sm.byte_to_pos(self.source, start_byte);
        let p2 = self.sm.byte_to_pos(self.source, end_byte);

        let hf = HirFunction {
            name: fn_name,
            sig: final_sig,
            start_byte,
            end_byte,
            start_line: p1.line,
            end_line: p2.line,
            decorators,
            docstring,
            is_pure_contract,
            allowed_effects,
            is_fast_math,
            has_loop: self.current_fn_has_loop,
            has_par_range: self.current_fn_has_par_range,
            callees: std::mem::replace(&mut self.current_fn_callees, prev_callees),
            internal_entry_trust: CallTrust::VerifiedInternal,
            boundary_guarded_params,
        };

        self.current_fn_name = prev_fn;
        self.current_fn_has_loop = prev_loop;
        self.current_fn_has_par_range = prev_par;
        self.current_fn_return_types = prev_rets;
        hf
    }

    fn check_stmt(&mut self, stmt: &Stmt, is_top_level: bool) {
        match stmt {
            Stmt::AnnAssign(aa) => {
                let declared = self.resolve_type_expr(&aa.annotation);
                if let Some(val) = &aa.value {
                    let val_ty = self.infer_expr(val, Some(&declared));
                    if self.strict_mode {
                        self.validate_assignment_value(
                            val,
                            &val_ty,
                            &declared,
                            usize::from(val.range().start()),
                        );
                    }
                }
                if let Expr::Name(n) = aa.target.as_ref() {
                    let name = n.id.to_string();
                    if is_top_level {
                        self.top_level_vars.insert(name.clone(), declared.clone());
                    }
                    self.env.define(
                        name,
                        VarBinding {
                            ty: declared,
                            is_explicit_annotation: true,
                            is_final: false,
                        },
                    );
                }
            }
            Stmt::Assign(a) => {
                let val_ty = self.infer_expr(&a.value, None);
                for target in &a.targets {
                    self.bind_assign_target(
                        target,
                        &val_ty,
                        is_top_level,
                        usize::from(a.value.range().start()),
                    );
                }
            }
            Stmt::AugAssign(aa) => {
                let rhs_ty = self.infer_expr(&aa.value, None);
                let lhs_ty = self.infer_expr(&aa.target, None);
                if self.strict_mode {
                    let res =
                        self.check_binop(&lhs_ty, aa.op, &rhs_ty, usize::from(aa.range().start()));
                    if !res.is_assignable_to(&lhs_ty)
                        && !matches!(lhs_ty, PysType::Any | PysType::Unknown)
                    {
                        let pos = self
                            .sm
                            .byte_to_pos(self.source, usize::from(aa.range().start()));
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E002,
                            format!("Incompatible augmented assignment: cannot assign '{}' back to '{}'", res, lhs_ty),
                            None,
                        ));
                    }
                }
            }
            Stmt::Return(r) => {
                let rt = match &r.value {
                    Some(v) => self.infer_expr(v, None),
                    None => PysType::NoneType,
                };
                self.current_fn_return_types
                    .push((rt, usize::from(r.range().start())));
            }
            Stmt::Expr(e) => {
                self.infer_expr(&e.value, None);
            }
            Stmt::If(if_stmt) => {
                self.infer_expr(&if_stmt.test, None);
                // Detect `if x is not None:` or `if isinstance(x, T):` narrowing
                let narrowed_pos = self.extract_is_not_none_var(&if_stmt.test).or_else(|| {
                    self.extract_isinstance_narrow(&if_stmt.test)
                        .map(|(v, t, _)| (v, t))
                });
                let narrowed_neg = self.extract_is_none_var(&if_stmt.test).or_else(|| {
                    self.extract_isinstance_narrow(&if_stmt.test)
                        .map(|(v, _, rem)| (v, rem))
                });

                self.env.push_scope();
                if let Some((var, narrowed_ty)) = &narrowed_pos {
                    self.env.define(
                        var.clone(),
                        VarBinding {
                            ty: narrowed_ty.clone(),
                            is_explicit_annotation: false,
                            is_final: false,
                        },
                    );
                }
                for s in &if_stmt.body {
                    self.check_stmt(s, false);
                }
                self.env.pop_scope();

                // Early-return narrowing: `if x is None: return ...` narrows `x` in remaining scope
                let body_always_returns = if_stmt
                    .body
                    .last()
                    .is_some_and(|s| matches!(s, Stmt::Return(_) | Stmt::Raise(_)));
                if body_always_returns && if_stmt.elif_else_clauses.is_empty() {
                    if let Some((var, narrowed_ty)) = &narrowed_neg {
                        self.env.define(
                            var.clone(),
                            VarBinding {
                                ty: narrowed_ty.clone(),
                                is_explicit_annotation: false,
                                is_final: false,
                            },
                        );
                    }
                }

                for clause in &if_stmt.elif_else_clauses {
                    if let Some(t) = &clause.test {
                        self.infer_expr(t, None);
                    }
                    self.env.push_scope();
                    if clause.test.is_none() {
                        if let Some((var, narrowed_ty)) = &narrowed_neg {
                            self.env.define(
                                var.clone(),
                                VarBinding {
                                    ty: narrowed_ty.clone(),
                                    is_explicit_annotation: false,
                                    is_final: false,
                                },
                            );
                        }
                    }
                    for s in &clause.body {
                        self.check_stmt(s, false);
                    }
                    self.env.pop_scope();
                }
            }
            Stmt::For(f) => {
                self.current_fn_has_loop = true;
                if let Expr::Call(c) = f.iter.as_ref() {
                    if matches!(c.func.as_ref(), Expr::Name(n) if n.id.as_str() == "par_range") {
                        self.current_fn_has_par_range = true;
                    }
                }
                let iter_ty = self.infer_expr(&f.iter, None);
                let elem_ty = match iter_ty {
                    PysType::List(t) | PysType::Set(t) => *t,
                    PysType::I64Array => PysType::Int,
                    PysType::F64Array => PysType::Float,
                    PysType::Str => PysType::Str,
                    PysType::Dict(k, _) => *k,
                    _ => PysType::Any,
                };
                self.bind_loop_target(&f.target, &elem_ty);
                for s in &f.body {
                    self.check_stmt(s, false);
                }
                for s in &f.orelse {
                    self.check_stmt(s, false);
                }
            }
            Stmt::While(w) => {
                self.current_fn_has_loop = true;
                self.infer_expr(&w.test, None);
                for s in &w.body {
                    self.check_stmt(s, false);
                }
                for s in &w.orelse {
                    self.check_stmt(s, false);
                }
            }
            Stmt::With(w) => {
                for item in &w.items {
                    let ctx_ty = self.infer_expr(&item.context_expr, None);
                    if let Some(opt) = &item.optional_vars {
                        self.bind_loop_target(opt, &ctx_ty);
                    }
                }
                for s in &w.body {
                    self.check_stmt(s, false);
                }
            }
            Stmt::Try(t) => {
                for s in &t.body {
                    self.check_stmt(s, false);
                }
                for h in &t.handlers {
                    let ast::ExceptHandler::ExceptHandler(eh) = h;
                    self.env.push_scope();
                    if let Some(name) = &eh.name {
                        self.env.define(
                            name.to_string(),
                            VarBinding {
                                ty: PysType::Class("Exception".to_string()),
                                is_explicit_annotation: false,
                                is_final: false,
                            },
                        );
                    }
                    for s in &eh.body {
                        self.check_stmt(s, false);
                    }
                    self.env.pop_scope();
                }
                for s in &t.orelse {
                    self.check_stmt(s, false);
                }
                for s in &t.finalbody {
                    self.check_stmt(s, false);
                }
            }
            Stmt::Match(m) => {
                self.infer_expr(&m.subject, None);
                for case in &m.cases {
                    self.env.push_scope();
                    for s in &case.body {
                        self.check_stmt(s, false);
                    }
                    self.env.pop_scope();
                }
            }
            Stmt::Assert(a) => {
                self.infer_expr(&a.test, None);
                if let Some(msg) = &a.msg {
                    self.infer_expr(msg, None);
                }
            }
            Stmt::Raise(r) => {
                if let Some(exc) = &r.exc {
                    self.infer_expr(exc, None);
                }
            }
            _ => {}
        }
    }

    fn bind_loop_target(&mut self, target: &Expr, elem_ty: &PysType) {
        match target {
            Expr::Name(n) => {
                self.env.define(
                    n.id.to_string(),
                    VarBinding {
                        ty: elem_ty.clone(),
                        is_explicit_annotation: false,
                        is_final: false,
                    },
                );
            }
            Expr::Tuple(t) => {
                for (i, elt) in t.elts.iter().enumerate() {
                    let sub_ty = match elem_ty {
                        PysType::Tuple(ts) => ts.get(i).cloned().unwrap_or(PysType::Any),
                        _ => PysType::Any,
                    };
                    self.bind_loop_target(elt, &sub_ty);
                }
            }
            _ => {}
        }
    }

    fn bind_assign_target(
        &mut self,
        target: &Expr,
        val_ty: &PysType,
        is_top_level: bool,
        val_byte: usize,
    ) {
        match target {
            Expr::Name(n) => {
                let name = n.id.to_string();
                if let Some(existing) = self.env.lookup_current_scope(&name).cloned() {
                    if self.strict_mode && !val_ty.is_assignable_to(&existing.ty) {
                        let pos = self.sm.byte_to_pos(self.source, val_byte);
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E002,
                            format!(
                                "Incompatible reassignment to '{}': expected '{}', got '{}'",
                                name, existing.ty, val_ty
                            ),
                            Some(format!(
                                "Annotate '{}: {} | {}' on declaration or keep value type '{}'",
                                name, existing.ty, val_ty, existing.ty
                            )),
                        ));
                    }
                } else {
                    if is_top_level {
                        self.top_level_vars.insert(name.clone(), val_ty.clone());
                    }
                    self.env.define(
                        name,
                        VarBinding {
                            ty: val_ty.clone(),
                            is_explicit_annotation: false,
                            is_final: false,
                        },
                    );
                }
            }
            Expr::Tuple(t) => {
                for (i, elt) in t.elts.iter().enumerate() {
                    let sub_ty = match val_ty {
                        PysType::Tuple(ts) => ts.get(i).cloned().unwrap_or(PysType::Any),
                        _ => PysType::Any,
                    };
                    self.bind_assign_target(elt, &sub_ty, is_top_level, val_byte);
                }
            }
            _ => {}
        }
    }

    fn validate_assignment_value(
        &mut self,
        val_expr: &Expr,
        val_ty: &PysType,
        expected: &PysType,
        byte_offset: usize,
    ) {
        // Detailed structural validation when assigning a dict literal to an ObjectShape
        if let (Expr::Dict(dict_lit), PysType::Object(exp_shape)) = (val_expr, expected) {
            self.validate_dict_literal_against_shape(dict_lit, exp_shape);
            return;
        }
        if !val_ty.is_assignable_to(expected) {
            let pos = self.sm.byte_to_pos(self.source, byte_offset);
            self.diags.push(Diagnostic::error(
                pos.line,
                pos.column,
                ErrorCode::E001,
                format!("Type mismatch: expected '{}', got '{}'", expected, val_ty),
                Some(format!(
                    "Convert value to '{}' or update type annotation to '{}'",
                    expected, val_ty
                )),
            ));
        }
    }

    fn validate_dict_literal_against_shape(
        &mut self,
        dict_lit: &ast::ExprDict,
        exp_shape: &ObjectShape,
    ) {
        let mut provided: BTreeMap<String, (&Expr, PysType)> = BTreeMap::new();
        for item in &dict_lit.items {
            if let Some(Expr::StringLiteral(sl)) = &item.key {
                let k = sl.value.to_str().to_string();
                let exp_field_ty = exp_shape.get_field(&k).map(|f| &f.ty);
                let vt = self.infer_expr(&item.value, exp_field_ty);
                provided.insert(k, (&item.value, vt));
            }
        }

        let dict_pos = self
            .sm
            .byte_to_pos(self.source, usize::from(dict_lit.range().start()));

        for field in &exp_shape.fields {
            match provided.get(&field.name) {
                Some((v_expr, v_ty)) => {
                    if !v_ty.is_assignable_to(&field.ty) {
                        let vpos = self
                            .sm
                            .byte_to_pos(self.source, usize::from(v_expr.range().start()));
                        self.diags.push(Diagnostic::error(
                            vpos.line,
                            vpos.column,
                            ErrorCode::E004,
                            format!(
                                "Field '{}' of '{}' expects '{}', got '{}'",
                                field.name, exp_shape.name, field.ty, v_ty
                            ),
                            Some(format!(
                                "Provide a '{}' value for key '{}'",
                                field.ty, field.name
                            )),
                        ));
                    }
                }
                None => {
                    if !field.has_default && !field.ty.is_optional() {
                        self.diags.push(Diagnostic::error(
                            dict_pos.line,
                            dict_pos.column,
                            ErrorCode::E004,
                            format!(
                                "Missing required field '{}' (type '{}') for '{}'",
                                field.name, field.ty, exp_shape.name
                            ),
                            Some(format!(
                                "Add \"{}\": <{}> to the object literal",
                                field.name, field.ty
                            )),
                        ));
                    }
                }
            }
        }
    }

    fn infer_expr(&mut self, expr: &Expr, expected: Option<&PysType>) -> PysType {
        match expr {
            Expr::NumberLiteral(n) => match &n.value {
                ast::Number::Int(_) => PysType::Int,
                ast::Number::Float(_) => PysType::Float,
                ast::Number::Complex { .. } => PysType::Any,
            },
            Expr::BooleanLiteral(_) => PysType::Bool,
            Expr::StringLiteral(_) | Expr::FString(_) => PysType::Str,
            Expr::BytesLiteral(_) => PysType::Bytes,
            Expr::NoneLiteral(_) => PysType::NoneType,
            Expr::Name(n) => {
                if let Some(b) = self.env.lookup(n.id.as_str()) {
                    b.ty.clone()
                } else {
                    if self.strict_mode {
                        let pos = self
                            .sm
                            .byte_to_pos(self.source, usize::from(n.range().start()));
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E005,
                            format!("Undefined symbol '{}'", n.id),
                            Some(format!("Declare '{}' before use or import it", n.id)),
                        ));
                    }
                    PysType::Any
                }
            }
            Expr::List(l) => {
                if l.elts.is_empty() {
                    if let Some(PysType::List(inner)) = expected {
                        PysType::List(inner.clone())
                    } else {
                        PysType::List(Box::new(PysType::Any))
                    }
                } else {
                    let elem_tys: Vec<PysType> =
                        l.elts.iter().map(|e| self.infer_expr(e, None)).collect();
                    PysType::List(Box::new(PysType::union(elem_tys)))
                }
            }
            Expr::Set(s) => {
                let elem_tys: Vec<PysType> =
                    s.elts.iter().map(|e| self.infer_expr(e, None)).collect();
                PysType::Set(Box::new(PysType::union(elem_tys)))
            }
            Expr::Tuple(t) => {
                let ts = t.elts.iter().map(|e| self.infer_expr(e, None)).collect();
                PysType::Tuple(ts)
            }
            Expr::Dict(d) => {
                if let Some(PysType::Object(exp_shape)) = expected {
                    self.validate_dict_literal_against_shape(d, exp_shape);
                    return PysType::Object(exp_shape.clone());
                }
                let mut fields = Vec::new();
                let mut all_str_keys = !d.items.is_empty();
                let mut k_tys = Vec::new();
                let mut v_tys = Vec::new();
                for item in &d.items {
                    let vt = self.infer_expr(&item.value, None);
                    v_tys.push(vt.clone());
                    if let Some(k) = &item.key {
                        let kt = self.infer_expr(k, None);
                        k_tys.push(kt);
                        if let Expr::StringLiteral(sl) = k {
                            fields.push(FieldSig {
                                name: sl.value.to_str().to_string(),
                                ty: vt,
                                has_default: false,
                                doc: None,
                            });
                        } else {
                            all_str_keys = false;
                        }
                    } else {
                        all_str_keys = false;
                    }
                }
                if all_str_keys {
                    PysType::Object(ObjectShape {
                        name: "<dict-literal>".to_string(),
                        is_inline: true,
                        fields,
                    })
                } else {
                    PysType::Dict(
                        Box::new(PysType::union(k_tys)),
                        Box::new(PysType::union(v_tys)),
                    )
                }
            }
            Expr::BinOp(b) => {
                let lt = self.infer_expr(&b.left, None);
                let rt = self.infer_expr(&b.right, None);
                self.check_binop(&lt, b.op, &rt, usize::from(b.range().start()))
            }
            Expr::UnaryOp(u) => {
                let ot = self.infer_expr(&u.operand, None);
                match u.op {
                    UnaryOp::Not => PysType::Bool,
                    UnaryOp::USub | UnaryOp::UAdd | UnaryOp::Invert => ot,
                }
            }
            Expr::BoolOp(b) => {
                let ts: Vec<PysType> = b.values.iter().map(|v| self.infer_expr(v, None)).collect();
                if ts.iter().all(|t| matches!(t, PysType::Bool)) {
                    PysType::Bool
                } else {
                    PysType::union(ts)
                }
            }
            Expr::Compare(c) => {
                for op in &c.operands {
                    self.infer_expr(op, None);
                }
                PysType::Bool
            }
            Expr::If(i) => {
                self.infer_expr(&i.test, None);
                let bt = self.infer_expr(&i.body, expected);
                let et = self.infer_expr(&i.orelse, expected);
                PysType::union(vec![bt, et])
            }
            Expr::Subscript(s) => {
                // Handle generic call targets like `parse_json[User]` or `schema_of[User]`
                if let Expr::Name(n) = s.value.as_ref() {
                    if n.id.as_str() == "parse_json" {
                        let target = self.resolve_type_expr(&s.slice);
                        return PysType::Callable {
                            params: vec![PysType::Str],
                            ret: Box::new(target),
                        };
                    }
                    if n.id.as_str() == "schema_of" {
                        let _target = self.resolve_type_expr(&s.slice);
                        return PysType::Callable {
                            params: vec![],
                            ret: Box::new(PysType::Dict(
                                Box::new(PysType::Str),
                                Box::new(PysType::Any),
                            )),
                        };
                    }
                }
                let val_ty = self.infer_expr(&s.value, None);
                let is_slice = matches!(s.slice.as_ref(), Expr::Slice(_));
                let slice_ty = self.infer_expr(&s.slice, None);
                match val_ty {
                    PysType::List(t) => {
                        if is_slice {
                            PysType::List(t)
                        } else {
                            *t
                        }
                    }
                    PysType::I64Array => {
                        if is_slice {
                            PysType::I64Array
                        } else {
                            PysType::Int
                        }
                    }
                    PysType::F64Array => {
                        if is_slice {
                            PysType::F64Array
                        } else {
                            PysType::Float
                        }
                    }
                    PysType::Str => PysType::Str,
                    PysType::Bytes => {
                        if is_slice {
                            PysType::Bytes
                        } else {
                            PysType::Int
                        }
                    }
                    PysType::Dict(_, v) => *v,
                    PysType::Object(shape) => {
                        if let Expr::StringLiteral(sl) = s.slice.as_ref() {
                            let key = sl.value.to_str();
                            if let Some(field) = shape.get_field(key) {
                                field.ty.clone()
                            } else {
                                if self.strict_mode {
                                    let pos = self.sm.byte_to_pos(
                                        self.source,
                                        usize::from(s.slice.range().start()),
                                    );
                                    let avail: Vec<&str> =
                                        shape.fields.iter().map(|f| f.name.as_str()).collect();
                                    self.diags.push(Diagnostic::error(
                                        pos.line,
                                        pos.column,
                                        ErrorCode::E007,
                                        format!("Key '{}' does not exist on '{}'", key, shape.name),
                                        Some(format!("Available keys: {}", avail.join(", "))),
                                    ));
                                }
                                PysType::Any
                            }
                        } else {
                            if self.strict_mode && !matches!(slice_ty, PysType::Str | PysType::Any)
                            {
                                let pos = self
                                    .sm
                                    .byte_to_pos(self.source, usize::from(s.slice.range().start()));
                                self.diags.push(Diagnostic::error(
                                    pos.line,
                                    pos.column,
                                    ErrorCode::E007,
                                    format!(
                                        "Expected 'str' key for '{}', got '{}'",
                                        shape.name, slice_ty
                                    ),
                                    None,
                                ));
                            }
                            PysType::Any
                        }
                    }
                    PysType::Any | PysType::Unknown => PysType::Any,
                    other => {
                        if self.strict_mode {
                            let pos = self
                                .sm
                                .byte_to_pos(self.source, usize::from(s.range().start()));
                            self.diags.push(Diagnostic::error(
                                pos.line,
                                pos.column,
                                ErrorCode::E007,
                                format!("Type '{}' is not subscriptable", other),
                                None,
                            ));
                        }
                        PysType::Any
                    }
                }
            }
            Expr::Await(aw) => {
                let inner_ty = self.infer_expr(&aw.value, None);
                match inner_ty {
                    PysType::Awaitable(t) => *t,
                    PysType::Any | PysType::Unknown => PysType::Any,
                    other => {
                        if self.strict_mode {
                            let pos = self
                                .sm
                                .byte_to_pos(self.source, usize::from(aw.range().start()));
                            self.diags.push(Diagnostic::error(
                                pos.line,
                                pos.column,
                                ErrorCode::E001,
                                format!("Cannot await non-awaitable type '{}'", other),
                                Some(
                                    "Only await coroutines/async functions returning Awaitable[T]"
                                        .to_string(),
                                ),
                            ));
                        }
                        PysType::Any
                    }
                }
            }
            Expr::Call(c) => self.check_call(c),
            Expr::Attribute(a) => {
                let base_ty = self.infer_expr(&a.value, None);
                if let PysType::Class(cname) = base_ty {
                    if let Some(attrs) = self.env.classes.get(&cname) {
                        if let Some(t) = attrs.get(a.attr.as_str()) {
                            return t.clone();
                        }
                    }
                }
                PysType::Any
            }
            Expr::ListComp(lc) => {
                self.env.push_scope();
                for gen in &lc.generators {
                    let it = self.infer_expr(&gen.iter, None);
                    let elem = match it {
                        PysType::List(t) | PysType::Set(t) => *t,
                        PysType::I64Array => PysType::Int,
                        PysType::F64Array => PysType::Float,
                        _ => PysType::Any,
                    };
                    self.bind_loop_target(&gen.target, &elem);
                    for cond in &gen.ifs {
                        self.infer_expr(cond, None);
                    }
                }
                let elt_ty = self.infer_expr(&lc.elt, None);
                self.env.pop_scope();
                PysType::List(Box::new(elt_ty))
            }
            Expr::DictComp(dc) => {
                self.env.push_scope();
                for gen in &dc.generators {
                    self.infer_expr(&gen.iter, None);
                    self.bind_loop_target(&gen.target, &PysType::Any);
                    for cond in &gen.ifs {
                        self.infer_expr(cond, None);
                    }
                }
                let kt = dc
                    .key
                    .as_deref()
                    .map(|k| self.infer_expr(k, None))
                    .unwrap_or(PysType::Any);
                let vt = self.infer_expr(&dc.value, None);
                self.env.pop_scope();
                PysType::Dict(Box::new(kt), Box::new(vt))
            }
            Expr::Lambda(lam) => {
                self.env.push_scope();
                if let Some(params) = &lam.parameters {
                    for p in &params.args {
                        self.env.define(
                            p.parameter.name.to_string(),
                            VarBinding {
                                ty: PysType::Any,
                                is_explicit_annotation: false,
                                is_final: false,
                            },
                        );
                    }
                }
                let rt = self.infer_expr(&lam.body, None);
                self.env.pop_scope();
                PysType::Callable {
                    params: vec![],
                    ret: Box::new(rt),
                }
            }
            _ => PysType::Any,
        }
    }

    fn check_call(&mut self, c: &ast::ExprCall) -> PysType {
        let call_pos = self
            .sm
            .byte_to_pos(self.source, usize::from(c.range().start()));

        // Handle `parse_json[T](raw)` and `schema_of[T]()`
        if let Expr::Subscript(s) = c.func.as_ref() {
            if let Expr::Name(n) = s.value.as_ref() {
                if n.id.as_str() == "parse_json" {
                    let target_ty = self.resolve_type_expr(&s.slice);
                    for arg in &c.arguments.args {
                        let at = self.infer_expr(arg, Some(&PysType::Str));
                        if self.strict_mode && !at.is_assignable_to(&PysType::Str) {
                            let apos = self
                                .sm
                                .byte_to_pos(self.source, usize::from(arg.range().start()));
                            self.diags.push(Diagnostic::error(
                                apos.line,
                                apos.column,
                                ErrorCode::E001,
                                format!("parse_json expects 'str', got '{}'", at),
                                Some("Pass a JSON string to parse_json[T](...)".to_string()),
                            ));
                        }
                    }
                    return target_ty;
                }
                if n.id.as_str() == "schema_of" {
                    let _ = self.resolve_type_expr(&s.slice);
                    return PysType::Dict(Box::new(PysType::Str), Box::new(PysType::Any));
                }
            }
        }

        if let Expr::Name(fn_name) = c.func.as_ref() {
            let name = fn_name.id.as_str();
            self.current_fn_callees.insert(name.to_string());

            // Builtin typed return inference
            match name {
                "range" | "par_range" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, Some(&PysType::Int));
                    }
                    return PysType::List(Box::new(PysType::Int));
                }
                "len" | "int" | "ord" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return PysType::Int;
                }
                "float" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return PysType::Float;
                }
                "str" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return PysType::Str;
                }
                "bool" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return PysType::Bool;
                }
                "i64_array" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return PysType::I64Array;
                }
                "f64_array" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return PysType::F64Array;
                }
                "abs" => {
                    if let Some(arg) = c.arguments.args.first() {
                        return self.infer_expr(arg, None);
                    }
                    return PysType::Int;
                }
                "round" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    return if c.arguments.args.len() <= 1 {
                        PysType::Int
                    } else {
                        PysType::Float
                    };
                }
                "print" => {
                    for arg in &c.arguments.args {
                        self.infer_expr(arg, None);
                    }
                    for kw in &c.arguments.keywords {
                        self.infer_expr(&kw.value, None);
                    }
                    return PysType::NoneType;
                }
                _ => {}
            }

            // Interface constructor call: `User(name="Ada", age=30)`
            if let Some(shape) = self.env.interfaces.get(name).cloned() {
                for kw in &c.arguments.keywords {
                    if let Some(kname) = &kw.arg {
                        let exp = shape.get_field(kname.as_str()).map(|f| f.ty.clone());
                        let vt = self.infer_expr(&kw.value, exp.as_ref());
                        if self.strict_mode {
                            if let Some(exp_ty) = exp {
                                if !vt.is_assignable_to(&exp_ty) {
                                    let pos = self.sm.byte_to_pos(
                                        self.source,
                                        usize::from(kw.value.range().start()),
                                    );
                                    self.diags.push(Diagnostic::error(
                                        pos.line,
                                        pos.column,
                                        ErrorCode::E004,
                                        format!(
                                            "Field '{}' of '{}' expects '{}', got '{}'",
                                            kname, shape.name, exp_ty, vt
                                        ),
                                        None,
                                    ));
                                }
                            } else {
                                let pos = self
                                    .sm
                                    .byte_to_pos(self.source, usize::from(kw.range().start()));
                                self.diags.push(Diagnostic::error(
                                    pos.line,
                                    pos.column,
                                    ErrorCode::E004,
                                    format!(
                                        "Unknown field '{}' for interface '{}'",
                                        kname, shape.name
                                    ),
                                    None,
                                ));
                            }
                        }
                    }
                }
                for arg in &c.arguments.args {
                    self.infer_expr(arg, None);
                }
                return PysType::Object(shape);
            }

            // User-defined function call
            if let Some(sig) = self.env.functions.get(name).cloned() {
                let required_count = sig.params.iter().filter(|p| !p.has_default).count();
                let max_count = sig.params.len();
                let total_passed = c.arguments.args.len() + c.arguments.keywords.len();

                if self.strict_mode
                    && !sig.is_variadic
                    && !sig.has_kwargs
                    && (total_passed < required_count || total_passed > max_count)
                {
                    self.diags.push(Diagnostic::error(
                        call_pos.line,
                        call_pos.column,
                        ErrorCode::E006,
                        format!(
                            "Function '{}' expects {} to {} argument(s), got {}",
                            name, required_count, max_count, total_passed
                        ),
                        None,
                    ));
                }

                let mut any_untrusted_arg = false;
                for (i, arg) in c.arguments.args.iter().enumerate() {
                    let exp = sig.params.get(i).map(|p| &p.ty);
                    let at = self.infer_expr(arg, exp);
                    if matches!(at, PysType::Any | PysType::Unknown) {
                        any_untrusted_arg = true;
                    }
                    if self.strict_mode {
                        if let Some(exp_ty) = exp {
                            self.validate_assignment_value(
                                arg,
                                &at,
                                exp_ty,
                                usize::from(arg.range().start()),
                            );
                        }
                    }
                }
                for kw in &c.arguments.keywords {
                    let exp = kw.arg.as_ref().and_then(|k| {
                        sig.params
                            .iter()
                            .find(|p| p.name == k.as_str())
                            .map(|p| &p.ty)
                    });
                    let at = self.infer_expr(&kw.value, exp);
                    if matches!(at, PysType::Any | PysType::Unknown) {
                        any_untrusted_arg = true;
                    }
                    if self.strict_mode {
                        if let Some(exp_ty) = exp {
                            self.validate_assignment_value(
                                &kw.value,
                                &at,
                                exp_ty,
                                usize::from(kw.value.range().start()),
                            );
                        }
                    }
                }

                let trust = if self.strict_mode && !any_untrusted_arg {
                    CallTrust::VerifiedInternal
                } else {
                    CallTrust::UntrustedBoundary
                };
                self.call_sites.push(HirCallSite {
                    caller: self.current_fn_name.clone(),
                    callee: name.to_string(),
                    line: call_pos.line,
                    trust,
                });

                return if sig.return_type == PysType::Unknown {
                    PysType::Any
                } else {
                    sig.return_type
                };
            }
        }

        // General callable expression
        let callee_ty = self.infer_expr(&c.func, None);
        for arg in &c.arguments.args {
            self.infer_expr(arg, None);
        }
        for kw in &c.arguments.keywords {
            self.infer_expr(&kw.value, None);
        }
        match callee_ty {
            PysType::Callable { ret, .. } => *ret,
            PysType::Class(cname) => PysType::Class(cname),
            _ => PysType::Any,
        }
    }

    fn check_binop(
        &mut self,
        lt: &PysType,
        op: Operator,
        rt: &PysType,
        byte_offset: usize,
    ) -> PysType {
        if matches!(lt, PysType::Any | PysType::Unknown)
            || matches!(rt, PysType::Any | PysType::Unknown)
        {
            return PysType::Any;
        }
        match op {
            Operator::Add => {
                if lt.is_numeric() && rt.is_numeric() {
                    if matches!(lt, PysType::Float) || matches!(rt, PysType::Float) {
                        PysType::Float
                    } else {
                        PysType::Int
                    }
                } else if *lt == PysType::Str && *rt == PysType::Str {
                    PysType::Str
                } else if let (PysType::List(a), PysType::List(b)) = (lt, rt) {
                    PysType::List(Box::new(PysType::union(vec![(**a).clone(), (**b).clone()])))
                } else {
                    if self.strict_mode {
                        let pos = self.sm.byte_to_pos(self.source, byte_offset);
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E001,
                            format!("Unsupported operand types for '+': '{}' and '{}'", lt, rt),
                            Some(
                                "Convert operands to compatible types (e.g. str(...) or int(...))"
                                    .to_string(),
                            ),
                        ));
                    }
                    PysType::Any
                }
            }
            Operator::Sub | Operator::Mult | Operator::FloorDiv | Operator::Mod | Operator::Pow => {
                if op == Operator::Mult {
                    if (*lt == PysType::Str && *rt == PysType::Int)
                        || (*lt == PysType::Int && *rt == PysType::Str)
                    {
                        return PysType::Str;
                    }
                    if let (PysType::List(inner), PysType::Int) = (lt, rt) {
                        return PysType::List(inner.clone());
                    }
                    if let (PysType::Int, PysType::List(inner)) = (lt, rt) {
                        return PysType::List(inner.clone());
                    }
                }
                if lt.is_numeric() && rt.is_numeric() {
                    if matches!(lt, PysType::Float) || matches!(rt, PysType::Float) {
                        PysType::Float
                    } else {
                        PysType::Int
                    }
                } else {
                    if self.strict_mode {
                        let pos = self.sm.byte_to_pos(self.source, byte_offset);
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E001,
                            format!("Unsupported numeric operands: '{}' and '{}'", lt, rt),
                            None,
                        ));
                    }
                    PysType::Any
                }
            }
            Operator::Div => {
                if lt.is_numeric() && rt.is_numeric() {
                    PysType::Float
                } else {
                    if self.strict_mode {
                        let pos = self.sm.byte_to_pos(self.source, byte_offset);
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E001,
                            format!("Unsupported operands for '/': '{}' and '{}'", lt, rt),
                            None,
                        ));
                    }
                    PysType::Float
                }
            }
            Operator::LShift
            | Operator::RShift
            | Operator::BitAnd
            | Operator::BitOr
            | Operator::BitXor => {
                if matches!(lt, PysType::Int | PysType::Bool)
                    && matches!(rt, PysType::Int | PysType::Bool)
                {
                    PysType::Int
                } else {
                    if self.strict_mode {
                        let pos = self.sm.byte_to_pos(self.source, byte_offset);
                        self.diags.push(Diagnostic::error(
                            pos.line,
                            pos.column,
                            ErrorCode::E001,
                            format!(
                                "Bitwise operation requires 'int', got '{}' and '{}'",
                                lt, rt
                            ),
                            None,
                        ));
                    }
                    PysType::Int
                }
            }
            Operator::MatMult => PysType::Any,
        }
    }

    /// Resolve any Python/PyStrict type annotation expression, including native `Expr::Dict` inline shapes
    /// (`{ name: str, age: int }` and `{"from": str, "class": str}`)!
    fn resolve_type_expr(&mut self, expr: &Expr) -> PysType {
        match expr {
            Expr::Name(n) => match n.id.as_str() {
                "int" => PysType::Int,
                "float" => PysType::Float,
                "bool" => PysType::Bool,
                "str" => PysType::Str,
                "bytes" => PysType::Bytes,
                "None" => PysType::NoneType,
                "Any" => PysType::Any,
                "i64_array" => PysType::I64Array,
                "f64_array" => PysType::F64Array,
                other => {
                    if let Some(shape) = self.env.interfaces.get(other) {
                        PysType::Object(shape.clone())
                    } else {
                        PysType::Class(other.to_string())
                    }
                }
            },
            Expr::NoneLiteral(_) => PysType::NoneType,
            Expr::BinOp(b) if b.op == Operator::BitOr => {
                let l = self.resolve_type_expr(&b.left);
                let r = self.resolve_type_expr(&b.right);
                PysType::union(vec![l, r])
            }
            Expr::Subscript(s) => {
                if let Expr::Name(base) = s.value.as_ref() {
                    match base.id.as_str() {
                        "list" | "List" => {
                            PysType::List(Box::new(self.resolve_type_expr(&s.slice)))
                        }
                        "set" | "Set" => PysType::Set(Box::new(self.resolve_type_expr(&s.slice))),
                        "Optional" => PysType::optional(self.resolve_type_expr(&s.slice)),
                        "Final" => self.resolve_type_expr(&s.slice),
                        "Union" => {
                            if let Expr::Tuple(t) = s.slice.as_ref() {
                                let ts = t.elts.iter().map(|e| self.resolve_type_expr(e)).collect();
                                PysType::union(ts)
                            } else {
                                self.resolve_type_expr(&s.slice)
                            }
                        }
                        "dict" | "Dict" => {
                            if let Expr::Tuple(t) = s.slice.as_ref() {
                                if t.elts.len() == 2 {
                                    let k = self.resolve_type_expr(&t.elts[0]);
                                    let v = self.resolve_type_expr(&t.elts[1]);
                                    return PysType::Dict(Box::new(k), Box::new(v));
                                }
                            }
                            PysType::Dict(Box::new(PysType::Any), Box::new(PysType::Any))
                        }
                        "tuple" | "Tuple" => {
                            if let Expr::Tuple(t) = s.slice.as_ref() {
                                let ts = t.elts.iter().map(|e| self.resolve_type_expr(e)).collect();
                                PysType::Tuple(ts)
                            } else {
                                PysType::Tuple(vec![self.resolve_type_expr(&s.slice)])
                            }
                        }
                        "Callable" => {
                            if let Expr::Tuple(t) = s.slice.as_ref() {
                                if t.elts.len() == 2 {
                                    let params = match &t.elts[0] {
                                        Expr::List(l) => l
                                            .elts
                                            .iter()
                                            .map(|e| self.resolve_type_expr(e))
                                            .collect(),
                                        _ => vec![],
                                    };
                                    let ret = self.resolve_type_expr(&t.elts[1]);
                                    return PysType::Callable {
                                        params,
                                        ret: Box::new(ret),
                                    };
                                }
                            }
                            PysType::Callable {
                                params: vec![],
                                ret: Box::new(PysType::Any),
                            }
                        }
                        other => PysType::Class(other.to_string()),
                    }
                } else {
                    PysType::Any
                }
            }
            // Native `.pys` inline structural object type: `{ name: str, age: int }` or `{"from": str}`!
            Expr::Dict(d) => {
                let mut fields = Vec::new();
                let mut key_sig = String::new();
                for item in &d.items {
                    let field_name = match &item.key {
                        Some(Expr::Name(n)) => n.id.to_string(),
                        Some(Expr::StringLiteral(sl)) => sl.value.to_str().to_string(),
                        _ => continue,
                    };
                    let field_ty = self.resolve_type_expr(&item.value);
                    key_sig.push_str(&format!("{}:{};", field_name, field_ty));
                    fields.push(FieldSig {
                        name: field_name,
                        ty: field_ty,
                        has_default: false,
                        doc: None,
                    });
                }
                let shape_name = format!("_PysObj_{}", &sha256_hex(key_sig.as_bytes())[..8]);
                let shape = ObjectShape {
                    name: shape_name.clone(),
                    is_inline: true,
                    fields,
                };
                self.env
                    .interfaces
                    .insert(shape_name.clone(), shape.clone());
                self.inline_shape_spans.push(InlineShapeSpan {
                    start_byte: usize::from(d.range().start()),
                    end_byte: usize::from(d.range().end()),
                    shape_name,
                    shape: shape.clone(),
                });
                PysType::Object(shape)
            }
            Expr::StringLiteral(sl) => {
                // Forward-reference string annotation e.g. `"User"`
                let s = sl.value.to_str();
                if let Some(shape) = self.env.interfaces.get(s) {
                    PysType::Object(shape.clone())
                } else {
                    PysType::Class(s.to_string())
                }
            }
            _ => PysType::Any,
        }
    }

    fn extract_is_not_none_var(&self, test: &Expr) -> Option<(String, PysType)> {
        if let Expr::Compare(c) = test {
            if c.ops.len() == 1
                && c.ops[0] == CmpOp::IsNot
                && matches!(c.comparators().first(), Some(Expr::NoneLiteral(_)))
            {
                if let Some(Expr::Name(n)) = c.operands.first() {
                    if let Some(b) = self.env.lookup(n.id.as_str()) {
                        if b.ty.is_optional() {
                            return Some((n.id.to_string(), b.ty.strip_none()));
                        }
                    }
                }
            }
        }
        None
    }

    fn extract_isinstance_narrow(&mut self, test: &Expr) -> Option<(String, PysType, PysType)> {
        if let Expr::Call(c) = test {
            if matches!(c.func.as_ref(), Expr::Name(n) if n.id.as_str() == "isinstance")
                && c.arguments.args.len() == 2
            {
                if let Expr::Name(var) = &c.arguments.args[0] {
                    let existing = self.env.lookup(var.id.as_str())?.ty.clone();
                    let target_ty = match &c.arguments.args[1] {
                        Expr::Tuple(t) => {
                            let ts = t.elts.iter().map(|e| self.resolve_type_expr(e)).collect();
                            PysType::union(ts)
                        }
                        other => self.resolve_type_expr(other),
                    };
                    let remaining = match &target_ty {
                        PysType::Union(ts) => {
                            let mut cur = existing.clone();
                            for t in ts {
                                cur = cur.subtract(t);
                            }
                            cur
                        }
                        single => existing.subtract(single),
                    };
                    return Some((var.id.to_string(), target_ty, remaining));
                }
            }
        }
        None
    }

    fn extract_is_none_var(&self, test: &Expr) -> Option<(String, PysType)> {
        if let Expr::Compare(c) = test {
            if c.ops.len() == 1
                && c.ops[0] == CmpOp::Is
                && matches!(c.comparators().first(), Some(Expr::NoneLiteral(_)))
            {
                if let Some(Expr::Name(n)) = c.operands.first() {
                    if let Some(b) = self.env.lookup(n.id.as_str()) {
                        if b.ty.is_optional() {
                            return Some((n.id.to_string(), b.ty.strip_none()));
                        }
                    }
                }
            }
        }
        None
    }
}
