//! x86-64 code generator (System V ABI).
//!
//! Fixed registers: r14 = `*mut Ctx`, r13 = frame base (`&stack[fb + 1]`),
//! rax/rcx = operand scratch, rdx and r11 = internal temporaries.
//! Spill slot k lives at `[rbp - 48 - 8k]`.

use super::ir::Cc;
use super::lower::{Arith, Code, Label, Masm, STATUS_DEOPT, STATUS_ERROR, STATUS_RETURN};
use super::x64::{Alu, Asm, Cond, RAX, RBP, RBX, RCX, RDI, RDX, RSI, RSP};

const R11: u8 = 11;
const R12: u8 = 12;
const BASE: u8 = 13;
const CTX: u8 = 14;
const R15: u8 = 15;

const ALLOC: &[(u8, bool)] = &[
    (RSI, false),
    (RDI, false),
    (8, false),
    (9, false),
    (10, false),
    (RBX, true),
    (R12, true),
    (R15, true),
];

pub struct X64 {
    pub a: Asm,
    helper: u64,
}

impl X64 {
    pub fn new(helper: u64) -> X64 {
        X64 { a: Asm::new(), helper }
    }
}

fn cond(cc: Cc) -> Cond {
    match cc {
        Cc::Lt => Cond::L,
        Cc::Le => Cond::Le,
        Cc::Eq => Cond::E,
        Cc::Ne => Cond::Ne,
        Cc::Gt => Cond::G,
        Cc::Ge => Cond::Ge,
    }
}

fn spill_disp(k: u16) -> i32 {
    -48 - 8 * k as i32
}

impl Masm for X64 {
    fn alloc_regs(&self) -> &'static [(u8, bool)] {
        ALLOC
    }
    fn scratch(&self) -> [u8; 2] {
        [RAX, RCX]
    }
    fn new_label(&mut self) -> Label {
        self.a.new_label()
    }
    fn bind(&mut self, l: Label) {
        self.a.bind(l)
    }
    fn prologue(&mut self, nspill: u16) {
        self.a.push(RBP);
        self.a.mov_rr(RBP, RSP);
        for r in [RBX, R12, BASE, CTX, R15] {
            self.a.push(r);
        }
        let mut frame = 8 * nspill as i32;
        if frame % 16 == 0 {
            frame += 8;
        }
        self.a.alu_ri(Alu::Sub, RSP, frame);
        self.a.mov_rr(CTX, RDI);
        self.a.mov_rr(BASE, RSI);
    }
    fn dispatch(&mut self, pc: u32, l: Label) {
        self.a.alu_ri(Alu::Cmp, RDX, pc as i32);
        self.a.jcc(Cond::E, l);
    }
    fn mov(&mut self, d: u8, s: u8) {
        if d != s {
            self.a.mov_rr(d, s);
        }
    }
    fn mov_imm(&mut self, d: u8, bits: u64) {
        self.a.mov_imm(d, bits as i64);
    }
    fn load_slot(&mut self, d: u8, slot: u8) {
        self.a.load(d, BASE, 8 * slot as i32);
    }
    fn store_slot(&mut self, slot: u8, s: u8) {
        self.a.store(BASE, 8 * slot as i32, s);
    }
    fn load_spill(&mut self, d: u8, k: u16) {
        self.a.load(d, RBP, spill_disp(k));
    }
    fn store_spill(&mut self, k: u16, s: u8) {
        self.a.store(RBP, spill_disp(k), s);
    }
    fn guard_int(&mut self, s: u8, exit: Label) {
        self.a.mov_rr(RDX, s);
        self.a.alu_ri(Alu::And, RDX, 3);
        self.a.alu_ri(Alu::Cmp, RDX, 1);
        self.a.jcc(Cond::Ne, exit);
    }
    fn arith(&mut self, op: Arith, d: u8, a: u8, b: u8, exit: Label) {
        self.a.mov_rr(RDX, a);
        match op {
            Arith::Add => {
                // (4x+1) - 1 + (4y+1) = 4(x+y)+1; 64-bit overflow is exactly 62-bit overflow.
                self.a.alu_ri(Alu::Sub, RDX, 1);
                self.a.alu_rr(Alu::Add, RDX, b);
                if !crate::plant::active("add-overflow") {
                    self.a.jcc(Cond::O, exit);
                }
            }
            Arith::Sub => {
                self.a.alu_rr(Alu::Sub, RDX, b);
                self.a.jcc(Cond::O, exit);
                self.a.alu_ri(Alu::Add, RDX, 1);
            }
            Arith::Mul => {
                self.a.alu_ri(Alu::Sub, RDX, 1);
                self.a.mov_rr(R11, b);
                self.a.shift_ri(true, R11, 2);
                self.a.imul_rr(RDX, R11);
                self.a.jcc(Cond::O, exit);
                self.a.alu_ri(Alu::Add, RDX, 1);
            }
        }
        self.a.mov_rr(d, RDX);
    }
    fn cmp_set(&mut self, cc: Cc, d: u8, a: u8, b: u8) {
        self.a.alu_rr(Alu::Cmp, a, b);
        self.a.setcc_rax(cond(cc));
        self.a.shift_ri(false, RAX, 3);
        self.a.alu_ri(Alu::Add, RAX, 6);
        self.mov(d, RAX);
    }
    fn cmp_branch(&mut self, cc: Cc, a: u8, b: u8, t: Label) {
        self.a.alu_rr(Alu::Cmp, a, b);
        self.a.jcc(cond(cc), t);
    }
    fn br_truthy(&mut self, s: u8, when: bool, t: Label) {
        self.a.mov_rr(RDX, s);
        self.a.alu_ri(Alu::Or, RDX, 4);
        self.a.alu_ri(Alu::Cmp, RDX, crate::value::FALSE_BITS as i32);
        self.a.jcc(if when { Cond::Ne } else { Cond::E }, t);
    }
    fn jump(&mut self, t: Label) {
        self.a.jmp(t);
    }
    fn call_exec(&mut self, packed: u64, err: Label) {
        self.a.mov_rr(RDI, CTX);
        self.a.mov_rr(RSI, BASE);
        self.a.mov_imm(RDX, packed as i64);
        self.a.mov_imm(RAX, self.helper as i64);
        self.a.call_r(RAX);
        self.a.alu_ri(Alu::Cmp, RAX, 0);
        self.a.jcc(Cond::Ne, err);
    }
    fn ret_value(&mut self, s: u8, epilogue: Label) {
        self.a.store(CTX, 0, s);
        self.a.mov_imm(RAX, STATUS_RETURN as i64);
        self.a.jmp(epilogue);
    }
    fn exit_stub(&mut self, pc: u32, epilogue: Label) {
        self.a.mov_imm(RAX, pc as i64);
        self.a.store(CTX, 8, RAX);
        self.a.mov_imm(RAX, STATUS_DEOPT as i64);
        self.a.jmp(epilogue);
    }
    fn error_stub(&mut self) {
        self.a.mov_imm(RAX, STATUS_ERROR as i64);
    }
    fn epilogue(&mut self) {
        self.a.lea(RSP, RBP, -40);
        for r in [R15, CTX, BASE, R12, RBX, RBP] {
            self.a.pop(r);
        }
        self.a.ret();
    }
    fn finish(self) -> Result<Code, String> {
        self.a.finish()
    }
}
