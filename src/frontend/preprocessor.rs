use ruff_python_ast::token::TokenKind;
use ruff_python_ast::PythonVersion;
use ruff_python_parser::{Mode, ParseOptions};
use ruff_text_size::Ranged;
use std::collections::HashSet;

#[derive(Debug, Clone)]
pub struct PreprocessOutput {
    /// Source with 0-byte-shift `interface` -> `class    ` lowering for `ruff_python_parser`.
    pub lowered_source: String,
    /// Byte start offsets of `StmtClassDef` nodes that originated from `.pys` `interface` declarations.
    pub interface_offsets: HashSet<u32>,
}

impl PreprocessOutput {
    pub fn identity(source: &str) -> Self {
        Self {
            lowered_source: source.to_string(),
            interface_offsets: HashSet::new(),
        }
    }
}

/// Lexer-verified 0-byte-shift preprocessor for `.pys`.
///
/// Key guarantees:
/// 1. Inline `{ name: str, age: int }` and `{"from": str}` annotations are left completely untouched
///    because `ruff_python_parser` (`PY314`) parses them natively into `ast::Expr::Dict` with zero text shifts.
/// 2. `interface Name:` / `interface Name(Base):` / `interface Name[T]:` at `paren_depth == 0`
///    and statement start replaces the exact 9-byte token `interface` with the 9-byte `class    `,
///    preserving 100% byte/line/column offsets across the entire file.
/// 3. Variables or attributes named `interface` (`interface = "eth0"`, `obj.interface = 1`)
///    and strings/f-strings/comments containing `interface` are never modified.
pub fn preprocess_pys(source: &str) -> PreprocessOutput {
    let opts = ParseOptions::from(Mode::Module).with_target_version(PythonVersion::PY314);
    let parsed = ruff_python_parser::parse_unchecked(source, opts);
    let tokens = parsed.tokens();

    // Collect non-trivia tokens as (kind, start_byte, end_byte)
    let mut sig_tokens: Vec<(TokenKind, usize, usize)> = Vec::new();
    for tok in tokens.iter() {
        match tok.kind() {
            TokenKind::Comment | TokenKind::NonLogicalNewline => continue,
            kind => {
                let r = tok.range();
                sig_tokens.push((kind, usize::from(r.start()), usize::from(r.end())));
            }
        }
    }

    let mut bytes = source.as_bytes().to_vec();
    let mut interface_offsets = HashSet::new();

    let mut paren_depth: usize = 0;
    let mut at_stmt_start = true;

    for i in 0..sig_tokens.len() {
        let (kind, start, end) = sig_tokens[i];
        match kind {
            TokenKind::Lpar | TokenKind::Lsqb | TokenKind::Lbrace => {
                paren_depth += 1;
                at_stmt_start = false;
                continue;
            }
            TokenKind::Rpar | TokenKind::Rsqb | TokenKind::Rbrace => {
                paren_depth = paren_depth.saturating_sub(1);
                at_stmt_start = false;
                continue;
            }
            TokenKind::Newline | TokenKind::Indent | TokenKind::Dedent | TokenKind::Semi => {
                if paren_depth == 0 {
                    at_stmt_start = true;
                }
                continue;
            }
            _ => {}
        }

        if at_stmt_start
            && paren_depth == 0
            && kind == TokenKind::Identifier
            && &source[start..end] == "interface"
            && end - start == 9
        {
            // Verify next token is an identifier and followed by ':', '[', or '('
            if let (Some((k1, _, _)), Some((k2, _, _))) =
                (sig_tokens.get(i + 1), sig_tokens.get(i + 2))
            {
                if *k1 == TokenKind::Identifier
                    && matches!(*k2, TokenKind::Colon | TokenKind::Lsqb | TokenKind::Lpar)
                {
                    bytes[start..end].copy_from_slice(b"class    ");
                    interface_offsets.insert(start as u32);
                }
            }
        }

        at_stmt_start = false;
    }

    let lowered_source = String::from_utf8(bytes).unwrap_or_else(|_| source.to_string());
    PreprocessOutput {
        lowered_source,
        interface_offsets,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rewrites_interface_with_zero_shift_and_preserves_variable() {
        let src =
            "interface = \"eth0\"\ninterface User:\n    name: str\n    email: str | None = None\n";
        let out = preprocess_pys(src);
        assert_eq!(out.lowered_source.len(), src.len());
        assert!(out
            .lowered_source
            .starts_with("interface = \"eth0\"\nclass     User:"));
        assert_eq!(out.interface_offsets.len(), 1);
    }

    #[test]
    fn preserves_pep701_fstrings_and_multiline_strings() {
        let src = "s = f\"{u[\"name\"]}\"\ndoc = \"\"\"\ninterface Fake:\n    x: int\n\"\"\"\n";
        let out = preprocess_pys(src);
        assert_eq!(out.lowered_source, src);
        assert!(out.interface_offsets.is_empty());
    }
}
