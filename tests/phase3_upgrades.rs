use sabik::codegen::bundler::build_standalone;
use sabik::codegen::cpp_gen::generate_cpp_regions;
use sabik::diagnostics::{ErrorCode, Severity};
use sabik::frontend::compile_source;
use sabik::lsp::server::{handle_lsp_message, path_to_uri, uri_to_path, LspState};
use sabik::project::config::TargetCpu;
use sabik::runtime::executor::execute_file;
use serde_json::json;
use std::path::PathBuf;
use std::process::Command;

fn temp_dir(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("sabik_p3_{}_{}", tag, std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).expect("create temp dir");
    dir
}

#[test]
fn bundler_standalone_multifile_and_atomic_runtime() {
    let src_dir = temp_dir("bundle_src");
    let pkg_dir = src_dir.join("pipeline");
    std::fs::create_dir_all(&pkg_dir).unwrap();
    std::fs::write(pkg_dir.join("__init__.pys"), "").unwrap();
    std::fs::write(
        pkg_dir.join("math_ops.pys"),
        r#"def sum_sq(n: int) -> int:
    total: int = 0
    for i in range(n):
        total = total + i * i
    return total
"#,
    )
    .unwrap();
    let entry = src_dir.join("main.pys");
    std::fs::write(
        &entry,
        r#"from .pipeline.math_ops import sum_sq
print("BUNDLED:", sum_sq(10))
"#,
    )
    .unwrap();
    // Use standard package import for top-level script
    std::fs::write(
        &entry,
        r#"from pipeline.math_ops import sum_sq
print("BUNDLED:", sum_sq(10))
"#,
    )
    .unwrap();

    let out_dir = temp_dir("bundle_out");
    let out_bin = out_dir.join("app_standalone.py");
    build_standalone(&entry, &out_bin, TargetCpu::Portable).expect("build_standalone succeeds");

    // Verify source contains atomic `~/.sabik/runtime` extractor & bundled modules
    let bundled_src = std::fs::read_to_string(&out_bin).unwrap();
    assert!(bundled_src.contains("_PYS_BUNDLED_MODULES"));
    if bundled_src.contains("_pys_extract_so") {
        assert!(bundled_src.contains("'.sabik', 'runtime'"));
        assert!(bundled_src.contains("_pys_os.replace"));
        assert!(bundled_src.contains("sabik_lib_"));
    }

    // Remove source dir completely so we prove zero runtime dependency on source files
    let _ = std::fs::remove_dir_all(&src_dir);

    let py = if cfg!(windows) { "python" } else { "python3" };
    let run = Command::new(py)
        .current_dir(&out_dir)
        .arg(&out_bin)
        .output()
        .expect("run standalone bundle");
    let stdout = String::from_utf8_lossy(&run.stdout);
    let stderr = String::from_utf8_lossy(&run.stderr);
    assert!(
        run.status.success(),
        "standalone bundle failed: stdout={stdout}\nstderr={stderr}"
    );
    assert!(
        stdout.contains("BUNDLED: 285"),
        "unexpected stdout: {stdout}"
    );

    let _ = std::fs::remove_dir_all(&out_dir);
}

