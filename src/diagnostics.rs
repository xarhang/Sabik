use crate::source_map::{SourceMap, SourcePos};
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Severity {
    Error,
    Warning,
    Info,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ErrorCode {
    E001, // TypeMismatch
    E002, // IncompatibleReassignment
    E003, // MissingTypeAnnotation
    E004, // InterfaceFieldError
    E005, // UndefinedSymbol
    E006, // ArityMismatch
    E007, // InvalidSubscript
    E008, // SyntaxError
    E009, // RuntimeValidationError
    E010, // ImportResolutionError
    E011, // CapabilityViolation
    E012, // ParallelSafetyError
}

impl ErrorCode {
    pub fn as_str(&self) -> &'static str {
        match self {
            ErrorCode::E001 => "E001",
            ErrorCode::E002 => "E002",
            ErrorCode::E003 => "E003",
            ErrorCode::E004 => "E004",
            ErrorCode::E005 => "E005",
            ErrorCode::E006 => "E006",
            ErrorCode::E007 => "E007",
            ErrorCode::E008 => "E008",
            ErrorCode::E009 => "E009",
            ErrorCode::E010 => "E010",
            ErrorCode::E011 => "E011",
            ErrorCode::E012 => "E012",
        }
    }
}

/// Machine-applicable text edit patch (1-based line & 1-based Unicode char column).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct FixPatch {
    pub start_line: usize,
    pub start_col: usize,
    pub end_line: usize,
    pub end_col: usize,
    pub replacement: String,
    pub confidence: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Diagnostic {
    pub line: usize,
    pub column: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_line: Option<usize>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub end_column: Option<usize>,
    pub severity: Severity,
    pub code: ErrorCode,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub suggested_fix: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fix_patch: Option<FixPatch>,
}

impl Diagnostic {
    pub fn error(
        line: usize,
        column: usize,
        code: ErrorCode,
        message: impl Into<String>,
        suggested_fix: Option<String>,
    ) -> Self {
        Self {
            line,
            column,
            end_line: None,
            end_column: None,
            severity: Severity::Error,
            code,
            message: message.into(),
            suggested_fix,
            fix_patch: None,
        }
    }

    pub fn warning(
        line: usize,
        column: usize,
        code: ErrorCode,
        message: impl Into<String>,
        suggested_fix: Option<String>,
    ) -> Self {
        Self {
            line,
            column,
            end_line: None,
            end_column: None,
            severity: Severity::Warning,
            code,
            message: message.into(),
            suggested_fix,
            fix_patch: None,
        }
    }

    pub fn with_fix_patch(mut self, patch: FixPatch) -> Self {
        self.fix_patch = Some(patch);
        self
    }

