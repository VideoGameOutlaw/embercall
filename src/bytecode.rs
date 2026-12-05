//! Register-based bytecode.
//!
//! A frame owns `nregs` value slots. Register `r` of a frame whose callee sits
//! at stack index `fb` lives at stack index `fb + 1 + r`; parameters are the
//! first registers. `Call { a, n }` expects the callee in `a` and arguments in
//! `a+1..=a+n` and leaves the result in `a`, so a call never copies arguments.

use crate::value::Value;
use std::fmt;

pub type Reg = u8;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lt,
    Le,
    Eq,
    Ne,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Capture {
    /// A register of the enclosing frame that already holds a cell.
    Local(Reg),
    /// An upvalue (a cell) of the enclosing closure.
    Upval(u8),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Instr {
    LoadK(Reg, u16),
    LoadNil(Reg),
    LoadBool(Reg, bool),
    Move(Reg, Reg),
    GetGlobal(Reg, u16),
    SetGlobal(u16, Reg),
    GetUpval(Reg, u8),
    SetUpval(u8, Reg),
    /// Replace the value in a register with a fresh cell holding it.
    NewCell(Reg),
    GetCell(Reg, Reg),
    SetCell(Reg, Reg),
    Closure(Reg, u16, Vec<Capture>),
    Bin(Bin, Reg, Reg, Reg),
    Neg(Reg, Reg),
    Not(Reg, Reg),
    Jmp(u32),
    JmpIf(Reg, u32),
    JmpIfNot(Reg, u32),
    Call(Reg, u8),
    Ret(Reg),
    NewArray(Reg, Reg, u8),
    GetIndex(Reg, Reg, Reg),
    SetIndex(Reg, Reg, Reg),
}

impl Instr {
    /// The jump target, if this is a branch.
    pub fn target(&self) -> Option<u32> {
        match self {
            Instr::Jmp(t) | Instr::JmpIf(_, t) | Instr::JmpIfNot(_, t) => Some(*t),
            _ => None,
        }
    }
}

/// A compiled function prototype. Immutable after compilation.
#[derive(Debug)]
pub struct Proto {
    pub name: String,
    pub nparams: u8,
    pub nregs: u16,
    pub code: Vec<Instr>,
    pub consts: Vec<Value>,
    pub nupvals: u8,
}

impl fmt::Display for Bin {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let s = match self {
            Bin::Add => "ADD",
            Bin::Sub => "SUB",
            Bin::Mul => "MUL",
            Bin::Div => "DIV",
            Bin::Mod => "MOD",
            Bin::Lt => "LT",
            Bin::Le => "LE",
            Bin::Eq => "EQ",
            Bin::Ne => "NE",
        };
        f.write_str(s)
    }
}

impl fmt::Display for Instr {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Instr::LoadK(a, k) => write!(f, "LOADK r{a}, k{k}"),
            Instr::LoadNil(a) => write!(f, "LOADNIL r{a}"),
            Instr::LoadBool(a, b) => write!(f, "LOADBOOL r{a}, {b}"),
            Instr::Move(a, b) => write!(f, "MOVE r{a}, r{b}"),
            Instr::GetGlobal(a, g) => write!(f, "GETGLOBAL r{a}, g{g}"),
            Instr::SetGlobal(g, a) => write!(f, "SETGLOBAL g{g}, r{a}"),
            Instr::GetUpval(a, u) => write!(f, "GETUPVAL r{a}, u{u}"),
            Instr::SetUpval(u, a) => write!(f, "SETUPVAL u{u}, r{a}"),
            Instr::NewCell(a) => write!(f, "NEWCELL r{a}"),
            Instr::GetCell(a, b) => write!(f, "GETCELL r{a}, r{b}"),
            Instr::SetCell(a, b) => write!(f, "SETCELL r{a}, r{b}"),
            Instr::Closure(a, p, c) => write!(f, "CLOSURE r{a}, proto{p}, {} captures", c.len()),
            Instr::Bin(op, a, b, c) => write!(f, "{op} r{a}, r{b}, r{c}"),
            Instr::Neg(a, b) => write!(f, "NEG r{a}, r{b}"),
            Instr::Not(a, b) => write!(f, "NOT r{a}, r{b}"),
            Instr::Jmp(t) => write!(f, "JMP @{t}"),
            Instr::JmpIf(a, t) => write!(f, "JMPIF r{a}, @{t}"),
            Instr::JmpIfNot(a, t) => write!(f, "JMPIFNOT r{a}, @{t}"),
            Instr::Call(a, n) => write!(f, "CALL r{a}, {n} args"),
            Instr::Ret(a) => write!(f, "RET r{a}"),
            Instr::NewArray(a, b, n) => write!(f, "NEWARRAY r{a}, r{b}, {n}"),
            Instr::GetIndex(a, b, c) => write!(f, "GETINDEX r{a}, r{b}, r{c}"),
            Instr::SetIndex(a, b, c) => write!(f, "SETINDEX r{a}, r{b}, r{c}"),
        }
    }
}