#[test]
fn lsp_uri_decoding_quickfix_definition_and_completion() {
    // URI decoding (spaces + Windows drive letter)
    let win_path = uri_to_path("file:///C%3A/My%20Project/main.pys");
    assert_eq!(win_path.to_string_lossy(), "C:/My Project/main.pys");
    let posix_path = uri_to_path("file:///tmp/hello%20world/a.pys");
    assert_eq!(posix_path.to_string_lossy(), "/tmp/hello world/a.pys");

    let dir = temp_dir("lsp");
    let models_path = dir.join("models.pys");
    let models_src = r#"interface User:
    name: str
    age: int

class Status(StrEnum):
    OPEN = "open"
    CLOSED = "closed"

def helper(x: int) -> int:
    return x + 1
"#;
    std::fs::write(&models_path, models_src).unwrap();

    let main_path = dir.join("main.pys");
    let main_src = r#"from models import helper, User, Status

def bad(x) -> int:
    return helper(1)

u: User = {"name": "Ada", "age": 30}
s = Status.OPEN
"#;
    std::fs::write(&main_path, main_src).unwrap();
    let main_uri = path_to_uri(&main_path);
    let models_uri = path_to_uri(&models_path);

    let mut state = LspState::default();
    let init_resp = handle_lsp_message(
        &json!({ "jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {} }),
        &mut state,
    );
    let caps = &init_resp[0]["result"]["capabilities"];
    assert_eq!(caps["codeActionProvider"], json!(true));
    assert_eq!(caps["definitionProvider"], json!(true));
    assert!(caps["completionProvider"]["triggerCharacters"].is_array());

    // Open document
    handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didOpen",
            "params": {
                "textDocument": {
                    "uri": main_uri,
                    "languageId": "sabik",
                    "version": 1,
                    "text": main_src
                }
            }
        }),
        &mut state,
    );

    // 1. CodeAction quick fix for missing annotation on `x` (line 2, 0-based)
    let ca_resp = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "textDocument/codeAction",
            "params": {
                "textDocument": { "uri": main_uri },
                "range": {
                    "start": { "line": 2, "character": 0 },
                    "end": { "line": 2, "character": 20 }
                }
            }
        }),
        &mut state,
    );
    let actions = ca_resp[0]["result"].as_array().expect("actions array");
    assert!(
        actions
            .iter()
            .any(|a| a["kind"] == "quickfix" && a["title"].as_str().unwrap().contains("E003")),
        "expected E003 quickfix action, got: {actions:?}"
    );

    // 2. Cross-file Go to Definition on `helper` (line 3, 0-based)
    let def_resp = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": main_uri },
                "position": { "line": 3, "character": 12 }
            }
        }),
        &mut state,
    );
    assert_eq!(def_resp[0]["result"]["uri"], json!(models_uri));
    assert_eq!(def_resp[0]["result"]["range"]["start"]["line"], json!(8));

    // 3. Same-file Go to Definition on `bad` (line 2, 0-based)
    let local_def = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 4,
            "method": "textDocument/definition",
            "params": {
                "textDocument": { "uri": main_uri },
                "position": { "line": 2, "character": 5 }
            }
        }),
        &mut state,
    );
    assert_eq!(local_def[0]["result"]["uri"], json!(main_uri));
    assert_eq!(local_def[0]["result"]["range"]["start"]["line"], json!(2));

    // Simulate mid-typing incomplete lines (`math.` and `u["`) keeping cached HIR alive
    let typing_src = format!("{main_src}val = math.\nkey = u[\"\n");
    handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "method": "textDocument/didChange",
            "params": {
                "textDocument": { "uri": main_uri, "version": 2 },
                "contentChanges": [{ "text": typing_src }]
            }
        }),
        &mut state,
    );

    // 4. Dot completion on `math.` (line 7, 0-based)
    let math_comp = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 5,
            "method": "textDocument/completion",
            "params": {
                "textDocument": { "uri": main_uri },
                "position": { "line": 7, "character": 11 }
            }
        }),
        &mut state,
    );
    let math_items = math_comp[0]["result"].as_array().unwrap();
    assert!(math_items.iter().any(|i| i["label"] == "sqrt"));
    assert!(math_items.iter().any(|i| i["label"] == "pi"));

    // 5. Bracket completion on `u["` (line 8, 0-based)
    let br_comp = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 6,
            "method": "textDocument/completion",
            "params": {
                "textDocument": { "uri": main_uri },
                "position": { "line": 8, "character": 9 }
            }
        }),
        &mut state,
    );
    let br_items = br_comp[0]["result"].as_array().unwrap();
    assert!(br_items.iter().any(|i| i["label"] == "name"));
    assert!(br_items.iter().any(|i| i["label"] == "age"));

    // 6. Prelude completion on empty prefix
    let pre_comp = handle_lsp_message(
        &json!({
            "jsonrpc": "2.0",
            "id": 7,
            "method": "textDocument/completion",
            "params": {
                "textDocument": { "uri": main_uri },
                "position": { "line": 1, "character": 0 }
            }
        }),
        &mut state,
    );
    let pre_items = pre_comp[0]["result"].as_array().unwrap();
    assert!(pre_items.iter().any(|i| i["label"] == "interface"));
    assert!(pre_items.iter().any(|i| i["label"] == "par_range"));

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn type_checker_properties_class_static_methods_comps_with_try_varargs() {
    let valid_src = r#"class Rect:
    w: float
    h: float

    def __init__(self, w: float, h: float) -> None:
        self.w = w
        self.h = h

    @property
    def area(self) -> float:
        return self.w * self.h

    @classmethod
    def unit(cls) -> float:
        return 1.0

    @staticmethod
    def double(x: int) -> int:
        return x * 2

r = Rect(3.0, 4.0)
a: float = r.area
u: float = Rect.unit()
d: int = Rect.double(5)

nums: list[int] = [1, 2, 3]
unique_sq: set[int] = {x * x for x in nums}
mapped: dict[int, int] = {x: x + 1 for x in nums}
gen_vals: list[int] = list(x * 2 for x in nums)

class Conn:
    def __enter__(self) -> str:
        return "session"

    def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> None:
        pass

with Conn() as token:
    tlen: int = len(token)

with open("foo.txt", "r") as f:
    content: str = f.read()

with open("foo.bin", "rb") as bf:
    raw: bytes = bf.read()

try:
    x: int = 1
except (ValueError, KeyError) as e:
    err_obj: ValueError | KeyError = e

def add_all(base: int, *nums: int) -> int:
    total: int = base
    for n in nums:
        total = total + n
    return total

def tag_all(**tags: str) -> int:
    return len(tags)

s1: int = add_all(1, 2, 3, 4)
s2: int = tag_all(env="prod", region="ap")
"#;
    let res = compile_source(&PathBuf::from("ok_p3.pys"), valid_src, true);
    let errs: Vec<_> = res
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "expected no errors, got: {errs:?}");

    // Bad vararg type, bad kwarg type, bad @property assignment, bad method return
    let bad_src = r#"class Box:
    @property
    def label(self) -> str:
        return "ok"

    def bad_ret(self) -> int:
        return "nope"

