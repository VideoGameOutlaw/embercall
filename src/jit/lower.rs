//! Lowers allocated IR to machine code through the [`Masm`] interface that
//! both code generators implement. This layer handles value locations
//! (register or spill slot), labels, side-exit stubs and the entry dispatch;
//! the targets only know how to encode each operation.

use super::ir::{Cc, Func, Ins};
use super::regalloc::{Allocation, Loc};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Label(pub u32);

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arith {
    Add,
    Sub,
    Mul,
}

/// Machine code plus a listing for display.
#[derive(Clone, Debug, Default)]
pub struct Code {
    pub bytes: Vec<u8>,
    /// (offset, length, mnemonic) for every emitted instruction.
    pub listing: Vec<(usize, usize, String)>,
}

/// Status codes JIT code returns to the VM.
pub const STATUS_RETURN: u64 = 0;
pub const STATUS_ERROR: u64 = 1;
pub const STATUS_DEOPT: u64 = 2;

pub trait Masm {
    /// Allocatable registers: (hardware number, callee-saved).
    fn alloc_regs(&self) -> &'static [(u8, bool)];
    /// Two scratch registers for spilled operands.
    fn scratch(&self) -> [u8; 2];
    fn new_label(&mut self) -> Label;
    fn bind(&mut self, l: Label);
    fn prologue(&mut self, nspill: u16);
    /// Jump to `l` when the entry-pc argument equals `pc`.
    fn dispatch(&mut self, pc: u32, l: Label);
    fn mov(&mut self, d: u8, s: u8);
    fn mov_imm(&mut self, d: u8, bits: u64);
    fn load_slot(&mut self, d: u8, slot: u8);
    fn store_slot(&mut self, slot: u8, s: u8);
    fn load_spill(&mut self, d: u8, k: u16);
    fn store_spill(&mut self, k: u16, s: u8);
    fn guard_int(&mut self, s: u8, exit: Label);
    fn arith(&mut self, op: Arith, d: u8, a: u8, b: u8, exit: Label);
    fn cmp_set(&mut self, cc: Cc, d: u8, a: u8, b: u8);
    fn cmp_branch(&mut self, cc: Cc, a: u8, b: u8, t: Label);
    fn br_truthy(&mut self, s: u8, when: bool, t: Label);
    fn jump(&mut self, t: Label);
    /// Call `rt_exec(ctx, base, packed)`; jump to `err` on a nonzero result.
    fn call_exec(&mut self, packed: u64, err: Label);
    /// Write `s` to `ctx.ret`, set status 0 and jump to the epilogue.
    fn ret_value(&mut self, s: u8, epilogue: Label);
    /// Write `pc` to `ctx.deopt_pc`, set status 2 and jump to the epilogue.
    fn exit_stub(&mut self, pc: u32, epilogue: Label);
    /// Set status 1 and fall into the epilogue.
    fn error_stub(&mut self);
    fn epilogue(&mut self);
    fn finish(self) -> Result<Code, String>;
}

struct Lower<'a, M: Masm> {
    m: M,
    alloc: &'a Allocation,
    blocks: HashMap<u32, Label>,
}

impl<M: Masm> Lower<'_, M> {
    fn block(&mut self, pc: u32) -> Label {
        if let Some(l) = self.blocks.get(&pc) {
            return *l;
        }
        let l = self.m.new_label();
        self.blocks.insert(pc, l);
        l
    }
    fn src(&mut self, v: u32, which: usize) -> u8 {
        match self.alloc.locs[v as usize] {
            Loc::Reg(r) => self.m.alloc_regs()[r as usize].0,
            Loc::Spill(k) => {
                let s = self.m.scratch()[which];
                self.m.load_spill(s, k);
                s
            }
            Loc::None => unreachable!("use of unallocated value v{v}"),
        }
    }
    fn dst(&self, v: u32) -> u8 {
        match self.alloc.locs[v as usize] {
            Loc::Reg(r) => self.m.alloc_regs()[r as usize].0,
            _ => self.m.scratch()[0],
        }
    }
    fn done(&mut self, v: u32, d: u8) {
        if let Loc::Spill(k) = self.alloc.locs[v as usize] {
            self.m.store_spill(k, d);
        }
    }
}

