use crate::diagnostics::{Diagnostic, Severity};
use crate::frontend::compile_source;
use crate::frontend::parser::parse_module_py314;
use crate::frontend::preprocessor::preprocess_pys;
use crate::frontend::stubs::StubLoader;
use crate::frontend::types::PysType;
use crate::ir::explain::{build_explain_report, ExplainReport};
use crate::ir::hir::HirModule;
use crate::project::cache_db::sha256_hex;
use crate::project::config::discover_project;
use crate::source_map::SourceMap;
use ruff_python_ast::{Expr, Stmt};
use ruff_text_size::Ranged;
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::io::{self, BufRead, Read, Write};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct CachedDocument {
    pub source_sha256: String,
    pub sig_sha256: String,
    pub module_stem: String,
    pub imported_modules: HashSet<String>,
    pub diagnostics: Vec<Diagnostic>,
    pub diagnostics_notification: Value,
    pub explain: Option<ExplainReport>,
    pub hir: Option<HirModule>,
    pub symbol_defs: HashMap<String, (usize, usize)>,
    pub enum_members: HashMap<String, Vec<String>>,
    pub class_members: HashMap<String, Vec<(String, u32)>>,
}

#[derive(Default)]
pub struct LspState {
    pub documents: HashMap<String, String>,
    pub cache: HashMap<String, CachedDocument>,
    pub shutdown_requested: bool,
}