    pub fn with_end(mut self, end_line: usize, end_column: usize) -> Self {
        self.end_line = Some(end_line);
        self.end_column = Some(end_column);
        self
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckReport {
    pub status: String,
    pub file: String,
    pub diagnostics: Vec<Diagnostic>,
}

impl CheckReport {
    pub fn new(file: impl Into<String>, diagnostics: Vec<Diagnostic>) -> Self {
        let has_err = diagnostics.iter().any(|d| d.severity == Severity::Error);
        Self {
            status: if has_err {
                "error".to_string()
            } else {
                "ok".to_string()
            },
            file: file.into(),
            diagnostics,
        }
    }

    pub fn has_errors(&self) -> bool {
        self.diagnostics
            .iter()
            .any(|d| d.severity == Severity::Error)
    }

    pub fn format_json(&self) -> String {
        serde_json::to_string_pretty(self).unwrap_or_else(|_| "{}".to_string())
    }

    pub fn format_human(&self, source: Option<&str>) -> String {
        if self.diagnostics.is_empty() {
            return format!("ok: {} (0 errors)", self.file);
        }
        let sm = source.map(SourceMap::from_source);
        let mut out = String::new();
        for d in &self.diagnostics {
            let sev = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "info",
            };
            out.push_str(&format!(
                "{}:{}:{}: {}[{}]: {}\n",
                self.file,
                d.line,
                d.column,
                sev,
                d.code.as_str(),
                d.message
            ));
            if let (Some(src), Some(map)) = (source, &sm) {
                if let Some(line_str) = map.line_text(src, d.line) {
                    out.push_str(&format!("  | {}\n", line_str));
                    let pad = " ".repeat(d.column.saturating_sub(1));
                    out.push_str(&format!("  | {}^\n", pad));
                }
            }
            if let Some(fix) = &d.suggested_fix {
                out.push_str(&format!("  = help: {}\n", fix));
            }
        }
        out
    }
}

/// Apply all non-overlapping machine-applicable `FixPatch` entries in reverse byte order.
pub fn apply_fix_patches(source: &str, diagnostics: &[Diagnostic]) -> (String, usize) {
    let sm = SourceMap::from_source(source);
    let mut byte_edits: Vec<(usize, usize, &str)> = Vec::new();
    for d in diagnostics {
        if let Some(p) = &d.fix_patch {
            if let (Some(s), Some(e)) = (
                sm.pos_to_byte(source, SourcePos::new(p.start_line, p.start_col)),
                sm.pos_to_byte(source, SourcePos::new(p.end_line, p.end_col)),
            ) {
                if s <= e && e <= source.len() {
                    byte_edits.push((s, e, p.replacement.as_str()));
                }
            }
        }
    }
    // Sort descending by start offset so earlier offsets stay valid
    byte_edits.sort_by(|a, b| b.0.cmp(&a.0).then(b.1.cmp(&a.1)));

    let mut result = source.to_string();
    let mut applied = 0usize;
    let mut last_start = usize::MAX;
    for (s, e, rep) in byte_edits {
        if e <= last_start {
            result.replace_range(s..e, rep);
            last_start = s;
            applied += 1;
        }
    }
    (result, applied)
}

/// Format one or more `CheckReport`s as a SARIF 2.1.0 JSON document for GitHub Code Scanning / CI.
pub fn format_sarif(reports: &[CheckReport]) -> String {
    let rules: Vec<serde_json::Value> = [
        (
            "E001",
            "TypeMismatch",
            "Type mismatch or definite-return / exhaustiveness violation",
        ),
        (
            "E002",
            "IncompatibleReassignment",
            "Incompatible variable reassignment or Final violation",
        ),
        (
            "E003",
            "MissingTypeAnnotation",
            "Missing type annotation in strict mode",
        ),
        (
            "E004",
            "InterfaceFieldError",
            "Missing or invalid field on interface/object",
        ),
        (
            "E005",
            "UndefinedSymbol",
            "Undefined variable, function, or type",
        ),
        (
            "E006",
            "ArityMismatch",
            "Invalid positional or keyword argument count/name",
        ),
        (
            "E007",
            "InvalidSubscript",
            "Invalid subscript key or non-subscriptable type",
        ),
        ("E008", "SyntaxError", "Python 3.14 syntax error"),
        (
            "E009",
            "RuntimeValidationError",
            "Boundary runtime schema validation error",
        ),
        (
            "E010",
            "ImportResolutionError",
            "Unable to resolve imported module",
        ),
        (
            "E011",
            "CapabilityViolation",
            "@pure or @allow capability contract violation",
        ),
        (
            "E012",
            "ParallelSafetyError",
            "Unsafe mutation or non-deterministic reduction in par_range",
        ),
    ]
    .iter()
    .map(|(id, name, desc)| {
        serde_json::json!({
            "id": id,
            "name": name,
            "shortDescription": { "text": desc }
        })
    })
    .collect();

    let mut results = Vec::new();
    for rep in reports {
        for d in &rep.diagnostics {
            let level = match d.severity {
                Severity::Error => "error",
                Severity::Warning => "warning",
                Severity::Info => "note",
            };
            results.push(serde_json::json!({
                "ruleId": d.code.as_str(),
                "level": level,
                "message": { "text": d.message },
                "locations": [
                    {
                        "physicalLocation": {
                            "artifactLocation": { "uri": rep.file },
                            "region": {
                                "startLine": d.line.max(1),
                                "startColumn": d.column.max(1),
                                "endLine": d.end_line.unwrap_or(d.line).max(1),
                                "endColumn": d.end_column.unwrap_or(d.column + 1).max(1)
                            }
                        }
                    }
                ]
            }));
        }
    }

    let doc = serde_json::json!({
        "$schema": "https://json.schemastore.org/sarif-2.1.0.json",
        "version": "2.1.0",
        "runs": [
            {
                "tool": {
                    "driver": {
                        "name": "sabik",
                        "version": env!("CARGO_PKG_VERSION"),
                        "informationUri": "https://xarhang.github.io/sabik/",
                        "rules": rules
                    }
                },
                "results": results
            }
        ]
    });
    serde_json::to_string_pretty(&doc).unwrap_or_else(|_| "{}".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn applies_fix_patch_on_utf8_source() {
        let src = "msg = \"ສະບາຍດີ\"\ndef add(a, b: int) -> int:\n    return a + b\n";
        let d = Diagnostic::error(2, 9, ErrorCode::E003, "Missing annotation", None)
            .with_fix_patch(FixPatch {
                start_line: 2,
                start_col: 9,
                end_line: 2,
                end_col: 10,
                replacement: "a: Any".to_string(),
                confidence: "high".to_string(),
            });
        let (fixed, count) = apply_fix_patches(src, &[d]);
        assert_eq!(count, 1);
        assert!(fixed.contains("def add(a: Any, b: int) -> int:"));
    }
}
