//! A small AArch64 emulator for exactly the instruction forms the code
//! generator emits. It lets the full differential test suite execute the
//! AArch64 backend on an x86-64 host. Loads and stores go to real memory
//! (the VM stack, the context and an emulated machine stack), and a `blr` to
//! the address of `rt_exec` calls the real runtime helper.

use super::helper_address;
use crate::value::Value;
use crate::vm::Ctx;

const RETURN_SENTINEL: u64 = 0xDEAD_0000;
/// x18: the platform register. Apple's ABI reserves it, so generated code
/// must neither read nor write it.
const PLATFORM_REG: u32 = 18;

struct Cpu {
    x: [u64; 32],
    sp: u64,
    n: bool,
    z: bool,
    c: bool,
    v: bool,
}

impl Cpu {
    /// Register read where 31 means xzr.
    fn r(&self, i: u32) -> u64 {
        assert_ne!(i, PLATFORM_REG, "a64emu: x18 is reserved on Apple platforms");
        if i == 31 {
            0
        } else {
            self.x[i as usize]
        }
    }
    /// Register read where 31 means sp.
    fn rsp(&self, i: u32) -> u64 {
        assert_ne!(i, PLATFORM_REG, "a64emu: x18 is reserved on Apple platforms");
        if i == 31 {
            assert!(
                self.sp.is_multiple_of(16),
                "a64emu: sp {:#x} not 16-byte aligned",
                self.sp
            );
            self.sp
        } else {
            self.x[i as usize]
        }
    }
    fn set(&mut self, i: u32, v: u64) {
        assert_ne!(i, PLATFORM_REG, "a64emu: x18 is reserved on Apple platforms");
        if i != 31 {
            self.x[i as usize] = v;
        }
    }
    fn set_sp(&mut self, i: u32, v: u64) {
        assert_ne!(i, PLATFORM_REG, "a64emu: x18 is reserved on Apple platforms");
        if i == 31 {
            self.sp = v;
        } else {
            self.x[i as usize] = v;
        }
    }
    fn cond(&self, c: u32) -> bool {
        match c {
            0 => self.z,
            1 => !self.z,
            6 => self.v,
            7 => !self.v,
            10 => self.n == self.v,
            11 => self.n != self.v,
            12 => !self.z && self.n == self.v,
            13 => self.z || self.n != self.v,
            _ => panic!("a64emu: unsupported condition {c}"),
        }
    }
    fn flags_add(&mut self, a: u64, b: u64) -> u64 {
        let (r, c) = a.overflowing_add(b);
        self.c = c;
        self.v = (a as i64).overflowing_add(b as i64).1;
        self.n = (r as i64) < 0;
        self.z = r == 0;
        r
    }
    fn flags_sub(&mut self, a: u64, b: u64) -> u64 {
        let r = a.wrapping_sub(b);
        self.c = a >= b;
        self.v = (a as i64).overflowing_sub(b as i64).1;
        self.n = (r as i64) < 0;
        self.z = r == 0;
        r
    }
}

/// Recognisable values the caller keeps in callee-saved registers.
fn callee_saved(r: usize) -> u64 {
    0x5AFE_0000_0000_0000 | r as u64
}

fn sext(v: u32, bits: u32) -> i64 {
    ((v as i64) << (64 - bits)) >> (64 - bits)
}