b = Box()
n: int = b.label

def take_ints(*xs: int) -> int:
    return len(xs)

def take_strs(**kws: str) -> int:
    return len(kws)

take_ints(1, "bad")
take_strs(a=123)
"#;
    let bad_res = compile_source(&PathBuf::from("bad_p3.pys"), bad_src, true);
    let e001_count = bad_res
        .diagnostics
        .iter()
        .filter(|d| d.code == ErrorCode::E001)
        .count();
    assert!(
        e001_count >= 4,
        "expected >=4 E001 errors (bad_ret, property, vararg, kwarg), got: {:?}",
        bad_res.diagnostics
    );
}

#[test]
fn cpp20_min_max_par_reductions_2d_disjoint_and_struct_returns() {
    let dir = temp_dir("cpp20");
    let src = r#"import math

interface Point:
    x: float
    y: float

@pure
def scale_point(p: Point, s: float) -> Point:
    return {"x": p["x"] * s, "y": p["y"] * s}

@pure
def run_scale_point(p: Point, s: float) -> Point:
    res = scale_point(p, s)
    acc_x: float = 0.0
    acc_y: float = 0.0
    for i in range(1):
        acc_x = res["x"] + 1.0 + float(i)
        acc_y = res["y"] + 2.0 + float(i)
    return {"x": acc_x, "y": acc_y}

@pure
def buf_min_max_helper(arr: f64_array) -> Point:
    lo: float = arr[0]
    hi: float = arr[0]
    for i in range(len(arr)):
        lo = min(lo, arr[i])
        hi = max(hi, arr[i])
    return {"x": lo, "y": hi}

@pure
def summarize_buf(arr: f64_array) -> float:
    st = buf_min_max_helper(arr)
    return st["y"] - st["x"]

@pure
def par_min_val(arr: i64_array) -> int:
    best: int = arr[0]
    for i in par_range(len(arr)):
        best = min(best, arr[i])
    return best

@pure
def par_max_if(arr: i64_array) -> int:
    best: int = arr[0]
    for i in par_range(len(arr)):
        if arr[i] > best:
            best = arr[i]
    return best

@pure
@fast_math
def par_float_sum(arr: f64_array) -> float:
    total: float = 0.0
    for i in par_range(len(arr)):
        total += arr[i]
    return total

@pure
def fill_2d(out: f64_array, rows: int, cols: int) -> None:
    for i in par_range(rows):
        for j in range(cols):
            out[i * cols + j] = float(i * cols + j)

@pure
def min_nan_first(a: float, b: float) -> float:
    return min(a, b)

p0: Point = {"x": 2.0, "y": 3.0}
sp = run_scale_point(p0, 4.0)
print("SP:", sp["x"], sp["y"])

fa = f64_array([float(i % 100) for i in range(20000)])
print("SPAN:", summarize_buf(fa))
print("FSUM:", int(round(par_float_sum(fa))))

ia = i64_array([((i * 73) % 1000) - 500 for i in range(20000)])
print("PMIN:", par_min_val(ia))
print("PMAX:", par_max_if(ia))

mat = f64_array([0.0] * 12)
fill_2d(mat, 3, 4)
print("MAT:", mat[0], mat[5], mat[11])

print("NAN_MIN:", math.isnan(min_nan_first(float("nan"), 1.0)))
"#;
    let file = dir.join("kernels.pys");
    std::fs::write(&file, src).unwrap();

    // Ensure codegen produces C++20 regions for struct-return & par reductions
    let compiled = compile_source(&file, src, true);
    let errs: Vec<_> = compiled
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .collect();
    assert!(errs.is_empty(), "compile errors: {errs:?}");
    let regions = generate_cpp_regions(
        compiled.hir.as_ref().unwrap(),
        compiled.analysis.as_ref().unwrap(),
        src,
        &compiled.lowered_parse_source,
    );
    assert!(
        regions.iter().any(|r| r.spec.py_name == "run_scale_point"),
        "expected native region for run_scale_point"
    );
    assert!(
        regions.iter().any(|r| r.spec.py_name == "par_min_val"),
        "expected native region for par_min_val"
    );
    assert!(
        regions.iter().any(|r| r.spec.py_name == "par_float_sum"),
        "expected native region for par_float_sum"
    );
    assert!(
        regions.iter().any(|r| r.spec.py_name == "fill_2d"),
        "expected native region for fill_2d"
    );

    let out = execute_file(&file, &[], true).expect("execute kernels.pys");
    assert_eq!(
        out.exit_code, 0,
        "stderr: {}\nstdout: {}",
        out.stderr, out.stdout
    );
    assert!(
        out.stdout.contains("SP: 9.0 14.0"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("SPAN: 99.0"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("FSUM: 990000"),
        "stdout: {}",
        out.stdout
    );
    assert!(out.stdout.contains("PMIN: -500"), "stdout: {}", out.stdout);
    assert!(out.stdout.contains("PMAX: 499"), "stdout: {}", out.stdout);
    assert!(
        out.stdout.contains("MAT: 0.0 5.0 11.0"),
        "stdout: {}",
        out.stdout
    );
    assert!(
        out.stdout.contains("NAN_MIN: True"),
        "stdout: {}",
        out.stdout
    );

    // Invalid 2D write using wrong stride must still trigger E012
    let racy_src = r#"def bad_2d(out: f64_array, rows: int, cols: int, other: int) -> None:
    for i in par_range(rows):
        for j in range(cols):
            out[i * other + j] = 1.0
"#;
    let racy_res = compile_source(&dir.join("racy_2d.pys"), racy_src, true);
    assert!(
        racy_res
            .diagnostics
            .iter()
            .any(|d| d.code == ErrorCode::E012),
        "expected E012 on mismatched stride write, got: {:?}",
        racy_res.diagnostics
    );

    let _ = std::fs::remove_dir_all(&dir);
}