fn hex_val(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

pub fn percent_decode_uri(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let (Some(hi), Some(lo)) = (hex_val(bytes[i + 1]), hex_val(bytes[i + 2])) {
                out.push((hi << 4) | lo);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn percent_encode_uri_path(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        match b {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' | b'/' | b':' => {
                out.push(b as char);
            }
            _ => out.push_str(&format!("%{:02X}", b)),
        }
    }
    out
}

pub fn uri_to_path(uri: &str) -> PathBuf {
    let stripped = uri.strip_prefix("file://").unwrap_or(uri);
    let decoded = percent_decode_uri(stripped);
    let bytes = decoded.as_bytes();
    // Strip leading `/` before a Windows drive letter (`file:///C:/...` -> `C:/...`)
    let normalized = if bytes.len() >= 3
        && bytes[0] == b'/'
        && bytes[1].is_ascii_alphabetic()
        && bytes[2] == b':'
    {
        &decoded[1..]
    } else {
        decoded.as_str()
    };
    PathBuf::from(normalized)
}

pub fn path_to_uri(path: &Path) -> String {
    let abs = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = abs.to_string_lossy().replace('\\', "/");
    // Strip Windows verbatim prefix `\\?\` -> `//?/` if present
    if let Some(rest) = s.strip_prefix("//?/") {
        s = rest.to_string();
    }
    let encoded = percent_encode_uri_path(&s);
    let sb = encoded.as_bytes();
    if sb.len() >= 2 && sb[0].is_ascii_alphabetic() && sb[1] == b':' {
        format!("file:///{encoded}")
    } else if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}

fn is_ident_char(c: char) -> bool {
    c.is_ascii_alphanumeric() || c == '_'
}

fn ident_at_position(text: &str, line_0: usize, char_0: usize) -> Option<String> {
    let line = text.lines().nth(line_0)?;
    let chars: Vec<char> = line.chars().collect();
    if chars.is_empty() {
        return None;
    }
    let idx = if char_0 < chars.len() && is_ident_char(chars[char_0]) {
        char_0
    } else if char_0 > 0 && char_0 <= chars.len() && is_ident_char(chars[char_0 - 1]) {
        char_0 - 1
    } else {
        return None;
    };
    let mut start = idx;
    while start > 0 && is_ident_char(chars[start - 1]) {
        start -= 1;
    }
    let mut end = idx + 1;
    while end < chars.len() && is_ident_char(chars[end]) {
        end += 1;
    }
    if start < end {
        Some(chars[start..end].iter().collect())
    } else {
        None
    }
}

fn ranges_overlap(a: &Value, b_start_line: usize, b_end_line: usize) -> bool {
    let a_start = a["start"]["line"].as_u64().unwrap_or(0) as usize;
    let a_end = a["end"]["line"].as_u64().unwrap_or(a_start as u64) as usize;
    !(a_end < b_start_line || b_end_line < a_start)
}

type SymbolIndex = (
    HashMap<String, (usize, usize)>,
    HashMap<String, Vec<String>>,
    HashMap<String, Vec<(String, u32)>>,
);

fn extract_symbols_and_members(source: &str, lowered_parse_source: &str) -> SymbolIndex {
    let mut symbol_defs = HashMap::new();
    let mut enum_members: HashMap<String, Vec<String>> = HashMap::new();
    let mut class_members: HashMap<String, Vec<(String, u32)>> = HashMap::new();

    let sm = SourceMap::from_source(source);
    let Ok(parsed) = parse_module_py314(lowered_parse_source, source) else {
        return (symbol_defs, enum_members, class_members);
    };

    for stmt in &parsed.module.body {
        match stmt {
            Stmt::FunctionDef(f) => {
                let p = sm.byte_to_pos(source, usize::from(f.range().start()));
                symbol_defs.insert(f.name.to_string(), (p.line, p.column));
            }
            Stmt::ClassDef(cls) => {
                let p = sm.byte_to_pos(source, usize::from(cls.range().start()));
                let cname = cls.name.to_string();
                symbol_defs.insert(cname.clone(), (p.line, p.column));
                let is_enum = cls.bases().iter().any(|b| {
                    matches!(b, Expr::Name(n) if matches!(n.id.as_str(), "Enum" | "StrEnum" | "IntEnum"))
                });
                let mut members = Vec::new();
                let mut emems = Vec::new();
                for inner in &cls.body {
                    match inner {
                        Stmt::FunctionDef(m) => {
                            let is_prop = m.decorator_list.iter().any(
                                |d| matches!(&d.expression, Expr::Name(n) if n.id.as_str() == "property"),
                            );
                            // LSP CompletionItemKind: Property=10, Method=2, Field=5
                            let kind = if is_prop { 10 } else { 2 };
                            members.push((m.name.to_string(), kind));
                        }
                        Stmt::AnnAssign(aa) => {
                            if let Expr::Name(n) = aa.target.as_ref() {
                                members.push((n.id.to_string(), 5));
                                if is_enum {
                                    emems.push(n.id.to_string());
                                }
                            }
                        }
                        Stmt::Assign(a) => {
                            for t in &a.targets {
                                if let Expr::Name(n) = t {
                                    members.push((n.id.to_string(), 5));
                                    if is_enum {
                                        emems.push(n.id.to_string());
                                    }
                                }
                            }
                        }
                        _ => {}
                    }
                }
                if !members.is_empty() {
                    class_members.insert(cname.clone(), members);
                }
                if is_enum && !emems.is_empty() {
                    enum_members.insert(cname, emems);
                }
            }
            Stmt::TypeAlias(ta) => {
                if let Expr::Name(n) = ta.name.as_ref() {
                    let p = sm.byte_to_pos(source, usize::from(ta.range().start()));
                    symbol_defs.insert(n.id.to_string(), (p.line, p.column));
                }
            }
            Stmt::Assign(a) => {
                for t in &a.targets {
                    if let Expr::Name(n) = t {
                        let p = sm.byte_to_pos(source, usize::from(n.range().start()));
                        symbol_defs.insert(n.id.to_string(), (p.line, p.column));
                    }
                }
            }
            Stmt::AnnAssign(aa) => {
                if let Expr::Name(n) = aa.target.as_ref() {
                    let p = sm.byte_to_pos(source, usize::from(n.range().start()));
                    symbol_defs.insert(n.id.to_string(), (p.line, p.column));
                }
            }
            _ => {}
        }
    }

    (symbol_defs, enum_members, class_members)
}

fn find_symbol_in_file(path: &Path, symbol: &str) -> Option<(usize, usize)> {
    let text = std::fs::read_to_string(path).ok()?;
    let is_pys = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case("pys"));
    let lowered = if is_pys {
        preprocess_pys(&text).lowered_source
    } else {
        text.clone()
    };
    let (defs, _, _) = extract_symbols_and_members(&text, &lowered);
    defs.get(symbol).copied()
}

