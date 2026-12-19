use std::path::PathBuf;
use std::process::Command;

/// Dynamically resolve `libpython3.x.so` when `-dev` symlink is absent on Linux
/// by querying `python3` `sysconfig` (`LIBDIR`, `LDLIBRARY`, `INSTSONAME`).
fn main() {
    if std::env::var_os("CARGO_FEATURE_EMBEDDED").is_none() {
        return;
    }
    println!("cargo:rerun-if-env-changed=PYO3_PYTHON");
    let default_py = if cfg!(windows) { "python" } else { "python3" };
    let py = std::env::var("PYO3_PYTHON").unwrap_or_else(|_| default_py.to_string());
    let script = "import sysconfig, os; print(sysconfig.get_config_var('LIBDIR') or ''); print(sysconfig.get_config_var('LDLIBRARY') or ''); print(sysconfig.get_config_var('INSTSONAME') or '')";

    if let Ok(out) = Command::new(&py).args(["-c", script]).output() {
        if out.status.success() {
            let text = String::from_utf8_lossy(&out.stdout);
            let mut lines = text.lines();
            let libdir = lines.next().unwrap_or("").trim();
            let ldlib = lines.next().unwrap_or("").trim();
            let instso = lines.next().unwrap_or("").trim();

            if !libdir.is_empty() && !ldlib.is_empty() && !instso.is_empty() {
                let expected = PathBuf::from(libdir).join(ldlib);
                let actual = PathBuf::from(libdir).join(instso);
                if !expected.exists() && actual.exists() {
                    if let Ok(out_dir) = std::env::var("OUT_DIR") {
                        let out_path = PathBuf::from(&out_dir);
                        let link = out_path.join(ldlib);
                        if !link.exists() {
                            #[cfg(unix)]
                            let _ = std::os::unix::fs::symlink(&actual, &link);
                        }
                        println!("cargo:rustc-link-search=native={}", out_path.display());
                    }
                }
            }
        }
    }
}
