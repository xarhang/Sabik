#![cfg(feature = "embedded")]

use sabik::runtime::embedded_py::execute_embedded;
use std::path::Path;

#[test]
fn embedded_pyo3_runs_valid_and_hot_loop_in_process() {
    let out = execute_embedded(Path::new("examples/valid.pys"), false).unwrap();
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("Somsak (28)"));
    assert!(out.stdout.contains("ສະບາຍດີ ພາສາລາວ"));

    let hot = execute_embedded(Path::new("examples/hot_loop.pys"), false).unwrap();
    assert_eq!(hot.exit_code, 0, "stderr: {}", hot.stderr);
    assert!(hot.stdout.contains("sum_sq(2000000): 2666664666667000000"));
    assert!(hot.stdout.contains("fma_zero: 0.0"));
}

#[test]
fn embedded_pyo3_multi_file_pys_import_and_native_stdlib_shims() {
    let dir = std::env::temp_dir().join(format!("pys_p3_multi_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();

    let helper_pys = dir.join("p3_helper_mod.pys");
    std::fs::write(
        &helper_pys,
        "interface Item:\n    title: str\n    qty: int\n\ndef total_qty(a: int, b: int) -> int:\n    return a + b\n",
    )
    .unwrap();

    let main_pys = dir.join("p3_main.pys");
    std::fs::write(
        &main_pys,
        r#"import hashlib, json, pys_native
from p3_helper_mod import Item, total_qty

it: Item = {"title": "Book", "qty": total_qty(4, 6)}
raw = '{"k": [1, 2, true, null], "msg": "ພາສາລາວ"}'
assert pys_native.json_loads(raw) == json.loads(raw)
assert pys_native.sha256_hex_py("pystrict") == hashlib.sha256(b"pystrict").hexdigest()
assert globals()["_pys_json_loads"] is pys_native.json_loads
parsed_item: Item = parse_json[Item]('{"title": "Pen", "qty": 3}')
assert parsed_item["title"] == "Pen" and parsed_item["qty"] == 3
print("MULTI_OK:", it["title"], it["qty"])
"#,
    )
    .unwrap();

    let out = execute_embedded(&main_pys, false).unwrap();
    let _ = std::fs::remove_dir_all(&dir);
    assert_eq!(out.exit_code, 0, "stderr: {}", out.stderr);
    assert!(out.stdout.contains("MULTI_OK: Book 10"));
}
