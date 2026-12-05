//! The virtual machine: value stack, call protocol and the interpreter loop.

use crate::bytecode::{Bin, Instr, Proto};
use crate::heap::{Heap, Obj};
use crate::jit::JitState;
use crate::value::Value;
use std::rc::Rc;

/// Values the JIT reads and writes directly. Must stay the first field of
/// [`Vm`] so a `*mut Ctx` can be turned back into a `*mut Vm`.
#[repr(C)]
pub struct Ctx {
    pub ret: u64,
    pub deopt_pc: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum JitMode {
    Off,
    On,
    Eager,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Backend {
    /// Machine code for the host CPU, executed directly.
    Native,
    /// AArch64 code run by the built-in AArch64 emulator (any host).
    A64Emulated,
}

#[derive(Clone, Debug)]
pub struct Options {
    pub jit: JitMode,
    pub threshold: u32,
    pub gc_stress: bool,
    pub trace_jit: bool,
    /// Compile every type and overflow guard as an unconditional side exit.
    pub force_deopt: bool,
    pub backend: Backend,
}

impl Default for Options {
    fn default() -> Self {
        Options {
            jit: JitMode::On,
            threshold: 100,
            gc_stress: false,
            trace_jit: false,
            force_deopt: false,
            backend: Backend::Native,
        }
    }
}

pub const STACK_SLOTS: usize = 1 << 20;
pub const MAX_DEPTH: usize = 8000;

#[repr(C)]
pub struct Vm {
    pub ctx: Ctx,
    pub stack: Vec<Value>,
    pub top: usize,
    pub heap: Heap,
    pub globals: Vec<Value>,
    pub global_names: Vec<String>,
    pub protos: Vec<Rc<Proto>>,
    /// Per instruction: 1 once the interpreter saw a non-integer operand or
    /// an overflow there. The JIT only specialises sites still at 0.
    pub feedback: Vec<Vec<u8>>,
    pub jit: JitState,
    pub out: String,
    pub opts: Options,
    pub depth: usize,
    pub pending_error: Option<String>,
}

pub type VResult<T> = Result<T, String>;

impl Vm {
    pub fn new(opts: Options) -> Vm {
        let mut heap = Heap::new();
        heap.stress = opts.gc_stress;
        let mut vm = Vm {
            ctx: Ctx {
                ret: Value::NIL.0,
                deopt_pc: 0,
            },
            stack: vec![Value::NIL; STACK_SLOTS],
            top: 0,
            heap,
            globals: Vec::new(),
            global_names: Vec::new(),
            protos: Vec::new(),
            feedback: Vec::new(),
            jit: JitState::default(),
            out: String::new(),
            opts,
            depth: 0,
            pending_error: None,
        };
        crate::stdlib::install(&mut vm);
        vm
    }

    /// Compiles and runs a whole program.
    pub fn run_program(&mut self, src: &str) -> VResult<()> {
        let prog = crate::parser::parse(src)?;
        let protos = crate::compiler::compile(&prog, &mut self.heap, &mut self.global_names)?;
        self.globals.resize(self.global_names.len(), Value::NIL);
        self.feedback = protos.iter().map(|p| vec![0; p.code.len()]).collect();
        self.protos = protos.into_iter().map(Rc::new).collect();
        self.jit.resize(self.protos.len());
        let main = self.alloc(Obj::Closure { proto: 0, up: vec![] });
        self.stack[0] = main;
        self.top = 1;
        self.call_value(0, 0)?;
        Ok(())
    }

    pub fn alloc(&mut self, o: Obj) -> Value {
        if self.heap.wants_gc() {
            self.gc();
        }
        self.heap.insert(o)
    }

    /// Collects garbage. Roots: every live stack slot (interpreter and JIT
    /// frames share the stack) and the globals.
    pub fn gc(&mut self) {
        let Vm {
            heap,
            stack,
            globals,
            top,
            ..
        } = self;
        let mut roots = stack[..*top].iter().copied().chain(globals.iter().copied());
        heap.collect(&mut roots);
    }

    /// Calls the value at stack index `fb` with the `nargs` values after it.
    pub fn call_value(&mut self, fb: usize, nargs: usize) -> VResult<Value> {
        let callee = self.stack[fb];
        let pi = match callee.is_obj().then(|| self.heap.get(callee)) {
            Some(Obj::Closure { proto, .. }) => *proto as usize,
            Some(Obj::Native(id)) => return crate::stdlib::call_native(self, *id, fb, nargs),
            _ => return Err(format!("cannot call {}", self.type_name(callee))),
        };
        let p = self.protos[pi].clone();
        if nargs != p.nparams as usize {
            return Err(format!(
                "function '{}' expects {} arguments, got {nargs}",
                p.name, p.nparams
            ));
        }
        let end = fb + 1 + p.nregs as usize;
        if self.depth >= MAX_DEPTH || end > self.stack.len() {
            return Err("stack overflow".into());
        }
        for s in &mut self.stack[fb + 1 + nargs..end] {
            *s = Value::NIL;
        }
        let saved_top = self.top;
        self.top = self.top.max(end);
        self.depth += 1;
        let r = if self.jit_wants(pi) {
            self.run_native(pi, fb, 0)
        } else {
            self.interp(pi, fb, 0)
        };
        self.depth -= 1;
        self.top = saved_top;
        r
    }

    /// Interprets proto `pi` in the frame at `fb`, starting at `pc`.
    pub fn interp(&mut self, pi: usize, fb: usize, mut pc: usize) -> VResult<Value> {
        let p = self.protos[pi].clone();
        let r = fb + 1;
        loop {
            match &p.code[pc] {
                Instr::Jmp(t) => {
                    let t = *t as usize;
                    if t <= pc && self.opts.jit != crate::vm::JitMode::Off {
                        if let Some(v) = self.on_back_edge(pi, fb, t)? {
                            return Ok(v);
                        }
                    }
                    pc = t;
                    continue;
                }
                Instr::JmpIf(a, t) => {
                    if self.stack[r + *a as usize].truthy() {
                        pc = *t as usize;
                        continue;
                    }
                }
                Instr::JmpIfNot(a, t) => {
                    if !self.stack[r + *a as usize].truthy() {
                        pc = *t as usize;
                        continue;
                    }
                }
                Instr::Ret(a) => return Ok(self.stack[r + *a as usize]),
                Instr::Bin(op, d, a, b) => {
                    let x = self.stack[r + *a as usize];
                    let y = self.stack[r + *b as usize];
                    let fast = if x.is_int() && y.is_int() {
                        let (i, j) = (x.as_int(), y.as_int());
                        match op {
                            Bin::Add => Value::try_int(i + j),
                            Bin::Sub => Value::try_int(i - j),
                            Bin::Lt => Some(Value::bool(i < j)),
                            Bin::Le => Some(Value::bool(i <= j)),
                            _ => None,
                        }
                    } else {
                        None
                    };
                    match fast {
                        Some(v) => self.stack[r + *d as usize] = v,
                        None => self.exec(pi, fb, pc)?,
                    }
                }
                _ => self.exec(pi, fb, pc)?,
            }
            pc += 1;
        }
    }

    pub fn type_name(&self, v: Value) -> &'static str {
        if v.is_int() {
            return "int";
        }
        match v {
            Value::NIL => "nil",
            Value::TRUE | Value::FALSE => "bool",
            _ => match self.heap.get(v) {
                Obj::Str(_) => "string",
                Obj::Float(_) => "float",
                Obj::Array(_) => "array",
                Obj::Closure { .. } | Obj::Native(_) => "function",
                Obj::Cell(_) => "cell",
            },
        }
    }
}

/// Output and outcome of one program run.
#[derive(Debug, Clone, PartialEq)]
pub struct RunResult {
    pub output: String,
    pub error: Option<String>,
    pub compiles: u64,
    pub deopts: u64,
}

impl RunResult {
    /// Output followed by an `error:` line, the form the differential tester compares.
    pub fn transcript(&self) -> String {
        match &self.error {
            Some(e) => format!("{}error: {e}\n", self.output),
            None => self.output.clone(),
        }
    }
}

/// Runs `src` on a thread with a large native stack (deep recursion goes
/// through Rust frames) and turns panics into errors.
pub fn run_source(src: &str, opts: Options) -> RunResult {
    let src = src.to_string();
    let r = on_big_stack(move || {
        let mut vm = Vm::new(opts);
        let r = vm.run_program(&src);
        RunResult {
            output: std::mem::take(&mut vm.out),
            error: r.err(),
            compiles: vm.jit.compiles,
            deopts: vm.jit.deopts,
        }
    });
    match r {
        Ok(r) => r,
        Err(e) => {
            let msg = e
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| e.downcast_ref::<&str>().map(|s| s.to_string()))
                .unwrap_or_default();
            RunResult {
                output: String::new(),
                error: Some(format!("panic: {msg}")),
                compiles: 0,
                deopts: 0,
            }
        }
    }
}

/// Runs `f` on a fresh thread whose native stack is large enough for
/// [`MAX_DEPTH`] nested calls through the interpreter, the JIT and the
/// runtime. Any program run must go through here (or an equally large
/// stack): a default 2 MiB test thread overflows long before the limit.
pub fn on_big_stack<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> std::thread::Result<T> {
    std::thread::Builder::new()
        .stack_size(1 << 30)
        .spawn(f)
        .expect("spawn VM thread")
        .join()
}
