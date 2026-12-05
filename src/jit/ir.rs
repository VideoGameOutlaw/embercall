//! The JIT's SSA-style IR and its builder.
//!
//! Each IR value (`v12`) is defined exactly once. The builder walks a
//! function's bytecode block by block and keeps a map from bytecode register
//! to the IR value that currently holds it. Writes are deferred: a register
//! written in a block is only stored back to its frame slot at the end of the
//! block, before a runtime call, or inside a side exit. Every value is
//! therefore block-local, and at each block boundary and each runtime call the
//! frame slots hold the exact interpreter state. That is what makes
//! deoptimisation, on-stack entry at loop headers, and garbage collection
//! simple: the stack is the only root set the collector needs.

use crate::bytecode::{Bin, Instr, Proto};
use crate::value::Value;
use std::collections::BTreeMap;
use std::fmt;

pub type V = u32;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cc {
    Lt,
    Le,
    Eq,
    Ne,
    Gt,
    Ge,
}

impl Cc {
    pub fn invert(self) -> Cc {
        match self {
            Cc::Lt => Cc::Ge,
            Cc::Le => Cc::Gt,
            Cc::Eq => Cc::Ne,
            Cc::Ne => Cc::Eq,
            Cc::Gt => Cc::Le,
            Cc::Ge => Cc::Lt,
        }
    }
    pub fn eval(self, a: i64, b: i64) -> bool {
        match self {
            Cc::Lt => a < b,
            Cc::Le => a <= b,
            Cc::Eq => a == b,
            Cc::Ne => a != b,
            Cc::Gt => a > b,
            Cc::Ge => a >= b,
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub enum Ins {
    /// Start of the block for bytecode pc.
    Label(u32),
    Const(V, u64),
    Load(V, u8),
    Store(u8, V),
    /// Side exit unless the value is a small integer.
    GuardInt(V, usize),
    /// Tagged integer arithmetic; overflow takes the side exit.
    Add(V, V, V, usize),
    Sub(V, V, V, usize),
    Mul(V, V, V, usize),
    /// Compare two small integers into a tagged boolean.
    Cmp(V, Cc, V, V),
    /// Compare and branch to the block for the pc when the condition holds.
    Branch(Cc, V, V, u32),
    /// Branch when the value's truthiness equals the flag.
    BrTruthy(V, bool, u32),
    Jump(u32),
    /// Run one bytecode instruction through the shared runtime (`Vm::exec`).
    Exec(u32),
    Ret(V),
    /// Unconditional side exit.
    Deopt(usize),
}

/// A side exit: resume the interpreter at `pc` after writing `stores`.
#[derive(Clone, Debug, PartialEq)]
pub struct Exit {
    pub pc: u32,
    pub stores: Vec<(u8, V)>,
}

#[derive(Clone, Debug)]
pub struct Func {
    pub ins: Vec<Ins>,
    pub exits: Vec<Exit>,
    pub nvals: u32,
    /// Loop headers the interpreter may enter at (on-stack entry).
    pub entries: Vec<u32>,
}

impl Ins {
    /// The value this instruction defines, if any.
    pub fn def(&self) -> Option<V> {
        match self {
            Ins::Const(v, _) | Ins::Load(v, _) | Ins::Cmp(v, ..) => Some(*v),
            Ins::Add(v, ..) | Ins::Sub(v, ..) | Ins::Mul(v, ..) => Some(*v),
            _ => None,
        }
    }
    /// Values read directly (not counting side-exit stores).
    pub fn uses(&self) -> Vec<V> {
        match self {
            Ins::Store(_, v) | Ins::GuardInt(v, _) | Ins::BrTruthy(v, ..) | Ins::Ret(v) => vec![*v],
            Ins::Add(_, a, b, _) | Ins::Sub(_, a, b, _) | Ins::Mul(_, a, b, _) => vec![*a, *b],
            Ins::Cmp(_, _, a, b) | Ins::Branch(_, a, b, _) => vec![*a, *b],
            _ => vec![],
        }
    }
    pub fn exit(&self) -> Option<usize> {
        match self {
            Ins::GuardInt(_, e) | Ins::Deopt(e) => Some(*e),
            Ins::Add(.., e) | Ins::Sub(.., e) | Ins::Mul(.., e) => Some(*e),
            _ => None,
        }
    }
}

struct Builder {
    f: Func,
    map: BTreeMap<u8, V>,
    dirty: BTreeMap<u8, V>,
    last_set: Option<u8>,
    force_deopt: bool,
}

/// Bytecode pcs that start a basic block.
pub fn leaders(code: &[Instr]) -> Vec<bool> {
    let mut l = vec![false; code.len() + 1];
    l[0] = true;
    for (pc, i) in code.iter().enumerate() {
        if let Some(t) = i.target() {
            l[t as usize] = true;
            l[pc + 1] = true;
        }
        if matches!(i, Instr::Ret(_)) {
            l[pc + 1] = true;
        }
    }
    l
}

/// Translates a prototype into IR, specialising integer operations at sites
/// whose feedback is still clean.
pub fn build(proto: &Proto, feedback: &[u8], force_deopt: bool) -> Func {
    let mut b = Builder {
        f: Func {
            ins: vec![],
            exits: vec![],
            nvals: 0,
            entries: vec![],
        },
        map: BTreeMap::new(),
        dirty: BTreeMap::new(),
        last_set: None,
        force_deopt,
    };
    let lead = leaders(&proto.code);
    for (pc, i) in proto.code.iter().enumerate() {
        if let Some(t) = i.target() {
            if (t as usize) <= pc && !b.f.entries.contains(&t) {
                b.f.entries.push(t);
            }
        }
    }
    let mut last_cmp: Option<(u8, Cc, V, V)> = None;
    for (pc, instr) in proto.code.iter().enumerate() {
        let pc32 = pc as u32;
        if lead[pc] {
            b.flush();
            b.map.clear();
            b.f.ins.push(Ins::Label(pc32));
            // The comparison belongs to the previous block; other paths
            // reach this one without it.
            last_cmp = None;
        }
        let cmp_here = last_cmp.take();
        match instr {
            Instr::LoadK(a, k) => {
                let v = b.konst(proto.consts[*k as usize].0);
                b.set(*a, v);
            }
            Instr::LoadNil(a) => {
                let v = b.konst(Value::NIL.0);
                b.set(*a, v);
            }
            Instr::LoadBool(a, x) => {
                let v = b.konst(Value::bool(*x).0);
                b.set(*a, v);
            }
            Instr::Move(a, s) => {
                let v = b.get(*s);
                b.set(*a, v);
            }
            Instr::Bin(op, d, x, y) if feedback[pc] == 0 && !matches!(op, Bin::Div | Bin::Mod) => {
                let (vx, vy) = (b.get(*x), b.get(*y));
                let e = b.exit(pc32);
                b.guard(vx, e);
                b.guard(vy, e);
                let vd = b.new_val();
                let ins = match op {
                    Bin::Add => Ins::Add(vd, vx, vy, e),
                    Bin::Sub => Ins::Sub(vd, vx, vy, e),
                    Bin::Mul => Ins::Mul(vd, vx, vy, e),
                    Bin::Lt => Ins::Cmp(vd, Cc::Lt, vx, vy),
                    Bin::Le => Ins::Cmp(vd, Cc::Le, vx, vy),
                    Bin::Eq => Ins::Cmp(vd, Cc::Eq, vx, vy),
                    _ => Ins::Cmp(vd, Cc::Ne, vx, vy),
                };
                if let Ins::Cmp(_, cc, ..) = ins {
                    last_cmp = Some((*d, cc, vx, vy));
                }
                b.f.ins.push(ins);
                b.set(*d, vd);
            }
            Instr::Jmp(t) => {
                b.flush();
                b.f.ins.push(Ins::Jump(*t));
            }
            Instr::JmpIf(a, t) | Instr::JmpIfNot(a, t) => {
                let when = matches!(instr, Instr::JmpIf(..));
                let v = b.get(*a);
                b.flush();
                match cmp_here {
                    Some((r, cc, x, y)) if r == *a => {
                        let cc = if when { cc } else { cc.invert() };
                        b.f.ins.push(Ins::Branch(cc, x, y, *t));
                    }
                    _ => b.f.ins.push(Ins::BrTruthy(v, when, *t)),
                }
            }
            Instr::Ret(a) => {
                let v = b.get(*a);
                b.f.ins.push(Ins::Ret(v));
            }
            _ => {
                if crate::plant::active("gc-root") {
                    // Planted bug: registers the instruction does not mention
                    // stay cached in machine registers across the runtime
                    // call. The interpreter state is still right afterwards,
                    // but a collection inside the call cannot see them.
                    let keep: BTreeMap<u8, V> = b
                        .dirty
                        .iter()
                        .filter(|(r, _)| !mentions(instr, **r))
                        .map(|(r, v)| (*r, *v))
                        .collect();
                    b.dirty.retain(|r, _| !keep.contains_key(r));
                    b.flush();
                    b.f.ins.push(Ins::Exec(pc32));
                    b.map = keep.clone();
                    b.dirty = keep;
                    continue;
                }
                b.flush();
                b.f.ins.push(Ins::Exec(pc32));
                b.map.clear();
            }
        }
    }
    b.f
}

/// Whether a bytecode instruction names register `r` (used by a planted bug).
fn mentions(i: &Instr, r: u8) -> bool {
    match i {
        Instr::Call(a, n) => (*a..=a + n).contains(&r),
        Instr::NewArray(d, s, n) => *d == r || (*s..s + n).contains(&r),
        _ => {
            let text = format!("{i} ");
            text.contains(&format!("r{r},")) || text.contains(&format!("r{r} "))
        }
    }
}

impl Builder {
    fn new_val(&mut self) -> V {
        self.f.nvals += 1;
        self.f.nvals - 1
    }
    fn konst(&mut self, bits: u64) -> V {
        let v = self.new_val();
        self.f.ins.push(Ins::Const(v, bits));
        v
    }
    fn get(&mut self, r: u8) -> V {
        if let Some(v) = self.map.get(&r) {
            return *v;
        }
        let v = self.new_val();
        self.f.ins.push(Ins::Load(v, r));
        self.map.insert(r, v);
        v
    }
    fn set(&mut self, r: u8, v: V) {
        self.map.insert(r, v);
        self.dirty.insert(r, v);
        self.last_set = Some(r);
    }
    fn flush(&mut self) {
        for (r, v) in std::mem::take(&mut self.dirty) {
            self.f.ins.push(Ins::Store(r, v));
        }
        self.last_set = None;
    }
    fn exit(&mut self, pc: u32) -> usize {
        let mut stores: Vec<(u8, V)> = self.dirty.iter().map(|(r, v)| (*r, *v)).collect();
        if crate::plant::active("deopt-stale") {
            stores.retain(|(r, _)| Some(*r) != self.last_set);
        }
        self.f.exits.push(Exit { pc, stores });
        self.f.exits.len() - 1
    }
    fn guard(&mut self, v: V, e: usize) {
        if self.force_deopt {
            self.f.ins.push(Ins::Deopt(e));
        } else {
            self.f.ins.push(Ins::GuardInt(v, e));
        }
    }
}

impl fmt::Display for Cc {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let s = match self {
            Cc::Lt => "lt",
            Cc::Le => "le",
            Cc::Eq => "eq",
            Cc::Ne => "ne",
            Cc::Gt => "gt",
            Cc::Ge => "ge",
        };
        f.write_str(s)
    }
}

/// Shows a raw value word the way the IR listing prints constants.
pub fn show_bits(bits: u64) -> String {
    let v = Value(bits);
    if v.is_int() {
        format!("{}", v.as_int())
    } else {
        match v {
            Value::NIL => "nil".into(),
            Value::TRUE => "true".into(),
            Value::FALSE => "false".into(),
            _ => format!("obj#{}", v.obj_index()),
        }
    }
}

impl fmt::Display for Ins {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Ins::Label(pc) => write!(f, "block @{pc}:"),
            Ins::Const(v, b) => write!(f, "  v{v} = const {}", show_bits(*b)),
            Ins::Load(v, r) => write!(f, "  v{v} = load r{r}"),
            Ins::Store(r, v) => write!(f, "  store r{r}, v{v}"),
            Ins::GuardInt(v, e) => write!(f, "  guard_int v{v} else exit{e}"),
            Ins::Add(d, a, b, e) => write!(f, "  v{d} = add v{a}, v{b} ovf exit{e}"),
            Ins::Sub(d, a, b, e) => write!(f, "  v{d} = sub v{a}, v{b} ovf exit{e}"),
            Ins::Mul(d, a, b, e) => write!(f, "  v{d} = mul v{a}, v{b} ovf exit{e}"),
            Ins::Cmp(d, c, a, b) => write!(f, "  v{d} = cmp.{c} v{a}, v{b}"),
            Ins::Branch(c, a, b, t) => write!(f, "  br.{c} v{a}, v{b} -> @{t}"),
            Ins::BrTruthy(v, w, t) => write!(f, "  br.{} v{v} -> @{t}", if *w { "true" } else { "false" }),
            Ins::Jump(t) => write!(f, "  jump @{t}"),
            Ins::Exec(pc) => write!(f, "  exec @{pc}"),
            Ins::Ret(v) => write!(f, "  ret v{v}"),
            Ins::Deopt(e) => write!(f, "  deopt exit{e}"),
        }
    }
}

impl fmt::Display for Func {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        for i in &self.ins {
            writeln!(f, "{i}")?;
        }
        for (n, e) in self.exits.iter().enumerate() {
            let s: Vec<String> = e.stores.iter().map(|(r, v)| format!("r{r}=v{v}")).collect();
            writeln!(f, "exit{n}: resume @{} [{}]", e.pc, s.join(", "))?;
        }
        Ok(())
    }
}