fn location_json(uri: &str, line_1: usize, col_1: usize) -> Value {
    let l0 = line_1.saturating_sub(1);
    let c0 = col_1.saturating_sub(1);
    json!({
        "uri": uri,
        "range": {
            "start": { "line": l0, "character": c0 },
            "end": { "line": l0, "character": c0 }
        }
    })
}

fn resolve_definition(uri: &str, line_0: usize, char_0: usize, state: &LspState) -> Value {
    let Some(text) = state.documents.get(uri) else {
        return Value::Null;
    };
    let Some(ident) = ident_at_position(text, line_0, char_0) else {
        return Value::Null;
    };
    let Some(cached) = state.cache.get(uri) else {
        return Value::Null;
    };

    if let Some(&(l, c)) = cached.symbol_defs.get(&ident) {
        return location_json(uri, l, c);
    }

    if let Some(hir) = &cached.hir {
        let cur_path = uri_to_path(uri);
        let cur_dir = cur_path
            .parent()
            .unwrap_or_else(|| Path::new("."))
            .to_path_buf();
        let (project_root, _) = discover_project(&cur_path);
        let loader = StubLoader::new(cur_dir, project_root);

        for imp in &hir.imports {
            let matches_name = imp.names.iter().any(|n| n == &ident || n == "*");
            let matches_mod = imp.module == ident
                || imp
                    .module
                    .rsplit('.')
                    .next()
                    .is_some_and(|tail| tail == ident);
            if !matches_name && !matches_mod {
                continue;
            }
            let target = loader
                .find_local_pys_file_with_level(&imp.module, imp.level)
                .or_else(|| loader.find_module_file_with_level(&imp.module, imp.level));
            if let Some(target_path) = target {
                let target_uri = path_to_uri(&target_path);
                if matches_mod && !matches_name {
                    return location_json(&target_uri, 1, 1);
                }
                if let Some((l, c)) = find_symbol_in_file(&target_path, &ident) {
                    return location_json(&target_uri, l, c);
                }
            }
        }
    }

    Value::Null
}

fn completion_item(label: &str, kind: u32, detail: &str) -> Value {
    json!({
        "label": label,
        "kind": kind,
        "detail": detail
    })
}

