//! Hand-written x86-64 encoder: REX prefixes, ModRM and SIB bytes.
//!
//! Registers are hardware numbers 0..=15 (rax, rcx, rdx, rbx, rsp, rbp, rsi,
//! rdi, r8..r15). Only the forms the JIT needs are implemented. Every method
//! appends one instruction and a mnemonic line for the listing.

use super::lower::{Code, Label};

pub const RAX: u8 = 0;
pub const RCX: u8 = 1;
pub const RDX: u8 = 2;
pub const RBX: u8 = 3;
pub const RSP: u8 = 4;
pub const RBP: u8 = 5;
pub const RSI: u8 = 6;
pub const RDI: u8 = 7;

pub const NAMES: [&str; 16] = [
    "rax", "rcx", "rdx", "rbx", "rsp", "rbp", "rsi", "rdi", "r8", "r9", "r10", "r11", "r12", "r13", "r14", "r15",
];

/// Condition codes (the low nibble of Jcc/SETcc opcodes).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    O = 0,
    E = 4,
    Ne = 5,
    L = 0xC,
    Ge = 0xD,
    Le = 0xE,
    G = 0xF,
}

impl Cond {
    fn name(self) -> &'static str {
        match self {
            Cond::O => "o",
            Cond::E => "e",
            Cond::Ne => "ne",
            Cond::L => "l",
            Cond::Ge => "ge",
            Cond::Le => "le",
            Cond::G => "g",
        }
    }
}

/// ALU operations with their `/digit` extension and register-form opcode.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Alu {
    Add,
    Or,
    And,
    Sub,
    Xor,
    Cmp,
}

impl Alu {
    fn ext(self) -> u8 {
        match self {
            Alu::Add => 0,
            Alu::Or => 1,
            Alu::And => 4,
            Alu::Sub => 5,
            Alu::Xor => 6,
            Alu::Cmp => 7,
        }
    }
    fn name(self) -> &'static str {
        ["add", "or", "", "", "and", "sub", "xor", "cmp"][self.ext() as usize]
    }
}

#[derive(Default)]
pub struct Asm {
    pub code: Code,
    labels: Vec<Option<usize>>,
    fixups: Vec<(usize, Label)>,
    start: usize,
}

fn rex(w: bool, r: u8, x: u8, b: u8) -> u8 {
    0x40 | (w as u8) << 3 | (r >> 3) << 2 | (x >> 3) << 1 | (b >> 3)
}

fn modrm(md: u8, reg: u8, rm: u8) -> u8 {
    md << 6 | (reg & 7) << 3 | (rm & 7)
}

fn mem_text(base: u8, disp: i32) -> String {
    match disp {
        0 => format!("[{}]", NAMES[base as usize]),
        d if d < 0 => format!("[{}-{}]", NAMES[base as usize], -d),
        d => format!("[{}+{}]", NAMES[base as usize], d),
    }
}

impl Asm {
    pub fn new() -> Asm {
        Asm::default()
    }

    fn begin(&mut self) {
        self.start = self.code.bytes.len();
    }
    fn b(&mut self, x: u8) {
        self.code.bytes.push(x);
    }
    fn d32(&mut self, x: i32) {
        self.code.bytes.extend_from_slice(&x.to_le_bytes());
    }
    fn note(&mut self, text: String) {
        let len = self.code.bytes.len() - self.start;
        self.code.listing.push((self.start, len, text));
    }

    /// ModRM (+SIB, +displacement) for a `[base + disp]` operand.
    fn mem(&mut self, reg: u8, base: u8, disp: i32) {
        let md = if disp == 0 && base & 7 != RBP {
            0
        } else if (-128..128).contains(&disp) {
            1
        } else {
            2
        };
        self.b(modrm(md, reg, base));
        if base & 7 == RSP {
            self.b(0x24);
        }
        match md {
            1 => self.b(disp as i8 as u8),
            2 => self.d32(disp),
            _ => {}
        }
    }

    fn rex_mem(&mut self, reg: u8, base: u8) {
        let b = if crate::plant::active("rex-b") { base & 7 } else { base };
        self.b(rex(true, reg, 0, b));
    }

