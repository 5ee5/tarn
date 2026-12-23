//! The Tarn toolchain as a library. The `tarn` binary is a thin wrapper.

pub mod ast;
pub mod beneath;
pub mod check;
pub mod diag;
pub mod fmt;
pub mod hir;
pub mod interp;
pub mod lexer;
pub mod lsp;
pub mod native;
pub mod parser;
pub mod repl;
pub mod source;
pub mod stack;
pub mod text;
pub mod types;