fn resolve_completions(uri: &str, line_0: usize, char_0: usize, state: &LspState) -> Value {
    let Some(text) = state.documents.get(uri) else {
        return json!([]);
    };
    let line = text.lines().nth(line_0).unwrap_or("");
    let prefix: String = line.chars().take(char_0).collect();
    let cached = state.cache.get(uri);

    let mut items: Vec<Value> = Vec::new();
    let mut seen: HashSet<String> = HashSet::new();
    let mut push_item = |label: &str, kind: u32, detail: &str| {
        if seen.insert(label.to_string()) {
            items.push(completion_item(label, kind, detail));
        }
    };

    // Bracket string trigger: `obj["` or `obj['`
    let trimmed_before = prefix.trim_end();
    if let Some(bracket_pos) = trimmed_before.rfind("[\"") {
        let obj_part = trimmed_before[..bracket_pos].trim_end();
        let ident: String = obj_part
            .chars()
            .rev()
            .take_while(|c| is_ident_char(*c))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Some(hir) = cached.and_then(|c| c.hir.as_ref()) {
            if let Some(PysType::Object(shape)) = hir.top_level_vars.get(&ident) {
                for f in &shape.fields {
                    push_item(&f.name, 5, &format!("{}", f.ty));
                }
                return json!(items);
            }
            for func in &hir.functions {
                for p in &func.sig.params {
                    if p.name == ident {
                        if let PysType::Object(shape) = &p.ty {
                            for f in &shape.fields {
                                push_item(&f.name, 5, &format!("{}", f.ty));
                            }
                            return json!(items);
                        }
                    }
                }
            }
        }
    }
    if let Some(bracket_pos) = trimmed_before.rfind("['") {
        let obj_part = trimmed_before[..bracket_pos].trim_end();
        let ident: String = obj_part
            .chars()
            .rev()
            .take_while(|c| is_ident_char(*c))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if let Some(hir) = cached.and_then(|c| c.hir.as_ref()) {
            if let Some(PysType::Object(shape)) = hir.top_level_vars.get(&ident) {
                for f in &shape.fields {
                    push_item(&f.name, 5, &format!("{}", f.ty));
                }
                return json!(items);
            }
            for func in &hir.functions {
                for p in &func.sig.params {
                    if p.name == ident {
                        if let PysType::Object(shape) = &p.ty {
                            for f in &shape.fields {
                                push_item(&f.name, 5, &format!("{}", f.ty));
                            }
                            return json!(items);
                        }
                    }
                }
            }
        }
    }

    // Dot trigger: `ident.` or `ident.pre`
    if let Some(dot_pos) = prefix.rfind('.') {
        let before_dot = prefix[..dot_pos].trim_end();
        let ident: String = before_dot
            .chars()
            .rev()
            .take_while(|c| is_ident_char(*c))
            .collect::<String>()
            .chars()
            .rev()
            .collect();
        if !ident.is_empty() {
            if ident == "math" {
                for (name, kind, det) in [
                    ("pi", 21, "float"),
                    ("e", 21, "float"),
                    ("tau", 21, "float"),
                    ("sqrt", 3, "(x: float) -> float"),
                    ("exp", 3, "(x: float) -> float"),
                    ("log", 3, "(x: float) -> float"),
                    ("log2", 3, "(x: float) -> float"),
                    ("log10", 3, "(x: float) -> float"),
                    ("sin", 3, "(x: float) -> float"),
                    ("cos", 3, "(x: float) -> float"),
                    ("tan", 3, "(x: float) -> float"),
                    ("fabs", 3, "(x: float) -> float"),
                    ("floor", 3, "(x: float) -> int"),
                    ("ceil", 3, "(x: float) -> int"),
                    ("pow", 3, "(x: float, y: float) -> float"),
                    ("hypot", 3, "(x: float, y: float) -> float"),
                ] {
                    push_item(name, kind, det);
                }
                return json!(items);
            }

            if let Some(c) = cached {
                if let Some(emems) = c.enum_members.get(&ident) {
                    for m in emems {
                        push_item(m, 20, &format!("{ident}.{m}"));
                    }
                    push_item("name", 10, "str");
                    push_item("value", 10, "enum value");
                    return json!(items);
                }
                if let Some(cmems) = c.class_members.get(&ident) {
                    for (m, kind) in cmems {
                        push_item(m, *kind, &format!("{ident}.{m}"));
                    }
                    return json!(items);
                }
                if let Some(hir) = &c.hir {
                    let var_ty = hir.top_level_vars.get(&ident).cloned().or_else(|| {
                        hir.functions.iter().find_map(|f| {
                            f.sig
                                .params
                                .iter()
                                .find(|p| p.name == ident)
                                .map(|p| p.ty.clone())
                        })
                    });
                    if let Some(ty) = var_ty {
                        match ty {
                            PysType::Class(cname) => {
                                if let Some(cmems) = c.class_members.get(&cname) {
                                    for (m, kind) in cmems {
                                        push_item(m, *kind, &format!("{cname}.{m}"));
                                    }
                                }
                                if c.enum_members.contains_key(&cname) {
                                    push_item("name", 10, "str");
                                    push_item("value", 10, "enum value");
                                }
                                return json!(items);
                            }
                            PysType::Object(shape) => {
                                for f in &shape.fields {
                                    push_item(&f.name, 5, &format!("{}", f.ty));
                                }
                                for m in ["get", "keys", "values", "items", "pop", "update"] {
                                    push_item(m, 2, "dict method");
                                }
                                return json!(items);
                            }
                            PysType::List(_) => {
                                for m in [
                                    "append", "extend", "pop", "clear", "copy", "insert",
                                    "reverse", "sort",
                                ] {
                                    push_item(m, 2, "list method");
                                }
                                return json!(items);
                            }
                            PysType::Str => {
                                for m in [
                                    "upper",
                                    "lower",
                                    "strip",
                                    "split",
                                    "join",
                                    "replace",
                                    "startswith",
                                    "endswith",
                                    "find",
                                ] {
                                    push_item(m, 2, "str method");
                                }
                                return json!(items);
                            }
                            PysType::Dict(_, _) => {
                                for m in
                                    ["get", "keys", "values", "items", "pop", "update", "clear"]
                                {
                                    push_item(m, 2, "dict method");
                                }
                                return json!(items);
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
        return json!(items);
    }

    // Identifier / keyword / prelude completion
    if let Some(c) = cached {
        for sym in c.symbol_defs.keys() {
            push_item(sym, 6, "local symbol");
        }
    }
    for kw in [
        "interface",
        "par_range",
        "i64_array",
        "f64_array",
        "parse_json",
        "schema_of",
        "pure",
        "allow",
        "fast_math",
        "NewType",
        "Enum",
        "StrEnum",
        "IntEnum",
        "Protocol",
        "Literal",
        "Generic",
        "TypeVar",
        "dataclass",
        "property",
        "classmethod",
        "staticmethod",
    ] {
        push_item(kw, 14, "sabik prelude");
    }
    json!(items)
}

/// Handle a single LSP JSON-RPC 2.0 message with incremental `sig_sha256` workspace caching:
/// - Identical `source_sha256` skips re-compilation completely,
/// - Body-only edits (`sig_sha256` unchanged) only re-publish the edited document,
/// - Exported signature edits (`sig_sha256` changed) automatically re-check open dependent documents,
/// - `textDocument/hover` serves instantaneously from `CachedDocument.explain` with zero re-parsing,
/// - Supports `codeAction` (FixPatch quick fixes), `definition` (local & cross-file), and `completion`.
pub fn handle_lsp_message(msg: &Value, state: &mut LspState) -> Vec<Value> {
    let id = msg.get("id").cloned();
    let method = msg.get("method").and_then(|m| m.as_str()).unwrap_or("");
    let params = msg.get("params").cloned().unwrap_or_else(|| json!({}));

    match method {
        "initialize" => vec![json!({
            "jsonrpc": "2.0",
            "id": id,
            "result": {
                "capabilities": {
                    "textDocumentSync": 1,
                    "hoverProvider": true,
                    "codeActionProvider": true,
                    "definitionProvider": true,
                    "completionProvider": {
                        "triggerCharacters": [".", "[", "\"", "'"]
                    }
                },
                "serverInfo": {
                    "name": "sabik-lsp",
                    "version": env!("CARGO_PKG_VERSION")
                }
            }
        })],
        "shutdown" => {
            state.shutdown_requested = true;
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": Value::Null
            })]
        }
        "textDocument/didOpen" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            let text = params["textDocument"]["text"]
                .as_str()
                .unwrap_or("")
                .to_string();
            state.documents.insert(uri.clone(), text.clone());
            update_document_incremental(&uri, &text, state)
        }
        "textDocument/didChange" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if let Some(changes) = params["contentChanges"].as_array() {
                if let Some(last) = changes.last() {
                    if let Some(text) = last["text"].as_str() {
                        state.documents.insert(uri.clone(), text.to_string());
                        return update_document_incremental(&uri, text, state);
                    }
                }
            }
            Vec::new()
        }
        "textDocument/didSave" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            if let Some(text) = state.documents.get(&uri).cloned() {
                return update_document_incremental(&uri, &text, state);
            }
            Vec::new()
        }
        "textDocument/didClose" => {
            let uri = params["textDocument"]["uri"]
                .as_str()
                .unwrap_or("")
                .to_string();
            state.documents.remove(&uri);
            state.cache.remove(&uri);
            vec![json!({
                "jsonrpc": "2.0",
                "method": "textDocument/publishDiagnostics",
                "params": {
                    "uri": uri,
                    "diagnostics": []
                }
            })]
        }
        "textDocument/hover" => {
            let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
            let line_0 = params["position"]["line"].as_u64().unwrap_or(0) as usize;
            let target_line = line_0 + 1;
            let hover_text = state
                .cache
                .get(uri)
                .and_then(|cached| cached.explain.as_ref())
                .and_then(|explain| {
                    explain
                        .functions
                        .iter()
                        .find(|f| f.line == target_line)
                        .map(|f| {
                            format!(
                                "`def {}` — tier: `{:?}`, effects: `[{}]`",
                                f.name,
                                f.tier,
                                f.effects.join(", ")
                            )
                        })
                });
            let result = match hover_text {
                Some(md) => json!({ "contents": { "kind": "markdown", "value": md } }),
                None => Value::Null,
            };
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result
            })]
        }
        "textDocument/codeAction" => {
            let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
            let req_range = &params["range"];
            let mut actions = Vec::new();
            if let Some(cached) = state.cache.get(uri) {
                for d in &cached.diagnostics {
                    let Some(patch) = &d.fix_patch else {
                        continue;
                    };
                    let d_start = d.line.saturating_sub(1);
                    let d_end = d.end_line.unwrap_or(d.line).saturating_sub(1);
                    if !ranges_overlap(req_range, d_start, d_end) {
                        continue;
                    }
                    let ps_line = patch.start_line.saturating_sub(1);
                    let ps_col = patch.start_col.saturating_sub(1);
                    let pe_line = patch.end_line.saturating_sub(1);
                    let pe_col = patch.end_col.saturating_sub(1);
                    let title = format!("Sabik fix ({}): {}", d.code.as_str(), d.message);
                    actions.push(json!({
                        "title": title,
                        "kind": "quickfix",
                        "isPreferred": patch.confidence == "high",
                        "edit": {
                            "changes": {
                                uri: [
                                    {
                                        "range": {
                                            "start": { "line": ps_line, "character": ps_col },
                                            "end": { "line": pe_line, "character": pe_col }
                                        },
                                        "newText": patch.replacement
                                    }
                                ]
                            }
                        }
                    }));
                }
            }
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": actions
            })]
        }
        "textDocument/definition" => {
            let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
            let line_0 = params["position"]["line"].as_u64().unwrap_or(0) as usize;
            let char_0 = params["position"]["character"].as_u64().unwrap_or(0) as usize;
            let result = resolve_definition(uri, line_0, char_0, state);
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result
            })]
        }
        "textDocument/completion" => {
            let uri = params["textDocument"]["uri"].as_str().unwrap_or("");
            let line_0 = params["position"]["line"].as_u64().unwrap_or(0) as usize;
            let char_0 = params["position"]["character"].as_u64().unwrap_or(0) as usize;
            let result = resolve_completions(uri, line_0, char_0, state);
            vec![json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result
            })]
        }
        _ => Vec::new(),
    }
}