    pub fn new_label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() as u32 - 1)
    }
    pub fn bind(&mut self, l: Label) {
        self.labels[l.0 as usize] = Some(self.code.bytes.len());
    }

    pub fn mov_rr(&mut self, d: u8, s: u8) {
        self.begin();
        self.b(rex(true, s, 0, d));
        self.b(0x89);
        self.b(modrm(3, s, d));
        self.note(format!("mov {}, {}", NAMES[d as usize], NAMES[s as usize]));
    }

    pub fn mov_imm(&mut self, d: u8, imm: i64) {
        self.begin();
        if i32::try_from(imm).is_ok() {
            self.b(rex(true, 0, 0, d));
            self.b(0xC7);
            self.b(modrm(3, 0, d));
            self.d32(imm as i32);
        } else {
            self.b(rex(true, 0, 0, d));
            self.b(0xB8 + (d & 7));
            self.code.bytes.extend_from_slice(&imm.to_le_bytes());
        }
        self.note(format!("mov {}, {:#x}", NAMES[d as usize], imm));
    }

    pub fn load(&mut self, d: u8, base: u8, disp: i32) {
        self.begin();
        self.rex_mem(d, base);
        self.b(0x8B);
        self.mem(d, base, disp);
        self.note(format!("mov {}, qword {}", NAMES[d as usize], mem_text(base, disp)));
    }

    pub fn store(&mut self, base: u8, disp: i32, s: u8) {
        self.begin();
        self.rex_mem(s, base);
        self.b(0x89);
        self.mem(s, base, disp);
        self.note(format!("mov qword {}, {}", mem_text(base, disp), NAMES[s as usize]));
    }

    pub fn lea(&mut self, d: u8, base: u8, disp: i32) {
        self.begin();
        self.rex_mem(d, base);
        self.b(0x8D);
        self.mem(d, base, disp);
        self.note(format!("lea {}, {}", NAMES[d as usize], mem_text(base, disp)));
    }

    pub fn alu_rr(&mut self, op: Alu, d: u8, s: u8) {
        self.begin();
        self.b(rex(true, s, 0, d));
        self.b(op.ext() << 3 | 1);
        self.b(modrm(3, s, d));
        self.note(format!("{} {}, {}", op.name(), NAMES[d as usize], NAMES[s as usize]));
    }

    pub fn alu_ri(&mut self, op: Alu, d: u8, imm: i32) {
        self.begin();
        self.b(rex(true, 0, 0, d));
        if (-128..128).contains(&imm) {
            self.b(0x83);
            self.b(modrm(3, op.ext(), d));
            self.b(imm as i8 as u8);
        } else {
            self.b(0x81);
            self.b(modrm(3, op.ext(), d));
            self.d32(imm);
        }
        self.note(format!("{} {}, {}", op.name(), NAMES[d as usize], imm));
    }

    pub fn imul_rr(&mut self, d: u8, s: u8) {
        self.begin();
        self.b(rex(true, d, 0, s));
        self.b(0x0F);
        self.b(0xAF);
        self.b(modrm(3, d, s));
        self.note(format!("imul {}, {}", NAMES[d as usize], NAMES[s as usize]));
    }

    /// `shl` (ext 4) or `sar` (ext 7) by an immediate.
    pub fn shift_ri(&mut self, sar: bool, d: u8, imm: u8) {
        self.begin();
        self.b(rex(true, 0, 0, d));
        self.b(0xC1);
        self.b(modrm(3, if sar { 7 } else { 4 }, d));
        self.b(imm);
        self.note(format!(
            "{} {}, {imm}",
            if sar { "sar" } else { "shl" },
            NAMES[d as usize]
        ));
    }

    /// `setcc al; movzx eax, al` (the JIT only materialises flags into rax).
    pub fn setcc_rax(&mut self, cc: Cond) {
        self.begin();
        self.b(0x0F);
        self.b(0x90 | cc as u8);
        self.b(0xC0);
        self.note(format!("set{} al", cc.name()));
        self.begin();
        self.b(0x0F);
        self.b(0xB6);
        self.b(0xC0);
        self.note("movzx eax, al".into());
    }

    pub fn jcc(&mut self, cc: Cond, l: Label) {
        self.begin();
        self.b(0x0F);
        self.b(0x80 | cc as u8);
        self.fixups.push((self.code.bytes.len(), l));
        self.d32(0);
        self.note(format!("j{} L{}", cc.name(), l.0));
    }

    pub fn jmp(&mut self, l: Label) {
        self.begin();
        self.b(0xE9);
        self.fixups.push((self.code.bytes.len(), l));
        self.d32(0);
        self.note(format!("jmp L{}", l.0));
    }

    pub fn call_r(&mut self, r: u8) {
        self.begin();
        if r >= 8 {
            self.b(0x41);
        }
        self.b(0xFF);
        self.b(modrm(3, 2, r));
        self.note(format!("call {}", NAMES[r as usize]));
    }

    pub fn push(&mut self, r: u8) {
        self.begin();
        if r >= 8 {
            self.b(0x41);
        }
        self.b(0x50 + (r & 7));
        self.note(format!("push {}", NAMES[r as usize]));
    }

    pub fn pop(&mut self, r: u8) {
        self.begin();
        if r >= 8 {
            self.b(0x41);
        }
        self.b(0x58 + (r & 7));
        self.note(format!("pop {}", NAMES[r as usize]));
    }

    pub fn ret(&mut self) {
        self.begin();
        self.b(0xC3);
        self.note("ret".into());
    }

    /// Resolves label fixups (rel32, relative to the end of the field).
    pub fn finish(mut self) -> Result<Code, String> {
        for (at, l) in std::mem::take(&mut self.fixups) {
            let target = self.labels[l.0 as usize].ok_or("unbound label")?;
            let rel = target as i64 - (at as i64 + 4);
            let rel = i32::try_from(rel).map_err(|_| "branch out of range")?;
            self.code.bytes[at..at + 4].copy_from_slice(&rel.to_le_bytes());
        }
        let labels = self.labels;
        for (_, _, text) in &mut self.code.listing {
            if let Some(i) = text.rfind(" L") {
                if let Ok(n) = text[i + 2..].parse::<usize>() {
                    if let Some(Some(off)) = labels.get(n) {
                        *text = format!("{} {:#x}", &text[..i], off);
                    }
                }
            }
        }
        Ok(self.code)
    }
}
