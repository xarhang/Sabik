use sabik::backend_py::formatter::format_pys_source;
use sabik::diagnostics::{ErrorCode, Severity};
use sabik::frontend::compile_source;
use sabik::frontend::stubs::StubLoader;
use std::path::{Path, PathBuf};
use std::process::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sabik_p5_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

fn errors(src: &str, name: &str) -> Vec<(ErrorCode, String)> {
    let res = compile_source(&PathBuf::from(name), src, true);
    res.diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| (d.code, d.message.clone()))
        .collect()
}

#[test]
fn venv_pep561_stubs_resolution_precedence_and_cache() {
    for (lib_rel, tag) in [
        ("lib/python3.13/site-packages", "unix"),
        ("Lib/site-packages", "win"),
    ] {
        let root = temp_dir(tag);
        let site = root.join(".venv").join(lib_rel);
        std::fs::create_dir_all(site.join("typedpkg-stubs")).unwrap();
        std::fs::create_dir_all(site.join("typedpkg")).unwrap();
        std::fs::write(
            site.join("typedpkg-stubs").join("__init__.pyi"),
            "def fetch(url: str) -> int: ...\n",
        )
        .unwrap();
        // Runtime package (untyped) must lose to `-stubs`.
        std::fs::write(
            site.join("typedpkg").join("__init__.py"),
            "def fetch(url):\n    return 'x'\n",
        )
        .unwrap();
        std::fs::write(site.join("typedpkg").join("py.typed"), "").unwrap();

        let loader = StubLoader::new(root.clone(), root.clone());
        let found = loader
            .find_module_file("typedpkg")
            .expect("resolve typedpkg");
        assert!(
            found.to_string_lossy().contains("typedpkg-stubs"),
            "PEP 561 `-stubs` must win, got {found:?}"
        );
        let st1 = loader.load_module_stub("typedpkg").expect("stub");
        assert_eq!(
            st1.functions.get("fetch").unwrap().return_type.to_string(),
            "int"
        );
        // Second load hits the in-memory (path, mtime) cache and stays identical.
        let st2 = loader.load_module_stub("typedpkg").expect("stub cached");
        assert_eq!(st1.sig_sha256, st2.sig_sha256);

        let main = root.join("main.pys");
        let src = "from typedpkg import fetch\n\nn: int = fetch(\"u\")\ns: str = fetch(\"u\")\n";
        std::fs::write(&main, src).unwrap();
        let res = compile_source(&main, src, true);
        let e001 = res
            .diagnostics
            .iter()
            .filter(|d| d.code == ErrorCode::E001)
            .count();
        assert_eq!(
            e001, 1,
            "only `s: str = fetch()` should fail: {:?}",
            res.diagnostics
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}

#[test]
fn overload_dispatch_function_method_and_mismatch() {
    let ok = r#"@overload
def conv(x: int) -> str: ...
@overload
def conv(x: str) -> int: ...
def conv(x: int | str) -> int | str:
    if isinstance(x, int):
        return str(x)
    return len(x)

a: str = conv(1)
b: int = conv("abc")

class Box:
    @overload
    def get(self, k: int) -> str: ...
    @overload
    def get(self, k: str) -> int: ...
    def get(self, k: int | str) -> int | str:
        return k

bx = Box()
c: str = bx.get(2)
d: int = bx.get("q")
"#;
    let errs = errors(ok, "ov_ok.pys");
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");

    let bad = r#"@overload
def conv(x: int) -> str: ...
@overload
def conv(x: str) -> int: ...
def conv(x: int | str) -> int | str:
    return x

z = conv(1.5)
w: int = conv(1)
"#;
    let errs = errors(bad, "ov_bad.pys");
    assert!(
        errs.iter()
            .any(|(c, m)| *c == ErrorCode::E001 && m.contains("No overload")),
        "expected no-overload E001: {errs:?}"
    );
    assert!(
        errs.iter().filter(|(c, _)| *c == ErrorCode::E001).count() >= 2,
        "expected wrong-variant return mismatch too: {errs:?}"
    );
}

#[test]
fn overload_cross_module_import() {
    let dir = temp_dir("ovx");
    std::fs::write(
        dir.join("lib.pys"),
        "@overload\ndef pick(x: int) -> str: ...\n@overload\ndef pick(x: str) -> int: ...\ndef pick(x: int | str) -> int | str:\n    return x\n",
    )
    .unwrap();
    let main = dir.join("main.pys");
    let src = "from lib import pick\n\na: str = pick(1)\nb: int = pick(\"k\")\n";
    let res = compile_source(&main, src, true);
    let errs: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "unexpected: {errs:?}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn self_type_returns_concrete_subclass() {
    let src = r#"class Base:
    def clone(self) -> Self:
        return self

class Child(Base):
    def only_child(self) -> int:
        return 1

c: Child = Child().clone()
n: int = Child().clone().only_child()
"#;
    let errs = errors(src, "self_ty.pys");
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");
}

#[test]
fn typeguard_positive_only_vs_typeis_both_branches() {
    let src = r#"def takes_str(s: str) -> int:
    return 0

def is_str(x: int | str) -> TypeGuard[str]:
    return isinstance(x, str)

def is_int(x: int | str) -> TypeIs[int]:
    return isinstance(x, int)

def use_guard(v: int | str) -> int:
    if is_str(v):
        return takes_str(v)
    return 0

def use_is(v: int | str) -> int:
    if is_int(v):
        return v + 1
    return takes_str(v)
"#;
    let errs = errors(src, "guards.pys");
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");

    // TypeGuard must NOT narrow the negative branch.
    let neg = r#"def takes_str(s: str) -> int:
    return 0

def is_str(x: int | str) -> TypeGuard[str]:
    return isinstance(x, str)

def f(v: int | str) -> int:
    if is_str(v):
        return 0
    return takes_str(v)
"#;
    let errs = errors(neg, "guard_neg.pys");
    assert!(
        errs.iter().any(|(c, _)| *c == ErrorCode::E001),
        "TypeGuard negative branch must stay `int | str`: {errs:?}"
    );
}

#[test]
fn paramspec_concatenate_and_pep695_resolve_cleanly() {
    let src = r#"P = ParamSpec("P")
R = TypeVar("R")

def logged(fn: Callable[P, R]) -> Callable[P, R]:
    return fn

def with_ctx(fn: Callable[Concatenate[int, P], R]) -> Callable[P, R]:
    return fn

def wrap[**Q, S](fn: Callable[Q, S]) -> Callable[Q, S]:
    return fn

def add(a: int, b: int) -> int:
    return a + b

g = logged(add)
h = wrap(add)
"#;
    let errs = errors(src, "pspec.pys");
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");
}

#[test]
fn typeddict_total_false_required_not_required() {
    let src = r#"class Movie(TypedDict, total=False):
    title: Required[str]
    year: int

class Strict(TypedDict):
    name: str
    note: NotRequired[str]

ok1: Movie = {"title": "x"}
ok2: Strict = {"name": "n"}
"#;
    let errs = errors(src, "td_ok.pys");
    assert!(errs.is_empty(), "unexpected errors: {errs:?}");

    let bad = r#"class Movie(TypedDict, total=False):
    title: Required[str]
    year: int

class Strict(TypedDict):
    name: str
    note: NotRequired[str]

b1: Movie = {"year": 1999}
b2: Strict = {"note": "z"}
"#;
    let errs = errors(bad, "td_bad.pys");
    let distinct: std::collections::BTreeSet<_> = errs
        .iter()
        .filter(|(c, _)| *c == ErrorCode::E004)
        .map(|(_, m)| m.clone())
        .collect();
    assert_eq!(
        distinct.len(),
        2,
        "missing required fields must be E004: {errs:?}"
    );
}

#[test]
fn emitted_python_prelude_runs_on_host_python() {
    let src = "class Movie(TypedDict, total=False):\n    title: Required[str]\n\n@overload\ndef f(x: int) -> int: ...\n@overload\ndef f(x: str) -> str: ...\ndef f(x: int | str) -> int | str:\n    return x\n\nprint(f(3))\n";
    let dir = temp_dir("prelude");
    let file = dir.join("p.pys");
    std::fs::write(&file, src).unwrap();
    let out = sabik::runtime::executor::execute_file(&file, &[], false).unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains('3'));
    let _ = std::fs::remove_dir_all(&dir);
}

fn stdlib_dir() -> Option<PathBuf> {
    let out = Command::new("python3")
        .args([
            "-c",
            "import sysconfig; print(sysconfig.get_path('stdlib'))",
        ])
        .output()
        .ok()?;
    let p = PathBuf::from(String::from_utf8_lossy(&out.stdout).trim());
    p.is_dir().then_some(p)
}

fn collect_py(dir: &Path, out: &mut Vec<PathBuf>) {
    if let Ok(rd) = std::fs::read_dir(dir) {
        for e in rd.flatten() {
            let p = e.path();
            if p.is_dir() {
                collect_py(&p, out);
            } else if p.extension().and_then(|s| s.to_str()) == Some("py") {
                out.push(p);
            }
        }
    }
}

#[test]
fn dogfood_real_stdlib_packages_check_audit_migrate_and_fmt_idempotent() {
    let Some(std_dir) = stdlib_dir() else {
        return;
    };
    let mut files = Vec::new();
    for pkg in ["json", "urllib", "http", "collections"] {
        collect_py(&std_dir.join(pkg), &mut files);
    }
    files.sort();
    assert!(files.len() >= 8, "expected real multi-file packages");

    let mut failures = Vec::new();
    for f in &files {
        let Ok(src) = std::fs::read_to_string(f) else {
            continue;
        };
        let res = compile_source(f, &src, false);
        if res.diagnostics.iter().any(|d| d.code == ErrorCode::E008) {
            failures.push(format!("syntax error reported for {}", f.display()));
        }
        let once = format_pys_source(&src);
        let twice = format_pys_source(&once);
        if once != twice {
            failures.push(format!("fmt not idempotent: {}", f.display()));
        }
    }
    assert!(
        failures.is_empty(),
        "dogfood failures:\n{}",
        failures.join("\n")
    );

    // CLI audit + migrate (dry-run) over a real package must not crash.
    let bin = env!("CARGO_BIN_EXE_sabik");
    for sub in [["audit", "--json"], ["migrate", "--json"]] {
        let out = Command::new(bin)
            .arg(sub[0])
            .arg(std_dir.join("json"))
            .arg(sub[1])
            .output()
            .unwrap();
        assert!(
            out.status.code().is_some_and(|c| c == 0 || c == 1),
            "{} crashed: {}",
            sub[0],
            String::from_utf8_lossy(&out.stderr)
        );
    }
}
