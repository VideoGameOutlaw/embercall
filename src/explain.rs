//! Records every stage of compilation for each function of a program: used
//! by `embercall disasm-ir` and by the web page export.

use crate::jit::regalloc::Loc;
use crate::jit::{self, Arch, Compilation};
use crate::vm::{JitMode, Options, Vm};

pub struct FnReport {
    pub name: String,
    pub bytecode: Vec<String>,
    pub x64: Compilation,
    pub a64: Compilation,
}

/// Runs the program once in the interpreter to collect type feedback, then
/// compiles every function for both targets.
pub fn explain(src: &str) -> Result<(Vec<FnReport>, String), String> {
    let src = src.to_string();
    crate::vm::on_big_stack(move || explain_here(&src)).unwrap_or_else(|_| Err("panic while explaining".into()))
}

fn explain_here(src: &str) -> Result<(Vec<FnReport>, String), String> {
    let mut vm = Vm::new(Options {
        jit: JitMode::Off,
        ..Options::default()
    });
    let run = vm.run_program(src);
    let mut out = Vec::new();
    for (pi, p) in vm.protos.iter().enumerate() {
        let fb = &vm.feedback[pi];
        out.push(FnReport {
            name: p.name.clone(),
            bytecode: p
                .code
                .iter()
                .enumerate()
                .map(|(i, ins)| format!("{i:3}  {ins}"))
                .collect(),
            x64: jit::compile(p, fb, false, Arch::X64, pi)?,
            a64: jit::compile(p, fb, false, Arch::A64, pi)?,
        });
    }
    let mut output = std::mem::take(&mut vm.out);
    if let Err(e) = run {
        output.push_str(&format!("error: {e}\n"));
    }
    Ok((out, output))
}

pub fn loc_name(arch: Arch, l: Loc) -> String {
    match l {
        Loc::Reg(r) => {
            let regs = match arch {
                Arch::X64 => <jit::x64gen::X64 as jit::lower::Masm>::alloc_regs(&jit::x64gen::X64::new(0)),
                Arch::A64 => <jit::a64gen::A64 as jit::lower::Masm>::alloc_regs(&jit::a64gen::A64::new(0)),
            };
            let hw = regs[r as usize].0;
            match arch {
                Arch::X64 => jit::x64::NAMES[hw as usize].to_string(),
                Arch::A64 => format!("x{hw}"),
            }
        }
        Loc::Spill(k) => format!("spill{k}"),
        Loc::None => "-".into(),
    }
}

pub fn listing(c: &Compilation) -> String {
    let mut s = String::new();
    for (off, len, text) in &c.code.listing {
        let bytes: Vec<String> = c.code.bytes[*off..off + len]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        s.push_str(&format!("{off:5x}  {:<32} {text}\n", bytes.join(" ")));
    }
    s
}

/// Text report for one function.
pub fn render(r: &FnReport) -> String {
    let mut s = format!("== function {} ==\n-- bytecode\n", r.name);
    for b in &r.bytecode {
        s.push_str(b);
        s.push('\n');
    }
    s.push_str(&format!("-- IR before optimisation\n{}", r.x64.ir_before));
    s.push_str(&format!("-- IR after optimisation\n{}", r.x64.ir));
    s.push_str("-- live intervals (x86-64 / AArch64 location)\n");
    for iv in &r.x64.alloc.intervals {
        let a = loc_name(Arch::X64, r.x64.alloc.locs[iv.v as usize]);
        let b = loc_name(Arch::A64, r.a64.alloc.locs[iv.v as usize]);
        let call = if iv.crosses_call { " (crosses call)" } else { "" };
        s.push_str(&format!(
            "  v{:<4} [{:>3}, {:>3}]  {a:<6} {b}{call}\n",
            iv.v, iv.start, iv.end
        ));
    }
    s.push_str(&format!(
        "-- x86-64 ({} bytes)\n{}",
        r.x64.code.bytes.len(),
        listing(&r.x64)
    ));
    s.push_str(&format!(
        "-- AArch64 ({} bytes)\n{}",
        r.a64.code.bytes.len(),
        listing(&r.a64)
    ));
    s
}
