//! Hand-written AArch64 encoder (64-bit forms only).
//!
//! Register 31 means `sp` for add/sub-immediate and load/store bases and
//! `xzr` elsewhere. Constants are built with movz/movk sequences. Branches
//! are resolved at `finish`; conditional branches reach +-1 MiB (imm19) and
//! the generator switches to an inverted-branch-over-`b` form when a
//! function could be larger than that.

use super::lower::{Code, Label};

pub const SP: u8 = 31;
pub const XZR: u8 = 31;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Cond {
    Eq = 0,
    Ne = 1,
    Vs = 6,
    Vc = 7,
    Ge = 10,
    Lt = 11,
    Gt = 12,
    Le = 13,
}

impl Cond {
    pub fn invert(self) -> Cond {
        match self {
            Cond::Eq => Cond::Ne,
            Cond::Ne => Cond::Eq,
            Cond::Vs => Cond::Vc,
            Cond::Vc => Cond::Vs,
            Cond::Ge => Cond::Lt,
            Cond::Lt => Cond::Ge,
            Cond::Gt => Cond::Le,
            Cond::Le => Cond::Gt,
        }
    }
    fn name(self) -> &'static str {
        match self {
            Cond::Eq => "eq",
            Cond::Ne => "ne",
            Cond::Vs => "vs",
            Cond::Vc => "vc",
            Cond::Ge => "ge",
            Cond::Lt => "lt",
            Cond::Gt => "gt",
            Cond::Le => "le",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shift {
    Lsl = 0,
    Asr = 2,
}

#[derive(Clone, Copy)]
enum Fix {
    B26,
    Cond19,
}

#[derive(Default)]
pub struct Asm {
    pub code: Code,
    labels: Vec<Option<usize>>,
    fixups: Vec<(usize, Label, Fix)>,
}

fn x(r: u8) -> String {
    match r {
        31 => "xzr".into(),
        r => format!("x{r}"),
    }
}

fn xsp(r: u8) -> String {
    match r {
        31 => "sp".into(),
        r => format!("x{r}"),
    }
}

impl Asm {
    pub fn new() -> Asm {
        Asm::default()
    }

    fn w(&mut self, word: u32, text: String) {
        let at = self.code.bytes.len();
        self.code.bytes.extend_from_slice(&word.to_le_bytes());
        self.code.listing.push((at, 4, text));
    }

    pub fn new_label(&mut self) -> Label {
        self.labels.push(None);
        Label(self.labels.len() as u32 - 1)
    }
    pub fn bind(&mut self, l: Label) {
        self.labels[l.0 as usize] = Some(self.code.bytes.len());
    }

    pub fn movz(&mut self, d: u8, imm: u16, hw: u8) {
        let word = 0xD280_0000 | (hw as u32) << 21 | (imm as u32) << 5 | d as u32;
        self.w(word, format!("movz {}, #{:#x}, lsl #{}", x(d), imm, hw * 16));
    }
    pub fn movk(&mut self, d: u8, imm: u16, hw: u8) {
        let word = 0xF280_0000 | (hw as u32) << 21 | (imm as u32) << 5 | d as u32;
        self.w(word, format!("movk {}, #{:#x}, lsl #{}", x(d), imm, hw * 16));
    }
    /// Materialises a 64-bit constant with one movz and up to three movk.
    pub fn mov_imm(&mut self, d: u8, v: u64) {
        self.movz(d, v as u16, 0);
        for hw in 1..4u8 {
            let part = (v >> (16 * hw)) as u16;
            if part != 0 {
                self.movk(d, part, hw);
            }
        }
    }
    pub fn mov(&mut self, d: u8, s: u8) {
        self.w(
            0xAA00_03E0 | (s as u32) << 16 | d as u32,
            format!("mov {}, {}", x(d), x(s)),
        );
    }
    /// add/adds/sub/subs with a shifted register.
    #[allow(clippy::too_many_arguments)]
    fn arith_rr(&mut self, base: u32, name: &str, d: u8, n: u8, m: u8, sh: Shift, amt: u8) {
        let word = base | (sh as u32) << 22 | (m as u32) << 16 | (amt as u32) << 10 | (n as u32) << 5 | d as u32;
        let tail = if amt == 0 {
            String::new()
        } else {
            format!(", {} #{amt}", if sh == Shift::Asr { "asr" } else { "lsl" })
        };
        self.w(word, format!("{name} {}, {}, {}{tail}", x(d), x(n), x(m)));
    }
    pub fn add(&mut self, d: u8, n: u8, m: u8) {
        self.arith_rr(0x8B00_0000, "add", d, n, m, Shift::Lsl, 0);
    }
    pub fn adds(&mut self, d: u8, n: u8, m: u8) {
        self.arith_rr(0xAB00_0000, "adds", d, n, m, Shift::Lsl, 0);
    }
    pub fn subs(&mut self, d: u8, n: u8, m: u8) {
        self.arith_rr(0xEB00_0000, "subs", d, n, m, Shift::Lsl, 0);
    }
    pub fn cmp(&mut self, n: u8, m: u8) {
        self.cmp_shift(n, m, Shift::Lsl, 0);
    }
    pub fn cmp_shift(&mut self, n: u8, m: u8, sh: Shift, amt: u8) {
        self.arith_rr(0xEB00_0000, "subs", XZR, n, m, sh, amt);
        if let Some(last) = self.code.listing.last_mut() {
            last.2 = last.2.replacen("subs xzr, ", "cmp ", 1);
        }
    }
    /// add/sub/subs with a 12-bit immediate (`n` may be sp).
    fn arith_ri(&mut self, base: u32, name: &str, d: u8, n: u8, imm: u16) {
        assert!(imm < 4096, "imm12 out of range");
        let word = base | (imm as u32) << 10 | (n as u32) << 5 | d as u32;
        self.w(word, format!("{name} {}, {}, #{imm}", xsp(d), xsp(n)));
    }
    pub fn add_imm(&mut self, d: u8, n: u8, imm: u16) {
        self.arith_ri(0x9100_0000, "add", d, n, imm);
    }
    pub fn sub_imm(&mut self, d: u8, n: u8, imm: u16) {
        self.arith_ri(0xD100_0000, "sub", d, n, imm);
    }
    pub fn cmp_imm(&mut self, n: u8, imm: u16) {
        assert!(imm < 4096);
        let word = 0xF100_0000 | (imm as u32) << 10 | (n as u32) << 5 | XZR as u32;
        self.w(word, format!("cmp {}, #{imm}", x(n)));
    }
    pub fn mul(&mut self, d: u8, n: u8, m: u8) {
        self.w(
            0x9B00_7C00 | (m as u32) << 16 | (n as u32) << 5 | d as u32,
            format!("mul {}, {}, {}", x(d), x(n), x(m)),
        );
    }
    pub fn smulh(&mut self, d: u8, n: u8, m: u8) {
        self.w(
            0x9B40_7C00 | (m as u32) << 16 | (n as u32) << 5 | d as u32,
            format!("smulh {}, {}, {}", x(d), x(n), x(m)),
        );
    }
    pub fn asr_imm(&mut self, d: u8, n: u8, s: u8) {
        let word = 0x9340_FC00 | (s as u32) << 16 | (n as u32) << 5 | d as u32;
        self.w(word, format!("asr {}, {}, #{s}", x(d), x(n)));
    }
    pub fn lsl_imm(&mut self, d: u8, n: u8, s: u8) {
        let immr = (64 - s as u32) % 64;
        let imms = 63 - s as u32;
        let word = 0xD340_0000 | immr << 16 | imms << 10 | (n as u32) << 5 | d as u32;
        self.w(word, format!("lsl {}, {}, #{s}", x(d), x(n)));
    }
    /// Logical immediate for a run of `ones` low bits rotated right by `ror`
    /// (64-bit element, N = 1).
    fn logic_imm(&mut self, base: u32, name: &str, d: u8, n: u8, ones: u8, ror: u8) {
        let word = base | 1 << 22 | (ror as u32) << 16 | (ones as u32 - 1) << 10 | (n as u32) << 5 | d as u32;
        let value = ((1u64 << ones) - 1).rotate_right(ror as u32);
        self.w(word, format!("{name} {}, {}, #{value:#x}", x(d), x(n)));
    }
    pub fn and_imm(&mut self, d: u8, n: u8, ones: u8, ror: u8) {
        self.logic_imm(0x9200_0000, "and", d, n, ones, ror);
    }
    pub fn orr_imm(&mut self, d: u8, n: u8, ones: u8, ror: u8) {
        self.logic_imm(0xB200_0000, "orr", d, n, ones, ror);
    }
    pub fn cset(&mut self, d: u8, c: Cond) {
        let word = 0x9A9F_07E0 | (c.invert() as u32) << 12 | d as u32;
        self.w(word, format!("cset {}, {}", x(d), c.name()));
    }
    pub fn ldr(&mut self, t: u8, n: u8, off: u32) {
        assert!(off.is_multiple_of(8) && off / 8 < 4096, "ldr offset");
        self.w(
            0xF940_0000 | (off / 8) << 10 | (n as u32) << 5 | t as u32,
            format!("ldr {}, [{}, #{off}]", x(t), xsp(n)),
        );
    }
    pub fn str(&mut self, t: u8, n: u8, off: u32) {
        assert!(off.is_multiple_of(8) && off / 8 < 4096, "str offset");
        self.w(
            0xF900_0000 | (off / 8) << 10 | (n as u32) << 5 | t as u32,
            format!("str {}, [{}, #{off}]", x(t), xsp(n)),
        );
    }
    fn pair(&mut self, base: u32, t: u8, t2: u8, n: u8, off: i32) -> u32 {
        base | ((off / 8) as u32 & 0x7F) << 15 | (t2 as u32) << 10 | (n as u32) << 5 | t as u32
    }
    pub fn stp_pre(&mut self, t: u8, t2: u8, off: i32) {
        let w = self.pair(0xA980_0000, t, t2, SP, off);
        self.w(w, format!("stp {}, {}, [sp, #{off}]!", x(t), x(t2)));
    }
    pub fn stp(&mut self, t: u8, t2: u8, off: i32) {
        let w = self.pair(0xA900_0000, t, t2, SP, off);
        self.w(w, format!("stp {}, {}, [sp, #{off}]", x(t), x(t2)));
    }
    pub fn ldp(&mut self, t: u8, t2: u8, off: i32) {
        let w = self.pair(0xA940_0000, t, t2, SP, off);
        self.w(w, format!("ldp {}, {}, [sp, #{off}]", x(t), x(t2)));
    }
    pub fn ldp_post(&mut self, t: u8, t2: u8, off: i32) {
        let w = self.pair(0xA8C0_0000, t, t2, SP, off);
        self.w(w, format!("ldp {}, {}, [sp], #{off}", x(t), x(t2)));
    }
    pub fn b(&mut self, l: Label) {
        self.fixups.push((self.code.bytes.len(), l, Fix::B26));
        self.w(0x1400_0000, format!("b L{}", l.0));
    }
    pub fn b_cond(&mut self, c: Cond, l: Label) {
        self.fixups.push((self.code.bytes.len(), l, Fix::Cond19));
        self.w(0x5400_0000 | c as u32, format!("b.{} L{}", c.name(), l.0));
    }
    /// Conditional branch with full `b` range: `b.!c +8; b label`.
    pub fn b_cond_long(&mut self, c: Cond, l: Label) {
        let at = self.code.bytes.len();
        self.w(
            0x5400_0000 | 2 << 5 | c.invert() as u32,
            format!("b.{} {:#x}", c.invert().name(), at + 8),
        );
        self.b(l);
    }
    pub fn blr(&mut self, n: u8) {
        self.w(0xD63F_0000 | (n as u32) << 5, format!("blr {}", x(n)));
    }
    pub fn ret(&mut self) {
        self.w(0xD65F_03C0, "ret".into());
    }

    pub fn finish(mut self) -> Result<Code, String> {
        for (at, l, kind) in std::mem::take(&mut self.fixups) {
            let target = self.labels[l.0 as usize].ok_or("unbound label")?;
            let delta = target as i64 - at as i64;
            let units = if crate::plant::active("a64-unscaled") {
                delta
            } else {
                delta / 4
            };
            let mut word = u32::from_le_bytes(self.code.bytes[at..at + 4].try_into().unwrap());
            match kind {
                Fix::B26 => {
                    if !(-(1 << 25)..(1 << 25)).contains(&units) {
                        return Err("b out of range".into());
                    }
                    word |= units as u32 & 0x03FF_FFFF;
                }
                Fix::Cond19 => {
                    if !(-(1 << 18)..(1 << 18)).contains(&units) {
                        return Err("conditional branch out of range".into());
                    }
                    word |= (units as u32 & 0x7FFFF) << 5;
                }
            }
            self.code.bytes[at..at + 4].copy_from_slice(&word.to_le_bytes());
            // Every instruction is one 4-byte listing entry, in order.
            if let Some(entry) = self.code.listing.get_mut(at / 4).filter(|e| e.0 == at) {
                if let Some(i) = entry.2.rfind(" L") {
                    entry.2 = format!("{} {:#x}", &entry.2[..i], target);
                }
            }
        }
        Ok(self.code)
    }
}
