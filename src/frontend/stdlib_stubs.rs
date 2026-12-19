use crate::frontend::stubs::ModuleExportStub;
use crate::frontend::types::{FunctionSig, MethodKind, ParamSig, PysType};
use std::collections::BTreeMap;

fn p(name: &str, ty: PysType, has_default: bool) -> ParamSig {
    ParamSig {
        name: name.to_string(),
        ty,
        has_default,
    }
}

fn fn_sig(
    name: &str,
    params: Vec<ParamSig>,
    ret: PysType,
    is_variadic: bool,
    has_kwargs: bool,
) -> FunctionSig {
    FunctionSig {
        name: name.to_string(),
        params,
        return_type: ret,
        is_variadic,
        has_kwargs,
        vararg_ty: None,
        kwarg_ty: None,
        method_kind: MethodKind::Instance,
    }
}

fn insert_fn(
    stub: &mut ModuleExportStub,
    name: &str,
    params: Vec<ParamSig>,
    ret: PysType,
    is_variadic: bool,
    has_kwargs: bool,
) {
    stub.functions.insert(
        name.to_string(),
        fn_sig(name, params, ret, is_variadic, has_kwargs),
    );
}

fn insert_method(
    methods: &mut BTreeMap<String, FunctionSig>,
    name: &str,
    params: Vec<ParamSig>,
    ret: PysType,
    method_kind: MethodKind,
) {
    let mut sig = fn_sig(name, params, ret, false, false);
    sig.method_kind = method_kind;
    methods.insert(name.to_string(), sig);
}

