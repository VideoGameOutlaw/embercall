//! AArch64 code generator (AAPCS64; also valid on Apple's variant, which
//! reserves x18 — never touched here).
//!
//! Fixed registers: x19 = `*mut Ctx`, x20 = frame base, x9/x10 = operand
//! scratch, x11/x12/x17 = internal temporaries, x16 = helper address.
//! Spill slot k lives at `[sp + 8k]`.

use super::a64::{Asm, Cond, Shift, SP};
use super::ir::Cc;
use super::lower::{Arith, Code, Label, Masm, STATUS_DEOPT, STATUS_ERROR, STATUS_RETURN};

const CTX: u8 = 19;
const BASE: u8 = 20;
const T0: u8 = 11;
const T1: u8 = 12;
const T2: u8 = 17;
const HELPER: u8 = 16;

const ALLOC: &[(u8, bool)] = &[
    (13, false),
    (14, false),
    (15, false),
    (21, true),
    (22, true),
    (23, true),
    (24, true),
    (25, true),
    (26, true),
    (27, true),
    (28, true),
];

pub struct A64 {
    pub a: Asm,
    helper: u64,
    /// Emit every conditional branch in the long (unlimited range) form.
    pub long_branches: bool,
    error: Option<String>,
}

impl A64 {
    pub fn new(helper: u64) -> A64 {
        A64 {
            a: Asm::new(),
            helper,
            long_branches: false,
            error: None,
        }
    }

    fn bcc(&mut self, c: Cond, l: Label) {
        if self.long_branches {
            self.a.b_cond_long(c, l);
        } else {
            self.a.b_cond(c, l);
        }
    }
}

fn cond(cc: Cc) -> Cond {
    match cc {
        Cc::Lt => Cond::Lt,
        Cc::Le => Cond::Le,
        Cc::Eq => Cond::Eq,
        Cc::Ne => Cond::Ne,
        Cc::Gt => Cond::Gt,
        Cc::Ge => Cond::Ge,
    }
}