/// Executes generated AArch64 code with the JIT calling convention and
/// returns the status in x0.
pub fn run(code: &[u8], ctx: u64, base: u64, entry_pc: u64) -> u64 {
    let mut stack = vec![0u64; 8192];
    let stack_lo = stack.as_mut_ptr() as u64;
    let top = (stack_lo + 8 * stack.len() as u64) & !15;
    let mut cpu = Cpu {
        x: [0; 32],
        sp: top,
        n: false,
        z: false,
        c: false,
        v: false,
    };
    cpu.x[0] = ctx;
    cpu.x[1] = base;
    cpu.x[2] = entry_pc;
    cpu.x[30] = RETURN_SENTINEL;
    for r in 19..=29 {
        cpu.x[r] = callee_saved(r);
    }
    let mut pc: usize = 0;
    let helper = helper_address();
    loop {
        let w = u32::from_le_bytes(code[pc..pc + 4].try_into().expect("in bounds"));
        let rd = w & 31;
        let rn = (w >> 5) & 31;
        let rm = (w >> 16) & 31;
        let mut next = pc + 4;
        match w {
            _ if w & 0xFF80_0000 == 0xD280_0000 => {
                let s = 16 * ((w >> 21) & 3);
                cpu.set(rd, (((w >> 5) & 0xFFFF) as u64) << s);
            }
            _ if w & 0xFF80_0000 == 0xF280_0000 => {
                let s = 16 * ((w >> 21) & 3);
                let old = cpu.r(rd) & !(0xFFFFu64 << s);
                cpu.set(rd, old | (((w >> 5) & 0xFFFF) as u64) << s);
            }
            _ if w & 0x1F20_0000 == 0x0B00_0000 && w >> 31 == 1 || w & 0xFF20_0000 == 0xAA00_0000 => {
                let amt = (w >> 10) & 63;
                let m = cpu.r(rm);
                let m = match (w >> 22) & 3 {
                    0 => m << amt,
                    2 => ((m as i64) >> amt) as u64,
                    s => panic!("a64emu: shift type {s}"),
                };
                let a = cpu.r(rn);
                let r = match w >> 24 {
                    0xAA => a | m,
                    0x8B => a.wrapping_add(m),
                    0xAB => cpu.flags_add(a, m),
                    0xCB => a.wrapping_sub(m),
                    0xEB => cpu.flags_sub(a, m),
                    _ => panic!("a64emu: unsupported register op {w:#010x}"),
                };
                cpu.set(rd, r);
            }
            _ if matches!(w & 0xFF80_0000, 0x9100_0000 | 0xD100_0000 | 0xF100_0000) => {
                let imm = ((w >> 10) & 0xFFF) as u64;
                let a = cpu.rsp(rn);
                match w & 0xFF80_0000 {
                    0x9100_0000 => cpu.set_sp(rd, a.wrapping_add(imm)),
                    0xD100_0000 => cpu.set_sp(rd, a.wrapping_sub(imm)),
                    _ => {
                        let r = cpu.flags_sub(a, imm);
                        cpu.set(rd, r);
                    }
                }
            }
            _ if w & 0xFFE0_8000 == 0x9B00_0000 => {
                let ra = (w >> 10) & 31;
                cpu.set(rd, cpu.r(ra).wrapping_add(cpu.r(rn).wrapping_mul(cpu.r(rm))));
            }
            _ if w & 0xFFE0_FC00 == 0x9B40_7C00 => {
                let p = (cpu.r(rn) as i64 as i128) * (cpu.r(rm) as i64 as i128);
                cpu.set(rd, (p >> 64) as u64);
            }
            _ if w & 0xFFC0_FC00 == 0x9340_FC00 => {
                cpu.set(rd, ((cpu.r(rn) as i64) >> ((w >> 16) & 63)) as u64);
            }
            _ if w & 0xFFC0_0000 == 0xD340_0000 => {
                let shift = 63 - ((w >> 10) & 63);
                assert_eq!((w >> 16) & 63, (64 - shift) % 64, "a64emu: only lsl is supported");
                cpu.set(rd, cpu.r(rn) << shift);
            }
            _ if matches!(w & 0xFFC0_0000, 0x9240_0000 | 0xB240_0000) => {
                let immr = (w >> 16) & 63;
                let imms = (w >> 10) & 63;
                let mask = ((1u128 << (imms + 1)) - 1) as u64;
                let mask = mask.rotate_right(immr);
                let r = if w & 0xFFC0_0000 == 0x9240_0000 {
                    cpu.r(rn) & mask
                } else {
                    cpu.r(rn) | mask
                };
                cpu.set_sp(rd, r);
            }
            _ if w & 0xFFE0_0C00 == 0x9A80_0400 => {
                let r = if cpu.cond((w >> 12) & 15) {
                    cpu.r(rn)
                } else {
                    cpu.r(rm).wrapping_add(1)
                };
                cpu.set(rd, r);
            }
            _ if matches!(w & 0xFFC0_0000, 0xF940_0000 | 0xF900_0000) => {
                let addr = cpu.rsp(rn) + 8 * ((w >> 10) & 0xFFF) as u64;
                assert!(addr.is_multiple_of(8), "a64emu: unaligned access {addr:#x}");
                // SAFETY: generated code only addresses the VM stack, the
                // context and the emulated machine stack.
                unsafe {
                    if w & 0xFFC0_0000 == 0xF940_0000 {
                        cpu.set(rd, *(addr as *const u64));
                    } else {
                        *(addr as *mut u64) = cpu.r(rd);
                    }
                }
            }
            _ if matches!(w & 0xFFC0_0000, 0xA980_0000 | 0xA900_0000 | 0xA940_0000 | 0xA8C0_0000) => {
                let off = sext((w >> 15) & 0x7F, 7) * 8;
                let rt2 = (w >> 10) & 31;
                let b = cpu.rsp(rn);
                let kind = w & 0xFFC0_0000;
                let addr = if kind == 0xA8C0_0000 {
                    b
                } else {
                    b.wrapping_add(off as u64)
                };
                // SAFETY: as above; pairs only touch the emulated machine stack.
                unsafe {
                    let p = addr as *mut u64;
                    if kind == 0xA940_0000 || kind == 0xA8C0_0000 {
                        cpu.set(rd, *p);
                        cpu.set(rt2, *p.add(1));
                    } else {
                        *p = cpu.r(rd);
                        *p.add(1) = cpu.r(rt2);
                    }
                }
                if kind == 0xA980_0000 || kind == 0xA8C0_0000 {
                    cpu.set_sp(rn, b.wrapping_add(off as u64));
                }
            }
            _ if w & 0xFC00_0000 == 0x1400_0000 => {
                next = (pc as i64 + 4 * sext(w & 0x03FF_FFFF, 26)) as usize;
            }
            _ if w & 0xFF00_0010 == 0x5400_0000 => {
                if cpu.cond(w & 15) {
                    next = (pc as i64 + 4 * sext((w >> 5) & 0x7FFFF, 19)) as usize;
                }
            }
            _ if w & 0xFFFF_FC1F == 0xD63F_0000 => {
                let target = cpu.r(rn);
                assert_eq!(target, helper, "a64emu: call to an unknown address");
                // AAPCS64: sp is 16-byte aligned at every call, and x29
                // points at a valid frame record {caller's x29, our x30}.
                assert!(
                    cpu.sp.is_multiple_of(16),
                    "a64emu: call with sp {:#x} misaligned",
                    cpu.sp
                );
                // SAFETY: x29 was checked to lie in the emulated stack.
                let (fp0, lr0) = unsafe {
                    assert!(
                        cpu.x[29] >= stack_lo && cpu.x[29] + 16 <= top,
                        "a64emu: x29 outside the stack"
                    );
                    let p = cpu.x[29] as *const u64;
                    (*p, *p.add(1))
                };
                assert_eq!(fp0, callee_saved(29), "a64emu: broken frame chain (saved x29)");
                assert_eq!(lr0, RETURN_SENTINEL, "a64emu: broken frame chain (saved x30)");
                cpu.x[0] = super::rt_exec(cpu.x[0] as *mut Ctx, cpu.x[1] as *mut Value, cpu.x[2]);
                // The callee may clobber every caller-saved register and the
                // flags; `blr` itself wrote the link register.
                for r in 1..=17 {
                    cpu.x[r] = 0xBAD0_BAD0_BAD0_BAD0;
                }
                cpu.x[30] = (code.as_ptr() as u64).wrapping_add(pc as u64 + 4);
                (cpu.n, cpu.z, cpu.c, cpu.v) = (true, false, true, true);
            }
            0xD65F_03C0 => {
                assert_eq!(cpu.x[30], RETURN_SENTINEL, "a64emu: unexpected return address");
                assert_eq!(cpu.sp, top, "a64emu: unbalanced stack");
                for r in 19..=29 {
                    assert_eq!(cpu.x[r], callee_saved(r), "a64emu: x{r} not restored");
                }
                return cpu.x[0];
            }
            _ => panic!("a64emu: unsupported instruction {w:#010x} at {pc:#x}"),
        }
        pc = next;
    }
}

