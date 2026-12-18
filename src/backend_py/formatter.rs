/// Deterministic canonical source formatter for `.pys` and `.py`:
/// - Normalizes CRLF -> LF,
/// - Strips trailing spaces/tabs per line,
/// - Collapses >2 consecutive blank lines to at most 2,
/// - Preserves `interface`, inline `{ k: T }`, PEP 701 f-strings, and UTF-8 comments verbatim,
/// - Ensures a single trailing newline.
pub fn format_pys_source(source: &str) -> String {
    let normalized = source.replace("\r\n", "\n");
    let mut out_lines: Vec<&str> = Vec::new();
    let mut blank_run = 0usize;

    for raw_line in normalized.lines() {
        let trimmed_end = raw_line.trim_end_matches([' ', '\t']);
        if trimmed_end.is_empty() {
            blank_run += 1;
            if blank_run <= 2 {
                out_lines.push("");
            }
        } else {
            blank_run = 0;
            out_lines.push(trimmed_end);
        }
    }

    while out_lines.last() == Some(&"") {
        out_lines.pop();
    }

    let mut out = out_lines.join("\n");
    if !out.is_empty() {
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn formats_pys_deterministically() {
        let raw = "interface User:   \r\n    name: str  \r\n\r\n\r\n\r\ndef f(u: {name: str}) -> str:  \r\n    return u[\"name\"]\t\r\n\r\n";
        let fmt = format_pys_source(raw);
        assert_eq!(
            fmt,
            "interface User:\n    name: str\n\n\ndef f(u: {name: str}) -> str:\n    return u[\"name\"]\n"
        );
        // Idempotent
        assert_eq!(format_pys_source(&fmt), fmt);
    }
}