fn compile_and_cache(uri: &str, text: &str) -> CachedDocument {
    let path = uri_to_path(uri);
    let module_stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("")
        .to_string();
    let source_sha256 = sha256_hex(text.as_bytes());
    let compiled = compile_source(&path, text, false);

    let sig_sha256 = compiled
        .hir
        .as_ref()
        .map(|h| h.hashes.sig_sha256.clone())
        .unwrap_or_else(|| source_sha256.clone());

    let imported_modules: HashSet<String> = compiled
        .hir
        .as_ref()
        .map(|h| h.imports.iter().map(|i| i.module.clone()).collect())
        .unwrap_or_default();

    let explain = match (&compiled.hir, &compiled.effects, &compiled.analysis) {
        (Some(h), Some(e), Some(a)) => Some(build_explain_report(h, e, a)),
        _ => None,
    };

    let (symbol_defs, enum_members, class_members) =
        extract_symbols_and_members(text, &compiled.lowered_parse_source);

    let lsp_diags: Vec<Value> = compiled
        .diagnostics
        .iter()
        .map(|d| {
            let sev = match d.severity {
                Severity::Error => 1,
                Severity::Warning => 2,
                Severity::Info => 3,
            };
            let start_line = d.line.saturating_sub(1);
            let start_col = d.column.saturating_sub(1);
            let end_line = d.end_line.unwrap_or(d.line).saturating_sub(1);
            let end_col = d.end_column.unwrap_or(d.column + 1).saturating_sub(1);
            json!({
                "range": {
                    "start": {"line": start_line, "character": start_col},
                    "end": {"line": end_line, "character": end_col}
                },
                "severity": sev,
                "code": d.code.as_str(),
                "source": "sabik",
                "message": d.message
            })
        })
        .collect();

    let notif = json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri,
            "diagnostics": lsp_diags
        }
    });

    CachedDocument {
        source_sha256,
        sig_sha256,
        module_stem,
        imported_modules,
        diagnostics: compiled.diagnostics,
        diagnostics_notification: notif,
        explain,
        hir: compiled.hir,
        symbol_defs,
        enum_members,
        class_members,
    }
}