#[cfg(test)]
mod tests {
    use super::super::a64::{Asm, SP};
    use super::*;

    fn code(build: impl FnOnce(&mut Asm)) -> Vec<u8> {
        let mut a = Asm::new();
        build(&mut a);
        a.finish().unwrap().bytes
    }

    fn panic_text(code: Vec<u8>) -> String {
        let r = std::panic::catch_unwind(|| run(&code, 0, 0, 0));
        match r {
            Ok(_) => String::new(),
            Err(p) => p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default(),
        }
    }

    #[test]
    fn a_well_formed_function_runs() {
        let c = code(|a| {
            a.movz(0, 7, 0);
            a.ret();
        });
        assert_eq!(run(&c, 0, 0, 0), 7);
    }

    #[test]
    fn the_platform_register_is_off_limits() {
        let c = code(|a| {
            a.mov(18, 0);
            a.ret();
        });
        assert!(panic_text(c).contains("x18"));
        let c = code(|a| {
            a.mov(0, 18);
            a.ret();
        });
        assert!(panic_text(c).contains("x18"));
    }

    #[test]
    fn calls_need_an_aligned_stack_and_a_frame_record() {
        // Misaligned sp at the call.
        let c = code(|a| {
            a.stp_pre(29, 30, -16);
            a.add_imm(29, SP, 0);
            a.sub_imm(SP, SP, 8);
            a.mov_imm(16, helper_address());
            a.blr(16);
            a.ret();
        });
        assert!(panic_text(c).contains("misaligned"));
        // No frame record: x29 still holds the caller's value.
        let c = code(|a| {
            a.stp_pre(19, 20, -16);
            a.mov_imm(16, helper_address());
            a.blr(16);
            a.ret();
        });
        assert!(panic_text(c).contains("x29"));
    }

    #[test]
    fn sp_based_accesses_need_alignment() {
        let c = code(|a| {
            a.sub_imm(SP, SP, 8);
            a.str(0, SP, 0);
            a.add_imm(SP, SP, 8);
            a.ret();
        });
        assert!(panic_text(c).contains("aligned"));
    }
}
