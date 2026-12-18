use crate::frontend::parser::parse_module_py314;
use crate::frontend::preprocessor::preprocess_pys;
use crate::frontend::types::{FunctionSig, ObjectShape, ParamSig, PysType};
use crate::project::cache_db::sha256_hex;
use crate::project::config::resolve_site_packages;
use ruff_python_ast::{Expr, Stmt};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default)]
pub struct ModuleExportStub {
    pub path: PathBuf,
    pub sig_sha256: String,
    pub functions: BTreeMap<String, FunctionSig>,
    pub interfaces: BTreeMap<String, ObjectShape>,
    pub variables: BTreeMap<String, PysType>,
}

/// On-demand `.pys` / `.py` / `.pyi` & `.venv` site-packages signature resolver.
#[derive(Debug, Clone)]
pub struct StubLoader {
    current_dir: PathBuf,
    project_root: PathBuf,
    site_packages: Vec<PathBuf>,
}

impl StubLoader {
    pub fn new(current_dir: PathBuf, project_root: PathBuf) -> Self {
        let site_packages = resolve_site_packages(&project_root);
        Self {
            current_dir,
            project_root,
            site_packages,
        }
    }

    /// Resolve an imported module name (e.g., `models` or `pkg.models`) to a `.pys`, `.pyi`, or `.py` file.
    pub fn find_module_file(&self, module_name: &str) -> Option<PathBuf> {
        let rel_path = module_name.replace('.', "/");
        let mut search_roots = vec![self.current_dir.clone(), self.project_root.clone()];
        search_roots.extend(self.site_packages.iter().cloned());

        for root in search_roots {
            for ext in ["pys", "pyi", "py"] {
                let candidate = root.join(format!("{rel_path}.{ext}"));
                if candidate.is_file() {
                    return Some(candidate);
                }
                let pkg_init = root.join(&rel_path).join(format!("__init__.{ext}"));
                if pkg_init.is_file() {
                    return Some(pkg_init);
                }
            }
        }
        None
    }

    /// Parse only top-level exported signatures (functions, interfaces, typed variables) from a module.
    pub fn load_module_stub(&self, module_name: &str) -> Option<ModuleExportStub> {
        let path = self.find_module_file(module_name)?;
        let raw = std::fs::read_to_string(&path).ok()?;
        let is_pys = path
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.eq_ignore_ascii_case("pys"))
            .unwrap_or(false);
        let pre = if is_pys {
            preprocess_pys(&raw)
        } else {
            crate::frontend::preprocessor::PreprocessOutput::identity(&raw)
        };
        let parsed = parse_module_py314(&pre.lowered_source, &raw).ok()?;

        let mut stub = ModuleExportStub {
            path,
            ..Default::default()
        };

        let mut sig_buf = String::new();
        for stmt in &parsed.module.body {
            match stmt {
                Stmt::FunctionDef(f) => {
                    let params: Vec<ParamSig> = f
                        .parameters
                        .args
                        .iter()
                        .map(|p| ParamSig {
                            name: p.parameter.name.to_string(),
                            ty: p
                                .parameter
                                .annotation
                                .as_deref()
                                .map(quick_resolve_type)
                                .unwrap_or(PysType::Any),
                            has_default: p.default.is_some(),
                        })
                        .collect();
                    let ret = f
                        .returns
                        .as_deref()
                        .map(quick_resolve_type)
                        .unwrap_or(PysType::Any);
                    sig_buf.push_str(&format!("def {}->{};", f.name, ret));
                    stub.functions.insert(
                        f.name.to_string(),
                        FunctionSig {
                            name: f.name.to_string(),
                            params,
                            return_type: ret,
                            is_variadic: f.parameters.vararg.is_some(),
                            has_kwargs: f.parameters.kwarg.is_some(),
                        },
                    );
                }
                Stmt::ClassDef(c) => {
                    let mut fields = Vec::new();
                    for body_stmt in &c.body {
                        if let Stmt::AnnAssign(aa) = body_stmt {
                            if let Expr::Name(n) = aa.target.as_ref() {
                                let ty = quick_resolve_type(&aa.annotation);
                                fields.push(crate::frontend::types::FieldSig {
                                    name: n.id.to_string(),
                                    ty,
                                    has_default: aa.value.is_some(),
                                    doc: None,
                                });
                            }
                        }
                    }
                    let shape = ObjectShape {
                        name: c.name.to_string(),
                        is_inline: false,
                        fields,
                    };
                    sig_buf.push_str(&format!("class {}:{};", c.name, shape.fields.len()));
                    stub.interfaces.insert(c.name.to_string(), shape);
                }
                Stmt::AnnAssign(aa) => {
                    if let Expr::Name(n) = aa.target.as_ref() {
                        let ty = quick_resolve_type(&aa.annotation);
                        sig_buf.push_str(&format!("var {}:{};", n.id, ty));
                        stub.variables.insert(n.id.to_string(), ty);
                    }
                }
                _ => {}
            }
        }
        stub.sig_sha256 = sha256_hex(sig_buf.as_bytes());
        Some(stub)
    }

    pub fn current_dir(&self) -> &Path {
        &self.current_dir
    }
}

fn quick_resolve_type(expr: &Expr) -> PysType {
    match expr {
        Expr::Name(n) => match n.id.as_str() {
            "int" => PysType::Int,
            "float" => PysType::Float,
            "bool" => PysType::Bool,
            "str" => PysType::Str,
            "bytes" => PysType::Bytes,
            "None" => PysType::NoneType,
            "i64_array" => PysType::I64Array,
            "f64_array" => PysType::F64Array,
            "Any" => PysType::Any,
            other => PysType::Class(other.to_string()),
        },
        Expr::NoneLiteral(_) => PysType::NoneType,
        Expr::BinOp(b) => PysType::union(vec![
            quick_resolve_type(&b.left),
            quick_resolve_type(&b.right),
        ]),
        Expr::Subscript(s) => {
            if let Expr::Name(base) = s.value.as_ref() {
                match base.id.as_str() {
                    "list" | "List" => PysType::List(Box::new(quick_resolve_type(&s.slice))),
                    "set" | "Set" => PysType::Set(Box::new(quick_resolve_type(&s.slice))),
                    "Optional" => PysType::optional(quick_resolve_type(&s.slice)),
                    _ => PysType::Any,
                }
            } else {
                PysType::Any
            }
        }
        _ => PysType::Any,
    }
}
