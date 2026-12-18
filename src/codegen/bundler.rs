use crate::backend_py::transformer::emit_runtime_python;
use crate::codegen::bridge::build_native_bridge;
use crate::codegen::compiler::compile_or_load_region;
use crate::codegen::cpp_gen::generate_cpp_regions;
use crate::diagnostics::{CheckReport, Severity};
use crate::frontend::compile_source;
use crate::project::cache_db::sha256_hex;
use crate::project::config::TargetCpu;
use anyhow::{bail, Context, Result};
use std::path::{Path, PathBuf};

fn base64_encode(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 63) as usize] as char);
        out.push(TABLE[((n >> 12) & 63) as usize] as char);
        out.push(if chunk.len() > 1 {
            TABLE[((n >> 6) & 63) as usize] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            TABLE[(n & 63) as usize] as char
        } else {
            '='
        });
    }
    out
}

/// Build a truly portable, self-contained executable (`pys build <file> -o <out>`).
/// - Defaults to `TargetCpu::Portable` SIMD so deployed binaries never `SIGILL` on older CPUs.
/// - Embeds compiled `.so` bytes directly inside the output artifact (no hardcoded host cache paths!),
///   extracting on demand into `~/.pys/runtime/<sha>.so` on target machines (zero C++ compiler needed on target!).
pub fn build_standalone(file: &Path, output: &Path, target_cpu: TargetCpu) -> Result<PathBuf> {
    let source = std::fs::read_to_string(file)
        .with_context(|| format!("Failed to read '{}'", file.display()))?;
    let compiled = compile_source(file, &source, false);
    if compiled
        .diagnostics
        .iter()
        .any(|d| d.severity == Severity::Error)
    {
        let rep = CheckReport::new(file.display().to_string(), compiled.diagnostics);
        bail!(
            "Build aborted due to compile errors:\n{}",
            rep.format_human(Some(&source))
        );
    }

    let hir = compiled.hir.expect("HIR exists");
    let analysis = compiled.analysis.unwrap_or_default();
    let transformed = emit_runtime_python(&hir, &source, &compiled.lowered_parse_source);

    let regions = generate_cpp_regions(&hir, &analysis, &source, &compiled.lowered_parse_source);
    let mut compiled_pairs = Vec::new();
    let mut embedded_blobs: Vec<(String, String, String)> = Vec::new();

    for region in &regions {
        if let Ok(Some(art)) = compile_or_load_region(region, target_cpu) {
            if let Ok(so_bytes) = std::fs::read(&art.so_path) {
                let so_sha = sha256_hex(&so_bytes)[..16].to_string();
                let b64 = base64_encode(&so_bytes);
                let orig_path_str = art.so_path.display().to_string();
                embedded_blobs.push((orig_path_str, so_sha, b64));
                compiled_pairs.push((region.spec.clone(), art));
            }
        }
    }

    let bridge = build_native_bridge(&file.display().to_string(), &compiled_pairs);

    // Replace build-host absolute `.so` paths with portable runtime extractor calls
    let mut portable_bridge_header = bridge.header_code;
    let mut embed_prelude = String::new();
    if !embedded_blobs.is_empty() {
        embed_prelude.push_str("import base64 as _pys_b64, os as _pys_os, tempfile as _pys_tmp\n");
        embed_prelude.push_str("def _pys_extract_so(sha, b64_data):\n");
        embed_prelude.push_str(
            "    rt_dir = _pys_os.path.join(_pys_os.path.expanduser('~'), '.pys', 'runtime')\n",
        );
        embed_prelude.push_str("    try: _pys_os.makedirs(rt_dir, exist_ok=True)\n");
        embed_prelude.push_str("    except OSError: rt_dir = _pys_tmp.gettempdir()\n");
        embed_prelude.push_str("    so_path = _pys_os.path.join(rt_dir, f'pys_lib_{sha}.so')\n");
        embed_prelude.push_str("    if not _pys_os.path.isfile(so_path):\n");
        embed_prelude.push_str(
            "        with open(so_path, 'wb') as f: f.write(_pys_b64.b64decode(b64_data))\n",
        );
        embed_prelude.push_str("    return so_path\n");
        for (orig_path, sha, b64) in &embedded_blobs {
            let quoted_orig = format!("{:?}", orig_path);
            let replacement = format!("_pys_extract_so({:?}, {:?})", sha, b64);
            portable_bridge_header = portable_bridge_header.replace(&quoted_orig, &replacement);
        }
    }

    let mut payload = String::from("#!/usr/bin/env python3\n");
    let body_no_future = transformed
        .python_source
        .strip_prefix("from __future__ import annotations\n")
        .unwrap_or(&transformed.python_source);
    if transformed
        .python_source
        .starts_with("from __future__ import annotations\n")
    {
        payload.push_str("from __future__ import annotations\n");
    }
    payload.push_str(&embed_prelude);
    payload.push_str(&portable_bridge_header);

    if !bridge.post_def_bindings.is_empty() {
        let mut lines: Vec<String> = body_no_future.lines().map(|l| l.to_string()).collect();
        let header_offset = transformed.header_line_count.saturating_sub(
            if transformed
                .python_source
                .starts_with("from __future__ import annotations\n")
            {
                1
            } else {
                0
            },
        );
        let mut insertions: Vec<(usize, String)> = Vec::new();
        for (py_name, bind_stmt) in &bridge.post_def_bindings {
            if let Some(hf) = hir.get_function(py_name) {
                let idx = (header_offset + hf.end_line).min(lines.len());
                insertions.push((idx, bind_stmt.clone()));
            }
        }
        insertions.sort_by_key(|a| std::cmp::Reverse(a.0));
        for (idx, stmt) in insertions {
            lines.insert(idx, stmt);
        }
        payload.push_str(&lines.join("\n"));
        payload.push('\n');
    } else {
        payload.push_str(body_no_future);
    }

    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)?;
        }
    }
    std::fs::write(output, &payload)?;

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = std::fs::metadata(output)?.permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(output, perms)?;
    }

    Ok(output.to_path_buf())
}