impl Masm for A64 {
    fn alloc_regs(&self) -> &'static [(u8, bool)] {
        ALLOC
    }
    fn scratch(&self) -> [u8; 2] {
        [9, 10]
    }
    fn new_label(&mut self) -> Label {
        self.a.new_label()
    }
    fn bind(&mut self, l: Label) {
        self.a.bind(l)
    }
    fn prologue(&mut self, nspill: u16) {
        self.a.stp_pre(29, 30, -96);
        self.a.add_imm(29, SP, 0);
        for (i, r) in [19u8, 21, 23, 25, 27].iter().enumerate() {
            self.a.stp(*r, r + 1, 16 * (i as i32 + 1));
        }
        let frame = (8 * nspill as u32).div_ceil(16) * 16;
        if frame >= 4096 {
            self.error = Some("too many spill slots".into());
        } else if frame > 0 {
            self.a.sub_imm(SP, SP, frame as u16);
        }
        self.a.mov(CTX, 0);
        self.a.mov(BASE, 1);
    }
    fn dispatch(&mut self, pc: u32, l: Label) {
        if pc < 4096 {
            self.a.cmp_imm(2, pc as u16);
        } else {
            self.a.mov_imm(T0, pc as u64);
            self.a.cmp(2, T0);
        }
        self.bcc(Cond::Eq, l);
    }
    fn mov(&mut self, d: u8, s: u8) {
        if d != s {
            self.a.mov(d, s);
        }
    }
    fn mov_imm(&mut self, d: u8, bits: u64) {
        self.a.mov_imm(d, bits);
    }
    fn load_slot(&mut self, d: u8, slot: u8) {
        self.a.ldr(d, BASE, 8 * slot as u32);
    }
    fn store_slot(&mut self, slot: u8, s: u8) {
        self.a.str(s, BASE, 8 * slot as u32);
    }
    fn load_spill(&mut self, d: u8, k: u16) {
        self.a.ldr(d, SP, 8 * k as u32);
    }
    fn store_spill(&mut self, k: u16, s: u8) {
        self.a.str(s, SP, 8 * k as u32);
    }
    fn guard_int(&mut self, s: u8, exit: Label) {
        self.a.and_imm(T0, s, 2, 0);
        self.a.cmp_imm(T0, 1);
        self.bcc(Cond::Ne, exit);
    }
    fn arith(&mut self, op: Arith, d: u8, a: u8, b: u8, exit: Label) {
        match op {
            Arith::Add => {
                self.a.sub_imm(T0, a, 1);
                self.a.adds(T0, T0, b);
                if !crate::plant::active("add-overflow") {
                    self.bcc(Cond::Vs, exit);
                }
            }
            Arith::Sub => {
                self.a.subs(T0, a, b);
                self.bcc(Cond::Vs, exit);
                self.a.add_imm(T0, T0, 1);
            }
            Arith::Mul => {
                // (4x) * y must fit in 64 bits: the high half of the 128-bit
                // product must equal the sign extension of the low half.
                self.a.sub_imm(T0, a, 1);
                self.a.asr_imm(T1, b, 2);
                self.a.mul(T2, T0, T1);
                self.a.smulh(T0, T0, T1);
                self.a.cmp_shift(T0, T2, Shift::Asr, 63);
                self.bcc(Cond::Ne, exit);
                self.a.add_imm(T0, T2, 1);
            }
        }
        self.mov(d, T0);
    }
    fn cmp_set(&mut self, cc: Cc, d: u8, a: u8, b: u8) {
        self.a.cmp(a, b);
        self.a.cset(T0, cond(cc));
        self.a.lsl_imm(T0, T0, 3);
        self.a.add_imm(d, T0, crate::value::FALSE_BITS as u16);
    }
    fn cmp_branch(&mut self, cc: Cc, a: u8, b: u8, t: Label) {
        self.a.cmp(a, b);
        self.bcc(cond(cc), t);
    }
    fn br_truthy(&mut self, s: u8, when: bool, t: Label) {
        self.a.orr_imm(T0, s, 1, 62);
        self.a.cmp_imm(T0, crate::value::FALSE_BITS as u16);
        self.bcc(if when { Cond::Ne } else { Cond::Eq }, t);
    }
    fn jump(&mut self, t: Label) {
        self.a.b(t);
    }
    fn call_exec(&mut self, packed: u64, err: Label) {
        self.a.mov(0, CTX);
        self.a.mov(1, BASE);
        self.a.mov_imm(2, packed);
        self.a.mov_imm(HELPER, self.helper);
        self.a.blr(HELPER);
        self.a.cmp_imm(0, 0);
        self.bcc(Cond::Ne, err);
    }
    fn ret_value(&mut self, s: u8, epilogue: Label) {
        self.a.str(s, CTX, 0);
        self.a.movz(0, STATUS_RETURN as u16, 0);
        self.a.b(epilogue);
    }
    fn exit_stub(&mut self, pc: u32, epilogue: Label) {
        self.a.mov_imm(T0, pc as u64);
        self.a.str(T0, CTX, 8);
        self.a.movz(0, STATUS_DEOPT as u16, 0);
        self.a.b(epilogue);
    }
    fn error_stub(&mut self) {
        self.a.movz(0, STATUS_ERROR as u16, 0);
    }
    fn epilogue(&mut self) {
        self.a.add_imm(SP, 29, 0);
        for (i, r) in [19u8, 21, 23, 25, 27].iter().enumerate() {
            self.a.ldp(*r, r + 1, 16 * (i as i32 + 1));
        }
        self.a.ldp_post(29, 30, 96);
        self.a.ret();
    }
    fn finish(self) -> Result<Code, String> {
        if let Some(e) = self.error {
            return Err(e);
        }
        self.a.finish()
    }
}
