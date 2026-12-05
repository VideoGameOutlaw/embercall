//! Embercall: a small dynamic language with a register bytecode interpreter
//! and a method JIT for x86-64 and AArch64.

pub mod bytecode;
pub mod compiler;
pub mod explain;
pub mod export;
pub mod fuzz;
pub mod heap;
pub mod jit;
pub mod lexer;
pub mod ops;
pub mod parser;
pub mod plant;
pub mod stdlib;
pub mod value;
pub mod vm;