fn update_document_incremental(uri: &str, text: &str, state: &mut LspState) -> Vec<Value> {
    let new_src_hash = sha256_hex(text.as_bytes());
    if let Some(prev) = state.cache.get(uri) {
        if prev.source_sha256 == new_src_hash {
            return vec![prev.diagnostics_notification.clone()];
        }
    }

    let prev_sig = state.cache.get(uri).map(|c| c.sig_sha256.clone());
    let mut cached = compile_and_cache(uri, text);
    // Preserve last valid semantic index across transient mid-typing syntax errors
    // so dot/bracket completion and definition keep working while typing.
    if cached.hir.is_none() {
        if let Some(prev) = state.cache.get(uri) {
            cached.hir = prev.hir.clone();
            if cached.symbol_defs.is_empty() {
                cached.symbol_defs = prev.symbol_defs.clone();
            }
            if cached.enum_members.is_empty() {
                cached.enum_members = prev.enum_members.clone();
            }
            if cached.class_members.is_empty() {
                cached.class_members = prev.class_members.clone();
            }
        }
    }
    let sig_changed = prev_sig
        .as_deref()
        .map(|old| old != cached.sig_sha256.as_str())
        .unwrap_or(false);
    let edited_stem = cached.module_stem.clone();
    let mut notifications = vec![cached.diagnostics_notification.clone()];
    state.cache.insert(uri.to_string(), cached);

    // Transitive workspace invalidation: re-check open dependents ONLY when `sig_sha256` changed!
    if sig_changed && !edited_stem.is_empty() {
        let dep_uris: Vec<String> = state
            .cache
            .iter()
            .filter(|(other_uri, doc)| {
                other_uri.as_str() != uri && doc.imported_modules.contains(&edited_stem)
            })
            .map(|(u, _)| u.clone())
            .collect();

        for dep_uri in dep_uris {
            if let Some(dep_text) = state.documents.get(&dep_uri).cloned() {
                let dep_cached = compile_and_cache(&dep_uri, &dep_text);
                notifications.push(dep_cached.diagnostics_notification.clone());
                state.cache.insert(dep_uri, dep_cached);
            }
        }
    }

    notifications
}

