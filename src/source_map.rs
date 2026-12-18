use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

/// 1-based line and 1-based Unicode scalar character column.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub struct SourcePos {
    pub line: usize,
    pub column: usize,
}

impl SourcePos {
    pub fn new(line: usize, column: usize) -> Self {
        Self { line, column }
    }
}

/// Bi-directional UTF-8 byte offset <-> (1-based line, 1-based Unicode char column)
/// plus generated-line -> original-line traceback mapping.
#[derive(Debug, Clone)]
pub struct SourceMap {
    line_starts: Vec<usize>,
    source_len: usize,
    /// Optional mapping from generated Python/C++ 1-based line number to original `.pys` 1-based line number.
    gen_to_orig_line: BTreeMap<usize, usize>,
}

impl SourceMap {
    pub fn from_source(source: &str) -> Self {
        let mut line_starts = vec![0usize];
        for (idx, b) in source.bytes().enumerate() {
            if b == b'\n' {
                line_starts.push(idx + 1);
            }
        }
        Self {
            line_starts,
            source_len: source.len(),
            gen_to_orig_line: BTreeMap::new(),
        }
    }

    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Convert a UTF-8 byte offset into a 1-based (line, Unicode scalar column).
    /// Handles multi-byte UTF-8 (Lao `ພາສາລາວ`, CJK, emoji) accurately.
    pub fn byte_to_pos(&self, source: &str, byte_offset: usize) -> SourcePos {
        let clamped = byte_offset.min(self.source_len);
        let line_idx = match self.line_starts.binary_search(&clamped) {
            Ok(i) => i,
            Err(i) => i.saturating_sub(1),
        };
        let line_start = self.line_starts[line_idx];
        // Snap to valid UTF-8 char boundary safely
        let mut safe_end = clamped;
        while safe_end > line_start && !source.is_char_boundary(safe_end) {
            safe_end -= 1;
        }
        let col_chars = source[line_start..safe_end].chars().count();
        SourcePos {
            line: line_idx + 1,
            column: col_chars + 1,
        }
    }

    /// Convert 1-based (line, Unicode char column) back to a UTF-8 byte offset.
    pub fn pos_to_byte(&self, source: &str, pos: SourcePos) -> Option<usize> {
        if pos.line == 0 || pos.column == 0 || pos.line > self.line_starts.len() {
            return None;
        }
        let line_idx = pos.line - 1;
        let line_start = self.line_starts[line_idx];
        let line_end = if line_idx + 1 < self.line_starts.len() {
            self.line_starts[line_idx + 1]
        } else {
            source.len()
        };
        let slice = &source[line_start..line_end];
        let target_char = pos.column - 1;
        let mut count = 0usize;
        for (rel_byte, _) in slice.char_indices() {
            if count == target_char {
                return Some(line_start + rel_byte);
            }
            count += 1;
        }
        if count == target_char {
            Some(line_end)
        } else {
            None
        }
    }

    pub fn record_generated_line(&mut self, gen_line: usize, orig_line: usize) {
        self.gen_to_orig_line.insert(gen_line, orig_line);
    }

    pub fn map_generated_line(&self, gen_line: usize) -> Option<usize> {
        self.gen_to_orig_line.get(&gen_line).copied()
    }

    pub fn line_text<'a>(&self, source: &'a str, line_1based: usize) -> Option<&'a str> {
        if line_1based == 0 || line_1based > self.line_starts.len() {
            return None;
        }
        let idx = line_1based - 1;
        let start = self.line_starts[idx];
        let mut end = if idx + 1 < self.line_starts.len() {
            self.line_starts[idx + 1]
        } else {
            source.len()
        };
        if end > start && source.as_bytes()[end - 1] == b'\n' {
            end -= 1;
        }
        if end > start && source.as_bytes()[end - 1] == b'\r' {
            end -= 1;
        }
        Some(&source[start..end])
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lao_utf8_column_mapping_is_exact() {
        let src = "x = \"ພາສາລາວ\"; y = 1\n";
        let sm = SourceMap::from_source(src);
        let y_byte = src.find('y').unwrap();
        // 'x'(1) ' '(2) '='(3) ' '(4) '"'(5) ພ(6) າ(7) ສ(8) າ(9) ລ(10) າ(11) ວ(12) '"'(13) ';'(14) ' '(15) 'y'(16)
        let pos = sm.byte_to_pos(src, y_byte);
        assert_eq!(pos, SourcePos::new(1, 16));
        assert_eq!(sm.pos_to_byte(src, pos), Some(y_byte));
    }
}
