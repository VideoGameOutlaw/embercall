//! The method JIT: tiering policy, compilation pipeline and the bridge
//! between machine code and the VM.
//!
//! Pipeline: bytecode + type feedback -> IR ([`ir`]) -> optimised IR
//! ([`opt`]) -> linear-scan allocation ([`regalloc`]) -> machine code through
//! the shared lowering ([`lower`]) into the x86-64 ([`x64gen`]) or AArch64
//! ([`a64gen`]) generator.
//!
//! Compiled code has the C signature
//! `fn(ctx: *mut Ctx, base: *mut Value, entry_pc: u64) -> u64` and returns a
//! status: 0 = returned (value in `ctx.ret`), 1 = runtime error, 2 = side exit
//! (resume the interpreter at `ctx.deopt_pc`; the frame is already exact).

pub mod a64;
pub mod a64emu;
pub mod a64gen;
pub mod ir;
pub mod lower;
pub mod mem;
pub mod opt;
pub mod regalloc;
pub mod x64;
pub mod x64gen;

use crate::bytecode::Proto;
use crate::value::Value;
use crate::vm::{Backend, Ctx, JitMode, VResult, Vm};
use lower::{Code, STATUS_DEOPT, STATUS_RETURN};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Arch {
    X64,
    A64,
}

impl Arch {
    pub fn host() -> Option<Arch> {
        if cfg!(target_arch = "x86_64") && cfg!(unix) {
            Some(Arch::X64)
        } else if cfg!(target_arch = "aarch64") && cfg!(unix) {
            Some(Arch::A64)
        } else {
            None
        }
    }
}

/// Everything one compilation produced, kept for display and export.
#[derive(Clone, Debug)]
pub struct Compilation {
    pub ir_before: ir::Func,
    pub ir: ir::Func,
    pub alloc: regalloc::Allocation,
    pub code: Code,
}

pub fn helper_address() -> u64 {
    rt_exec as *const () as u64
}

/// Runs the full pipeline for one prototype and target.
pub fn compile(
    proto: &Proto,
    feedback: &[u8],
    force_deopt: bool,
    arch: Arch,
    pi: usize,
) -> Result<Compilation, String> {
    let ir_before = ir::build(proto, feedback, force_deopt);
    let mut f = ir_before.clone();
    opt::optimize(&mut f);
    // Only blocks that still exist can be entered from the interpreter.
    let labels: Vec<u32> = f
        .ins
        .iter()
        .filter_map(|i| if let ir::Ins::Label(pc) = i { Some(*pc) } else { None })
        .collect();
    f.entries.retain(|pc| labels.contains(pc));
    let (code, alloc) = match arch {
        Arch::X64 => {
            let m = x64gen::X64::new(helper_address());
            let saved = callee_saved(lower::Masm::alloc_regs(&m));
            let alloc = regalloc::allocate(&f, &saved);
            regalloc::verify(&alloc, &saved)?;
            (lower::lower(m, &f, &alloc, pi)?, alloc)
        }
        Arch::A64 => {
            let mut m = a64gen::A64::new(helper_address());
            // Conditional branches reach +-1 MiB. A generous size bound
            // decides whether every one of them needs the long form.
            let bound = 64 * f.ins.len() + 16 * f.exits.iter().map(|e| e.stores.len() + 4).sum::<usize>();
            m.long_branches = bound >= 1 << 20;
            let saved = callee_saved(lower::Masm::alloc_regs(&m));
            let alloc = regalloc::allocate(&f, &saved);
            regalloc::verify(&alloc, &saved)?;
            (lower::lower(m, &f, &alloc, pi)?, alloc)
        }
    };
    Ok(Compilation {
        ir_before,
        ir: f,
        alloc,
        code,
    })
}

fn callee_saved(regs: &[(u8, bool)]) -> Vec<bool> {
    regs.iter().map(|r| r.1).collect()
}

pub struct Compiled {
    pub code: Code,
    pub arch: Arch,
    pub entries: Vec<u32>,
    exec: Option<mem::ExecMem>,
}

#[derive(Default)]
pub struct FnJit {
    pub calls: u32,
    pub backedges: u32,
    pub deopts: u32,
    pub failed: bool,
    pub code: Option<Rc<Compiled>>,
}

#[derive(Default)]
pub struct JitState {
    pub fns: Vec<FnJit>,
    pub compiles: u64,
    pub deopts: u64,
}

impl JitState {
    pub fn resize(&mut self, n: usize) {
        self.fns.resize_with(n, FnJit::default);
    }
}

/// A function that deoptimises this often stays in the interpreter.
const MAX_DEOPTS: u32 = 64;

impl Vm {
    fn threshold(&self) -> u32 {
        if self.opts.jit == JitMode::Eager {
            0
        } else {
            self.opts.threshold
        }
    }

    fn target_arch(&self) -> Option<Arch> {
        match self.opts.backend {
            Backend::Native => Arch::host(),
            Backend::A64Emulated => Some(Arch::A64),
        }
    }

    /// Counts a call and says whether to run the function as machine code,
    /// compiling it first when it just became hot.
    pub fn jit_wants(&mut self, pi: usize) -> bool {
        if self.opts.jit == JitMode::Off {
            return false;
        }
        let threshold = self.threshold();
        let st = &mut self.jit.fns[pi];
        if st.code.is_some() {
            return true;
        }
        if st.failed {
            return false;
        }
        st.calls += 1;
        st.calls > threshold && self.jit_compile(pi)
    }