/// Built-in compact stdlib stubs for the 15 most common Python standard library modules.
/// Local project files (`.pys`/`.pyi`/`.py`) always take precedence over these fallbacks.
pub fn builtin_stdlib_stub(module_name: &str) -> Option<ModuleExportStub> {
    let mut stub = ModuleExportStub::default();
    match module_name {
        "json" => {
            insert_fn(
                &mut stub,
                "loads",
                vec![p(
                    "s",
                    PysType::Union(vec![PysType::Str, PysType::Bytes]),
                    false,
                )],
                PysType::Any,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "dumps",
                vec![p("obj", PysType::Any, false)],
                PysType::Str,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "load",
                vec![p("fp", PysType::Any, false)],
                PysType::Any,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "dump",
                vec![p("obj", PysType::Any, false), p("fp", PysType::Any, false)],
                PysType::NoneType,
                false,
                true,
            );
        }
        "math" => {
            for f in [
                "sqrt", "exp", "log", "log2", "log10", "sin", "cos", "tan", "asin", "acos", "atan",
                "fabs", "fmod", "degrees", "radians", "sinh", "cosh", "tanh",
            ] {
                insert_fn(
                    &mut stub,
                    f,
                    vec![p("x", PysType::Float, false)],
                    PysType::Float,
                    false,
                    false,
                );
            }
            for f in ["pow", "atan2", "hypot", "copysign"] {
                insert_fn(
                    &mut stub,
                    f,
                    vec![p("x", PysType::Float, false), p("y", PysType::Float, false)],
                    PysType::Float,
                    false,
                    false,
                );
            }
            for f in ["floor", "ceil", "trunc", "factorial"] {
                insert_fn(
                    &mut stub,
                    f,
                    vec![p("x", PysType::Float, false)],
                    PysType::Int,
                    false,
                    false,
                );
            }
            for f in ["gcd", "lcm"] {
                insert_fn(&mut stub, f, vec![], PysType::Int, true, false);
            }
            for f in ["isnan", "isinf", "isfinite"] {
                insert_fn(
                    &mut stub,
                    f,
                    vec![p("x", PysType::Float, false)],
                    PysType::Bool,
                    false,
                    false,
                );
            }
            insert_fn(
                &mut stub,
                "isclose",
                vec![p("a", PysType::Float, false), p("b", PysType::Float, false)],
                PysType::Bool,
                false,
                true,
            );
            for c in ["pi", "e", "tau", "inf", "nan"] {
                stub.variables.insert(c.to_string(), PysType::Float);
            }
        }
        "os" => {
            insert_fn(&mut stub, "getcwd", vec![], PysType::Str, false, false);
            insert_fn(
                &mut stub,
                "getenv",
                vec![
                    p("key", PysType::Str, false),
                    p(
                        "default",
                        PysType::Union(vec![PysType::Str, PysType::NoneType]),
                        true,
                    ),
                ],
                PysType::Union(vec![PysType::Str, PysType::NoneType]),
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "listdir",
                vec![p("path", PysType::Str, true)],
                PysType::List(Box::new(PysType::Str)),
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "makedirs",
                vec![
                    p("name", PysType::Str, false),
                    p("exist_ok", PysType::Bool, true),
                ],
                PysType::NoneType,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "remove",
                vec![p("path", PysType::Str, false)],
                PysType::NoneType,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "rename",
                vec![p("src", PysType::Str, false), p("dst", PysType::Str, false)],
                PysType::NoneType,
                false,
                false,
            );
            insert_fn(&mut stub, "getpid", vec![], PysType::Int, false, false);
            insert_fn(
                &mut stub,
                "cpu_count",
                vec![],
                PysType::Union(vec![PysType::Int, PysType::NoneType]),
                false,
                false,
            );
            stub.variables.insert(
                "environ".to_string(),
                PysType::Dict(Box::new(PysType::Str), Box::new(PysType::Str)),
            );
            stub.variables.insert("sep".to_string(), PysType::Str);
            stub.variables.insert("linesep".to_string(), PysType::Str);
        }
        "os.path" => {
            insert_fn(
                &mut stub,
                "join",
                vec![p("a", PysType::Str, false)],
                PysType::Str,
                true,
                false,
            );
            insert_fn(
                &mut stub,
                "exists",
                vec![p("path", PysType::Str, false)],
                PysType::Bool,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "isfile",
                vec![p("path", PysType::Str, false)],
                PysType::Bool,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "isdir",
                vec![p("path", PysType::Str, false)],
                PysType::Bool,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "basename",
                vec![p("p", PysType::Str, false)],
                PysType::Str,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "dirname",
                vec![p("p", PysType::Str, false)],
                PysType::Str,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "abspath",
                vec![p("p", PysType::Str, false)],
                PysType::Str,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "splitext",
                vec![p("p", PysType::Str, false)],
                PysType::Tuple(vec![PysType::Str, PysType::Str]),
                false,
                false,
            );
        }
        "pathlib" => {
            let mut attrs = BTreeMap::new();
            attrs.insert("name".to_string(), PysType::Str);
            attrs.insert("stem".to_string(), PysType::Str);
            attrs.insert("suffix".to_string(), PysType::Str);
            attrs.insert("parent".to_string(), PysType::Class("Path".to_string()));
            attrs.insert(
                "suffixes".to_string(),
                PysType::List(Box::new(PysType::Str)),
            );
            let mut methods = BTreeMap::new();
            insert_method(
                &mut methods,
                "read_text",
                vec![
                    p("self", PysType::Class("Path".to_string()), false),
                    p("encoding", PysType::Str, true),
                ],
                PysType::Str,
                MethodKind::Instance,
            );
            insert_method(
                &mut methods,
                "write_text",
                vec![
                    p("self", PysType::Class("Path".to_string()), false),
                    p("data", PysType::Str, false),
                    p("encoding", PysType::Str, true),
                ],
                PysType::Int,
                MethodKind::Instance,
            );
            insert_method(
                &mut methods,
                "read_bytes",
                vec![p("self", PysType::Class("Path".to_string()), false)],
                PysType::Bytes,
                MethodKind::Instance,
            );
            insert_method(
                &mut methods,
                "write_bytes",
                vec![
                    p("self", PysType::Class("Path".to_string()), false),
                    p("data", PysType::Bytes, false),
                ],
                PysType::Int,
                MethodKind::Instance,
            );
            for b in ["exists", "is_file", "is_dir"] {
                insert_method(
                    &mut methods,
                    b,
                    vec![p("self", PysType::Class("Path".to_string()), false)],
                    PysType::Bool,
                    MethodKind::Instance,
                );
            }
            insert_method(
                &mut methods,
                "resolve",
                vec![p("self", PysType::Class("Path".to_string()), false)],
                PysType::Class("Path".to_string()),
                MethodKind::Instance,
            );
            insert_method(
                &mut methods,
                "mkdir",
                vec![
                    p("self", PysType::Class("Path".to_string()), false),
                    p("parents", PysType::Bool, true),
                    p("exist_ok", PysType::Bool, true),
                ],
                PysType::NoneType,
                MethodKind::Instance,
            );
            stub.classes.insert("Path".to_string(), attrs);
            stub.class_methods.insert("Path".to_string(), methods);
            insert_fn(
                &mut stub,
                "Path",
                vec![],
                PysType::Class("Path".to_string()),
                true,
                false,
            );
        }
        "re" => {
            let mut m_methods = BTreeMap::new();
            insert_method(
                &mut m_methods,
                "group",
                vec![p("self", PysType::Class("Match".to_string()), false)],
                PysType::Str,
                MethodKind::Instance,
            );
            insert_method(
                &mut m_methods,
                "groups",
                vec![p("self", PysType::Class("Match".to_string()), false)],
                PysType::VarTuple(Box::new(PysType::Str)),
                MethodKind::Instance,
            );
            insert_method(
                &mut m_methods,
                "start",
                vec![p("self", PysType::Class("Match".to_string()), false)],
                PysType::Int,
                MethodKind::Instance,
            );
            insert_method(
                &mut m_methods,
                "end",
                vec![p("self", PysType::Class("Match".to_string()), false)],
                PysType::Int,
                MethodKind::Instance,
            );
            stub.classes.insert("Match".to_string(), BTreeMap::new());
            stub.class_methods.insert("Match".to_string(), m_methods);

            let opt_match =
                PysType::Union(vec![PysType::Class("Match".to_string()), PysType::NoneType]);
            insert_fn(
                &mut stub,
                "match",
                vec![
                    p("pattern", PysType::Str, false),
                    p("string", PysType::Str, false),
                ],
                opt_match.clone(),
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "search",
                vec![
                    p("pattern", PysType::Str, false),
                    p("string", PysType::Str, false),
                ],
                opt_match,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "findall",
                vec![
                    p("pattern", PysType::Str, false),
                    p("string", PysType::Str, false),
                ],
                PysType::List(Box::new(PysType::Any)),
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "sub",
                vec![
                    p("pattern", PysType::Str, false),
                    p("repl", PysType::Any, false),
                    p("string", PysType::Str, false),
                ],
                PysType::Str,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "split",
                vec![
                    p("pattern", PysType::Str, false),
                    p("string", PysType::Str, false),
                ],
                PysType::List(Box::new(PysType::Str)),
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "compile",
                vec![p("pattern", PysType::Str, false)],
                PysType::Class("Pattern".to_string()),
                false,
                true,
            );
            stub.classes.insert("Pattern".to_string(), BTreeMap::new());
            stub.class_methods
                .insert("Pattern".to_string(), BTreeMap::new());
        }
        "time" => {
            for f in ["time", "monotonic", "perf_counter", "process_time"] {
                insert_fn(&mut stub, f, vec![], PysType::Float, false, false);
            }
            for f in ["time_ns", "monotonic_ns", "perf_counter_ns"] {
                insert_fn(&mut stub, f, vec![], PysType::Int, false, false);
            }
            insert_fn(
                &mut stub,
                "sleep",
                vec![p("secs", PysType::Float, false)],
                PysType::NoneType,
                false,
                false,
            );
        }
        "datetime" => {
            for cls in ["datetime", "date", "timedelta", "timezone"] {
                stub.classes.insert(cls.to_string(), BTreeMap::new());
                stub.class_methods.insert(cls.to_string(), BTreeMap::new());
            }
            let mut dt_methods = BTreeMap::new();
            insert_method(
                &mut dt_methods,
                "now",
                vec![p("cls", PysType::Class("datetime".to_string()), false)],
                PysType::Class("datetime".to_string()),
                MethodKind::ClassMethod,
            );
            insert_method(
                &mut dt_methods,
                "isoformat",
                vec![p("self", PysType::Class("datetime".to_string()), false)],
                PysType::Str,
                MethodKind::Instance,
            );
            insert_method(
                &mut dt_methods,
                "timestamp",
                vec![p("self", PysType::Class("datetime".to_string()), false)],
                PysType::Float,
                MethodKind::Instance,
            );
            stub.class_methods
                .insert("datetime".to_string(), dt_methods);
        }
        "hashlib" => {
            let mut h_methods = BTreeMap::new();
            insert_method(
                &mut h_methods,
                "hexdigest",
                vec![p("self", PysType::Class("Hash".to_string()), false)],
                PysType::Str,
                MethodKind::Instance,
            );
            insert_method(
                &mut h_methods,
                "digest",
                vec![p("self", PysType::Class("Hash".to_string()), false)],
                PysType::Bytes,
                MethodKind::Instance,
            );
            insert_method(
                &mut h_methods,
                "update",
                vec![
                    p("self", PysType::Class("Hash".to_string()), false),
                    p("data", PysType::Bytes, false),
                ],
                PysType::NoneType,
                MethodKind::Instance,
            );
            stub.classes.insert("Hash".to_string(), BTreeMap::new());
            stub.class_methods.insert("Hash".to_string(), h_methods);
            for f in ["sha256", "sha512", "sha1", "md5", "blake2b"] {
                insert_fn(
                    &mut stub,
                    f,
                    vec![p("data", PysType::Bytes, true)],
                    PysType::Class("Hash".to_string()),
                    false,
                    true,
                );
            }
        }
        "sys" => {
            stub.variables
                .insert("argv".to_string(), PysType::List(Box::new(PysType::Str)));
            stub.variables
                .insert("path".to_string(), PysType::List(Box::new(PysType::Str)));
            stub.variables.insert("platform".to_string(), PysType::Str);
            stub.variables.insert("version".to_string(), PysType::Str);
            insert_fn(
                &mut stub,
                "exit",
                vec![p("code", PysType::Any, true)],
                PysType::Never,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "getsizeof",
                vec![p("obj", PysType::Any, false)],
                PysType::Int,
                false,
                false,
            );
        }
        "collections" => {
            for cls in [
                "defaultdict",
                "Counter",
                "deque",
                "OrderedDict",
                "namedtuple",
            ] {
                stub.classes.insert(cls.to_string(), BTreeMap::new());
                stub.class_methods.insert(cls.to_string(), BTreeMap::new());
            }
        }
        "itertools" => {
            for f in [
                "chain",
                "product",
                "permutations",
                "combinations",
                "islice",
                "groupby",
                "repeat",
                "cycle",
                "count",
            ] {
                insert_fn(&mut stub, f, vec![], PysType::Any, true, true);
            }
        }
        "functools" => {
            for f in [
                "lru_cache",
                "cache",
                "wraps",
                "partial",
                "reduce",
                "cmp_to_key",
            ] {
                insert_fn(&mut stub, f, vec![], PysType::Any, true, true);
            }
        }
        "asyncio" => {
            insert_fn(
                &mut stub,
                "run",
                vec![p("main", PysType::Any, false)],
                PysType::Any,
                false,
                true,
            );
            insert_fn(
                &mut stub,
                "sleep",
                vec![p("delay", PysType::Float, false)],
                PysType::Awaitable(Box::new(PysType::NoneType)),
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "gather",
                vec![],
                PysType::Awaitable(Box::new(PysType::List(Box::new(PysType::Any)))),
                true,
                true,
            );
        }
        "random" => {
            insert_fn(&mut stub, "random", vec![], PysType::Float, false, false);
            insert_fn(
                &mut stub,
                "uniform",
                vec![p("a", PysType::Float, false), p("b", PysType::Float, false)],
                PysType::Float,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "randint",
                vec![p("a", PysType::Int, false), p("b", PysType::Int, false)],
                PysType::Int,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "seed",
                vec![p("a", PysType::Any, true)],
                PysType::NoneType,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "choice",
                vec![p("seq", PysType::Any, false)],
                PysType::Any,
                false,
                false,
            );
            insert_fn(
                &mut stub,
                "shuffle",
                vec![p("x", PysType::Any, false)],
                PysType::NoneType,
                false,
                false,
            );
        }
        _ => return None,
    }
    stub.sig_sha256 =
        crate::project::cache_db::sha256_hex(format!("stdlib:{module_name}").as_bytes());
    Some(stub)
}