/// Emits machine code for an optimised, register-allocated function.
pub fn lower<M: Masm>(m: M, f: &Func, alloc: &Allocation, proto_index: usize) -> Result<Code, String> {
    let mut l = Lower {
        m,
        alloc,
        blocks: HashMap::new(),
    };
    let epilogue = l.m.new_label();
    let err = l.m.new_label();
    let exits: Vec<Label> = f.exits.iter().map(|_| l.m.new_label()).collect();
    l.m.prologue(alloc.nspill);
    for &pc in &f.entries {
        let t = l.block(pc);
        l.m.dispatch(pc, t);
    }
    let mut used_exits = vec![false; f.exits.len()];
    for ins in &f.ins {
        match *ins {
            Ins::Label(pc) => {
                let t = l.block(pc);
                l.m.bind(t);
            }
            Ins::Const(v, bits) => {
                let d = l.dst(v);
                l.m.mov_imm(d, bits);
                l.done(v, d);
            }
            Ins::Load(v, slot) => {
                let d = l.dst(v);
                l.m.load_slot(d, slot);
                l.done(v, d);
            }
            Ins::Store(slot, v) => {
                let s = l.src(v, 0);
                l.m.store_slot(slot, s);
            }
            Ins::GuardInt(v, e) => {
                used_exits[e] = true;
                let s = l.src(v, 0);
                l.m.guard_int(s, exits[e]);
            }
            Ins::Add(d, a, b, e) | Ins::Sub(d, a, b, e) | Ins::Mul(d, a, b, e) => {
                used_exits[e] = true;
                let op = match ins {
                    Ins::Add(..) => Arith::Add,
                    Ins::Sub(..) => Arith::Sub,
                    _ => Arith::Mul,
                };
                let (ra, rb) = (l.src(a, 0), l.src(b, 1));
                let rd = l.dst(d);
                l.m.arith(op, rd, ra, rb, exits[e]);
                l.done(d, rd);
            }
            Ins::Cmp(d, cc, a, b) => {
                let (ra, rb) = (l.src(a, 0), l.src(b, 1));
                let rd = l.dst(d);
                l.m.cmp_set(cc, rd, ra, rb);
                l.done(d, rd);
            }
            Ins::Branch(cc, a, b, t) => {
                let (ra, rb) = (l.src(a, 0), l.src(b, 1));
                let t = l.block(t);
                l.m.cmp_branch(cc, ra, rb, t);
            }
            Ins::BrTruthy(v, when, t) => {
                let s = l.src(v, 0);
                let t = l.block(t);
                l.m.br_truthy(s, when, t);
            }
            Ins::Jump(t) => {
                let t = l.block(t);
                l.m.jump(t);
            }
            Ins::Exec(pc) => l.m.call_exec(((proto_index as u64) << 32) | pc as u64, err),
            Ins::Ret(v) => {
                let s = l.src(v, 0);
                l.m.ret_value(s, epilogue);
            }
            Ins::Deopt(e) => {
                used_exits[e] = true;
                l.m.jump(exits[e]);
            }
        }
    }
    for (i, e) in f.exits.iter().enumerate() {
        if !used_exits[i] {
            continue;
        }
        l.m.bind(exits[i]);
        for &(slot, v) in &e.stores {
            let s = l.src(v, 0);
            l.m.store_slot(slot, s);
        }
        l.m.exit_stub(e.pc, epilogue);
    }
    l.m.bind(err);
    l.m.error_stub();
    l.m.bind(epilogue);
    l.m.epilogue();
    l.m.finish()
}
