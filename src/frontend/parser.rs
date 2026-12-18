use crate::diagnostics::{Diagnostic, ErrorCode};
use crate::source_map::SourceMap;
use ruff_python_ast::{Mod, ModModule, PythonVersion};
use ruff_python_parser::{Mode, ParseOptions};

pub struct ParsedAst {
    pub module: ModModule,
}

/// Parse Python 3.14+ (or 0-shift lowered `.pys`) source using `ruff_python_parser = "=0.0.24"`.
/// All syntax errors are mapped to exact 1-based Unicode (line, column) coordinates via `SourceMap`.
pub fn parse_module_py314(
    lowered_source: &str,
    original_source: &str,
) -> Result<ParsedAst, Vec<Diagnostic>> {
    let opts = ParseOptions::from(Mode::Module).with_target_version(PythonVersion::PY314);
    let sm = SourceMap::from_source(original_source);

    match ruff_python_parser::parse(lowered_source, opts) {
        Ok(parsed) => {
            if !parsed.errors().is_empty() {
                let diags = parsed
                    .errors()
                    .iter()
                    .map(|e| {
                        let start = usize::from(e.location.start());
                        let end = usize::from(e.location.end());
                        let p1 = sm.byte_to_pos(original_source, start);
                        let p2 = sm.byte_to_pos(original_source, end);
                        Diagnostic::error(
                            p1.line,
                            p1.column,
                            ErrorCode::E008,
                            format!("Syntax error: {}", e.error),
                            Some("Fix the syntax error at this location".to_string()),
                        )
                        .with_end(p2.line, p2.column)
                    })
                    .collect();
                return Err(diags);
            }
            match parsed.into_syntax() {
                Mod::Module(module) => Ok(ParsedAst { module }),
                Mod::Expression(_) => Err(vec![Diagnostic::error(
                    1,
                    1,
                    ErrorCode::E008,
                    "Expected module, got expression",
                    None,
                )]),
            }
        }
        Err(e) => {
            let start = usize::from(e.location.start());
            let end = usize::from(e.location.end());
            let p1 = sm.byte_to_pos(original_source, start);
            let p2 = sm.byte_to_pos(original_source, end);
            Err(vec![Diagnostic::error(
                p1.line,
                p1.column,
                ErrorCode::E008,
                format!("Syntax error: {}", e.error),
                Some("Fix the syntax error at this location".to_string()),
            )
            .with_end(p2.line, p2.column)])
        }
    }
}
