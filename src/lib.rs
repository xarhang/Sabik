pub mod ai;
pub mod backend_py;
pub mod cli;
pub mod codegen;
pub mod diagnostics;
pub mod frontend;
pub mod ir;
pub mod lsp;
pub mod project;
pub mod runtime;
pub mod source_map;

pub const LLMS_SPEC: &str = include_str!("../llms.txt");
pub const LLMS_FULL_SPEC: &str = include_str!("../llms-full.txt");