    fn jit_compile(&mut self, pi: usize) -> bool {
        let Some(arch) = self.target_arch() else {
            self.jit.fns[pi].failed = true;
            return false;
        };
        let proto = self.protos[pi].clone();
        match compile(&proto, &self.feedback[pi], self.opts.force_deopt, arch, pi) {
            Ok(c) => {
                if self.opts.trace_jit {
                    eprintln!(
                        "[jit] compiled {} ({} IR ins, {} spills, {} bytes {:?})",
                        proto.name,
                        c.ir.ins.len(),
                        c.alloc.nspill,
                        c.code.bytes.len(),
                        arch
                    );
                }
                let exec = if self.opts.backend == Backend::Native {
                    match mem::ExecMem::new(&c.code.bytes) {
                        Ok(m) => Some(m),
                        Err(_) => {
                            self.jit.fns[pi].failed = true;
                            return false;
                        }
                    }
                } else {
                    None
                };
                self.jit.compiles += 1;
                let compiled = Compiled {
                    code: c.code,
                    arch,
                    entries: c.ir.entries.clone(),
                    exec,
                };
                self.jit.fns[pi].code = Some(Rc::new(compiled));
                true
            }
            Err(e) => {
                if self.opts.trace_jit {
                    eprintln!("[jit] cannot compile {}: {e}", proto.name);
                }
                self.jit.fns[pi].failed = true;
                false
            }
        }
    }

    /// Called by the interpreter on a backward jump: compiles hot loops and
    /// enters machine code at the loop header (on-stack entry).
    pub fn on_back_edge(&mut self, pi: usize, fb: usize, target: usize) -> VResult<Option<Value>> {
        let threshold = self.threshold();
        let st = &mut self.jit.fns[pi];
        if st.code.is_none() {
            if st.failed {
                return Ok(None);
            }
            st.backedges += 1;
            if st.backedges <= threshold || !self.jit_compile(pi) {
                return Ok(None);
            }
        }
        let enters = self.jit.fns[pi]
            .code
            .as_ref()
            .is_some_and(|c| c.entries.contains(&(target as u32)));
        if !enters {
            return Ok(None);
        }
        self.run_native(pi, fb, target).map(Some)
    }

    /// Runs compiled code for proto `pi` in the frame at `fb`, entering at
    /// `pc` (0 or a loop header). Falls back to the interpreter on a side exit.
    pub fn run_native(&mut self, pi: usize, fb: usize, pc: usize) -> VResult<Value> {
        let c = self.jit.fns[pi].code.clone().expect("compiled code");
        let ctx = &mut self.ctx as *mut Ctx;
        // SAFETY: frames never extend past the fixed-size stack (checked in call_value).
        let base = unsafe { self.stack.as_mut_ptr().add(fb + 1) };
        let status = match &c.exec {
            Some(m) => {
                // SAFETY: the code was generated for this host with this signature.
                let f: extern "C" fn(*mut Ctx, *mut Value, u64) -> u64 = unsafe { std::mem::transmute(m.ptr()) };
                f(ctx, base, pc as u64)
            }
            None => a64emu::run(&c.code.bytes, ctx as u64, base as u64, pc as u64),
        };
        match status {
            STATUS_RETURN => Ok(Value(self.ctx.ret)),
            STATUS_DEOPT => {
                let resume = self.ctx.deopt_pc as usize;
                self.jit.deopts += 1;
                let st = &mut self.jit.fns[pi];
                st.deopts += 1;
                if self.opts.trace_jit {
                    eprintln!("[jit] side exit in {} at @{resume}", self.protos[pi].name);
                }
                if !self.opts.force_deopt {
                    st.code = None;
                    st.calls = 0;
                    st.backedges = 0;
                    st.failed = st.deopts >= MAX_DEOPTS;
                }
                self.interp(pi, fb, resume)
            }
            _ => Err(self.pending_error.take().unwrap_or_else(|| "unknown JIT error".into())),
        }
    }
}

/// Runtime entry for JIT code: executes bytecode instruction
/// `packed & 0xffffffff` of proto `packed >> 32` against the frame at `base`.
/// Returns 0 on success, 1 on error (message in `pending_error`). Panics are
/// caught here because they must not unwind through machine code.
pub extern "C" fn rt_exec(ctx: *mut Ctx, base: *mut Value, packed: u64) -> u64 {
    // SAFETY: `ctx` is the first field of a live `Vm` (repr(C)).
    let vm = unsafe { &mut *(ctx as *mut Vm) };
    let pi = (packed >> 32) as usize;
    let pc = (packed & 0xffff_ffff) as usize;
    let fb = (base as usize - vm.stack.as_ptr() as usize) / 8 - 1;
    let r = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| vm.exec(pi, fb, pc)));
    match r {
        Ok(Ok(())) => 0,
        Ok(Err(e)) => {
            vm.pending_error = Some(e);
            1
        }
        Err(p) => {
            let msg = p
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| p.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            vm.pending_error = Some(format!("panic: {msg}"));
            1
        }
    }
}