/// Run the Content-Length framed LSP server over stdin/stdout (`sabik lsp`).
pub fn run_lsp_stdio_server() -> io::Result<()> {
    let stdin = io::stdin();
    let mut reader = stdin.lock();
    let mut stdout = io::stdout();
    let mut state = LspState::default();

    loop {
        let mut content_len: usize = 0;
        let mut header_line = String::new();
        loop {
            header_line.clear();
            let n = reader.read_line(&mut header_line)?;
            if n == 0 {
                return Ok(());
            }
            let trimmed = header_line.trim();
            if trimmed.is_empty() {
                break;
            }
            if let Some(val) = trimmed.strip_prefix("Content-Length:") {
                content_len = val.trim().parse().unwrap_or(0);
            }
        }
        if content_len == 0 {
            continue;
        }
        let mut body = vec![0u8; content_len];
        reader.read_exact(&mut body)?;
        if let Ok(msg) = serde_json::from_slice::<Value>(&body) {
            if msg.get("method").and_then(|m| m.as_str()) == Some("exit") {
                return Ok(());
            }
            for outgoing in handle_lsp_message(&msg, &mut state) {
                let payload = serde_json::to_string(&outgoing).unwrap_or_default();
                write!(
                    stdout,
                    "Content-Length: {}\r\n\r\n{}",
                    payload.len(),
                    payload
                )?;
                stdout.flush()?;
            }
        }
    }
}
