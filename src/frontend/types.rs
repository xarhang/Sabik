use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap};
use std::fmt;

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FieldSig {
    pub name: String,
    pub ty: PysType,
    pub has_default: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub doc: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ObjectShape {
    /// Named `interface` (e.g. `User`) or synthesized inline ID (`_PysObj_<hash8>`).
    pub name: String,
    pub is_inline: bool,
    pub fields: Vec<FieldSig>,
}

impl ObjectShape {
    pub fn get_field(&self, key: &str) -> Option<&FieldSig> {
        self.fields.iter().find(|f| f.name == key)
    }

    pub fn is_all_native_scalars(&self) -> bool {
        !self.fields.is_empty()
            && self
                .fields
                .iter()
                .all(|f| matches!(f.ty, PysType::Int | PysType::Float | PysType::Bool))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct ParamSig {
    pub name: String,
    pub ty: PysType,
    pub has_default: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct FunctionSig {
    pub name: String,
    pub params: Vec<ParamSig>,
    pub return_type: PysType,
    pub is_variadic: bool,
    pub has_kwargs: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum PysType {
    Int,
    Float,
    Bool,
    Str,
    Bytes,
    NoneType,
    Any,
    Unknown,
    Never,
    I64Array,
    F64Array,
    List(Box<PysType>),
    Set(Box<PysType>),
    Dict(Box<PysType>, Box<PysType>),
    Tuple(Vec<PysType>),
    Union(Vec<PysType>),
    Callable {
        params: Vec<PysType>,
        ret: Box<PysType>,
    },
    Awaitable(Box<PysType>),
    Object(ObjectShape),
    Class(String),
    Module(String),
    TypeVar(String),
}

impl PysType {
    pub fn optional(inner: PysType) -> Self {
        Self::union(vec![inner, PysType::NoneType])
    }

    pub fn union(items: Vec<PysType>) -> Self {
        let mut flat: Vec<PysType> = Vec::new();
        for item in items {
            match item {
                PysType::Union(sub) => {
                    for s in sub {
                        if !flat.contains(&s) {
                            flat.push(s);
                        }
                    }
                }
                PysType::Never => {}
                other => {
                    if !flat.contains(&other) {
                        flat.push(other);
                    }
                }
            }
        }
        if flat.is_empty() {
            PysType::NoneType
        } else if flat.len() == 1 {
            flat.remove(0)
        } else {
            PysType::Union(flat)
        }
    }

    pub fn is_optional(&self) -> bool {
        match self {
            PysType::NoneType => true,
            PysType::Union(items) => items.contains(&PysType::NoneType),
            _ => false,
        }
    }

    /// Remove `NoneType` after a `if x is not None:` narrowing check.
    pub fn strip_none(&self) -> PysType {
        self.subtract(&PysType::NoneType)
    }

    /// Remove a narrowed type variant from a Union (used for `else` / early-return narrowing).
    pub fn subtract(&self, removed: &PysType) -> PysType {
        match self {
            PysType::Union(items) => {
                let remaining: Vec<PysType> =
                    items.iter().filter(|t| *t != removed).cloned().collect();
                if remaining.is_empty() {
                    self.clone()
                } else {
                    PysType::union(remaining)
                }
            }
            other => other.clone(),
        }
    }

    pub fn is_numeric(&self) -> bool {
        matches!(self, PysType::Int | PysType::Float | PysType::Bool)
    }

    pub fn is_native_scalar(&self) -> bool {
        matches!(self, PysType::Int | PysType::Float | PysType::Bool)
    }

    /// Check whether a value of type `self` can be assigned/passed where `expected` is required.
    pub fn is_assignable_to(&self, expected: &PysType) -> bool {
        if matches!(self, PysType::Any | PysType::Unknown | PysType::Never)
            || matches!(expected, PysType::Any | PysType::Unknown)
        {
            return true;
        }
        if self == expected {
            return true;
        }
        // Python subtyping: bool <: int, int <: float
        if matches!(self, PysType::Bool) && matches!(expected, PysType::Int | PysType::Float) {
            return true;
        }
        if matches!(self, PysType::Int) && matches!(expected, PysType::Float) {
            return true;
        }
        if let PysType::TypeVar(_) = expected {
            return true;
        }
        if let PysType::TypeVar(_) = self {
            return true;
        }
        if let PysType::Union(exp_items) = expected {
            if let PysType::Union(src_items) = self {
                return src_items.iter().all(|s| s.is_assignable_to(expected));
            }
            return exp_items.iter().any(|e| self.is_assignable_to(e));
        }
        if let PysType::Union(src_items) = self {
            return src_items.iter().all(|s| s.is_assignable_to(expected));
        }

        match (self, expected) {
            (PysType::List(a), PysType::List(b)) => a.is_assignable_to(b),
            (PysType::Set(a), PysType::Set(b)) => a.is_assignable_to(b),
            (PysType::Dict(k1, v1), PysType::Dict(k2, v2)) => {
                k1.is_assignable_to(k2) && v1.is_assignable_to(v2)
            }
            (PysType::Tuple(a), PysType::Tuple(b)) => {
                a.len() == b.len() && a.iter().zip(b.iter()).all(|(x, y)| x.is_assignable_to(y))
            }
            // Structural compatibility between two ObjectShapes (interface or inline {k: T})
            (PysType::Object(src), PysType::Object(exp)) => {
                for f in &exp.fields {
                    match src.get_field(&f.name) {
                        Some(sf) => {
                            if !sf.ty.is_assignable_to(&f.ty) {
                                return false;
                            }
                        }
                        None => {
                            if !f.has_default && !f.ty.is_optional() {
                                return false;
                            }
                        }
                    }
                }
                true
            }
            // ObjectShape is structurally compatible with Dict[str, V] when all field types match V
            (PysType::Object(src), PysType::Dict(k, v)) => {
                matches!(**k, PysType::Str | PysType::Any)
                    && (matches!(**v, PysType::Any | PysType::Unknown)
                        || src.fields.iter().all(|f| f.ty.is_assignable_to(v)))
            }
            (PysType::Callable { .. }, PysType::Callable { .. }) => true,
            (PysType::Awaitable(a), PysType::Awaitable(b)) => a.is_assignable_to(b),
            (PysType::Class(a), PysType::Class(b)) => a == b || b == "object",
            _ => false,
        }
    }

    pub fn canonical_python_annotation(&self) -> String {
        match self {
            PysType::Int => "int".to_string(),
            PysType::Float => "float".to_string(),
            PysType::Bool => "bool".to_string(),
            PysType::Str => "str".to_string(),
            PysType::Bytes => "bytes".to_string(),
            PysType::NoneType => "None".to_string(),
            PysType::Any | PysType::Unknown => "Any".to_string(),
            PysType::Never => "Never".to_string(),
            PysType::I64Array => "array".to_string(),
            PysType::F64Array => "array".to_string(),
            PysType::List(t) => format!("list[{}]", t.canonical_python_annotation()),
            PysType::Set(t) => format!("set[{}]", t.canonical_python_annotation()),
            PysType::Dict(k, v) => format!(
                "dict[{}, {}]",
                k.canonical_python_annotation(),
                v.canonical_python_annotation()
            ),
            PysType::Tuple(ts) => {
                let inner: Vec<String> =
                    ts.iter().map(|t| t.canonical_python_annotation()).collect();
                format!("tuple[{}]", inner.join(", "))
            }
            PysType::Union(ts) => {
                let inner: Vec<String> =
                    ts.iter().map(|t| t.canonical_python_annotation()).collect();
                inner.join(" | ")
            }
            PysType::Callable { params, ret } => {
                let ps: Vec<String> = params
                    .iter()
                    .map(|p| p.canonical_python_annotation())
                    .collect();
                format!(
                    "Callable[[{}], {}]",
                    ps.join(", "),
                    ret.canonical_python_annotation()
                )
            }
            PysType::Awaitable(inner) => {
                format!("Awaitable[{}]", inner.canonical_python_annotation())
            }
            PysType::Object(shape) => shape.name.clone(),
            PysType::Class(name) => name.clone(),
            PysType::Module(_) => "Any".to_string(),
            PysType::TypeVar(name) => name.clone(),
        }
    }
}

impl fmt::Display for PysType {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PysType::I64Array => write!(f, "i64_array"),
            PysType::F64Array => write!(f, "f64_array"),
            PysType::Object(shape) if shape.is_inline => {
                let fields: Vec<String> = shape
                    .fields
                    .iter()
                    .map(|fd| format!("{}: {}", fd.name, fd.ty))
                    .collect();
                write!(f, "{{ {} }}", fields.join(", "))
            }
            other => write!(f, "{}", other.canonical_python_annotation()),
        }
    }
}

#[derive(Debug, Clone)]
pub struct VarBinding {
    pub ty: PysType,
    pub is_explicit_annotation: bool,
    pub is_final: bool,
}

/// Lexical scope stack for type checking.
#[derive(Debug, Clone)]
pub struct TypeEnv {
    scopes: Vec<HashMap<String, VarBinding>>,
    pub interfaces: BTreeMap<String, ObjectShape>,
    pub functions: BTreeMap<String, FunctionSig>,
    pub classes: BTreeMap<String, BTreeMap<String, PysType>>,
}

impl TypeEnv {
    pub fn with_prelude() -> Self {
        let mut root = HashMap::new();
        // Auto-prelude builtins & typing constructs
        for builtin_fn in [
            "print",
            "len",
            "range",
            "par_range",
            "enumerate",
            "zip",
            "min",
            "max",
            "sum",
            "abs",
            "round",
            "int",
            "float",
            "str",
            "bool",
            "bytes",
            "bytearray",
            "memoryview",
            "list",
            "dict",
            "set",
            "tuple",
            "isinstance",
            "type",
            "sorted",
            "reversed",
            "any",
            "all",
            "map",
            "filter",
            "open",
            "input",
            "repr",
            "id",
            "hash",
            "ord",
            "chr",
            "hex",
            "bin",
            "oct",
            "pow",
            "divmod",
            "hasattr",
            "getattr",
            "setattr",
            "callable",
            "iter",
            "next",
            "super",
            "globals",
            "locals",
            "vars",
            "dir",
            "format",
            "eval",
            "exec",
            "ValueError",
            "TypeError",
            "KeyError",
            "IndexError",
            "RuntimeError",
            "Exception",
            "ZeroDivisionError",
            "PermissionError",
            "FileNotFoundError",
            "AssertionError",
            "StopIteration",
            "AttributeError",
            "NotImplementedError",
            "Any",
            "Optional",
            "Union",
            "Callable",
            "Final",
            "TypedDict",
            "dataclass",
            "i64_array",
            "f64_array",
            "parse_json",
            "schema_of",
            "pure",
            "allow",
            "fast_math",
            "__name__",
            "__file__",
            "True",
            "False",
            "None",
        ] {
            root.insert(
                builtin_fn.to_string(),
                VarBinding {
                    ty: PysType::Any,
                    is_explicit_annotation: false,
                    is_final: true,
                },
            );
        }

        Self {
            scopes: vec![root],
            interfaces: BTreeMap::new(),
            functions: BTreeMap::new(),
            classes: BTreeMap::new(),
        }
    }

    pub fn push_scope(&mut self) {
        self.scopes.push(HashMap::new());
    }

    pub fn pop_scope(&mut self) {
        if self.scopes.len() > 1 {
            self.scopes.pop();
        }
    }

    pub fn define(&mut self, name: impl Into<String>, binding: VarBinding) {
        if let Some(top) = self.scopes.last_mut() {
            top.insert(name.into(), binding);
        }
    }

    pub fn lookup(&self, name: &str) -> Option<&VarBinding> {
        for scope in self.scopes.iter().rev() {
            if let Some(b) = scope.get(name) {
                return Some(b);
            }
        }
        None
    }

    pub fn lookup_current_scope(&self, name: &str) -> Option<&VarBinding> {
        self.scopes.last().and_then(|s| s.get(name))
    }
}
