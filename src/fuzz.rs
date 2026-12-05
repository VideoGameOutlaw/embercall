//! Random program generator and differential tester.
//!
//! Each generated program is run by the interpreter alone and by the JIT at
//! threshold 0 (every function compiled on its first call, every loop entered
//! through on-stack entry), optionally with GC stress or with every guard
//! forced to fail. The complete transcripts (output plus final error) must be
//! identical.

use crate::value::{INT_MAX, INT_MIN};
use crate::vm::{run_source, Backend, JitMode, Options, RunResult};

/// xorshift64* generator; one draw per call, never two in one expression.
pub struct Rng(u64);

impl Rng {
    pub fn new(seed: u64) -> Rng {
        Rng(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1)
    }
    pub fn next_u64(&mut self) -> u64 {
        self.0 ^= self.0 >> 12;
        self.0 ^= self.0 << 25;
        self.0 ^= self.0 >> 27;
        self.0.wrapping_mul(0x2545_F491_4F6C_DD1D)
    }
    pub fn below(&mut self, n: u64) -> u64 {
        self.next_u64() % n
    }
}

struct Gen {
    rng: Rng,
    out: String,
    locals: Vec<String>,
    depth: u32,
    loops: u32,
}

const EDGE: &[i64] = &[
    0,
    1,
    -1,
    2,
    3,
    7,
    100,
    1 << 30,
    INT_MAX,
    INT_MIN,
    INT_MAX - 1,
    INT_MIN + 1,
    1 << 31,
    -(1 << 31),
];

impl Gen {
    fn int(&mut self) -> String {
        let pick = self.rng.below(10);
        let n = if pick < 2 {
            let i = self.rng.below(EDGE.len() as u64) as usize;
            EDGE[i]
        } else {
            self.rng.below(40) as i64 - 20
        };
        if n < 0 {
            format!("({n})")
        } else {
            n.to_string()
        }
    }

    fn var(&mut self) -> String {
        let i = self.rng.below(self.locals.len() as u64) as usize;
        self.locals[i].clone()
    }

    /// An integer-valued expression (rarely a boolean, to exercise type errors).
    fn expr(&mut self, d: u32) -> String {
        let pick = self.rng.below(if d > 2 { 3 } else { 40 });
        match pick {
            0 => self.int(),
            1 | 2 => self.var(),
            3..=14 => {
                let op = if self.rng.below(2) == 0 { "+" } else { "-" };
                let a = self.expr(d + 1);
                let b = self.expr(d + 1);
                format!("({a} {op} {b})")
            }
            15..=20 => {
                let a = self.expr(d + 1);
                let k = self.rng.below(9) as i64 - 4;
                format!("({a} * {})", if k < 0 { format!("({k})") } else { k.to_string() })
            }
            21..=25 => {
                // Divisors include -1 (INT_MIN / -1 leaves the 62-bit range).
                let op = if self.rng.below(2) == 0 { "/" } else { "%" };
                let a = self.expr(d + 1);
                let k = self.rng.below(12) as i64 - 3;
                let k = if k == 0 { 1 } else { k };
                format!("({a} {op} {})", if k < 0 { format!("({k})") } else { k.to_string() })
            }
            26..=30 => {
                let a = self.expr(d + 1);
                format!("helper({a})")
            }
            31..=33 => {
                let a = self.expr(d + 1);
                format!("(-{a})")
            }
            34..=36 => {
                let a = self.expr(d + 1);
                let b = self.expr(d + 1);
                format!("({a} * {b})")
            }
            37 => {
                // May divide by zero.
                let op = if self.rng.below(2) == 0 { "/" } else { "%" };
                let a = self.expr(d + 1);
                let b = self.var();
                format!("({a} {op} {b})")
            }
            38 if d == 0 => self.cond(d + 1),
            _ => self.var(),
        }
    }

    /// A boolean condition over integer expressions.
    fn cond(&mut self, d: u32) -> String {
        let pick = self.rng.below(if d > 2 { 6 } else { 9 });
        let ops = ["<", "<=", ">", ">=", "==", "!="];
        if pick == 8 {
            // Integer against another tag: nil, a bool, a float or a string.
            let a = self.var();
            let others = ["nil", "true", "0.5", "\"s\"", "(1 < 2)"];
            let o = others[self.rng.below(others.len() as u64) as usize];
            // Mostly equality, which is defined for every pair of types.
            let op = ["==", "!=", "==", "!=", "<"][self.rng.below(5) as usize];
            return format!("({a} {op} {o})");
        }
        if pick < 6 {
            let a = self.expr(d + 1);
            let b = self.expr(d + 1);
            return format!("({a} {} {b})", ops[pick as usize]);
        }
        let a = self.cond(d + 1);
        let b = self.cond(d + 1);
        format!("({a} {} {b})", if pick == 6 { "and" } else { "or" })
    }

    fn line(&mut self, s: &str) {
        for _ in 0..self.depth {
            self.out.push_str("  ");
        }
        self.out.push_str(s);
        self.out.push('\n');
    }

    fn fresh(&mut self, prefix: &str) -> String {
        self.loops += 1;
        format!("{prefix}{}", self.loops)
    }

    /// A bushy tree of sums over many variables: keeps many temporaries and
    /// loaded variables live at once, which forces spills.
    fn wide(&mut self, d: u32) -> String {
        if d == 0 || self.rng.below(6) == 0 {
            let v = self.var();
            let k = self.rng.below(7) as i64 - 3;
            return if k == 1 { v } else { format!("{v} * ({k})") };
        }
        let a = self.wide(d - 1);
        let b = self.wide(d - 1);
        let op = if self.rng.below(2) == 0 { "+" } else { "-" };
        format!("({a} {op} {b})")
    }

    fn stmt(&mut self) {
        let pick = self.rng.below(if self.depth > 3 { 6 } else { 16 });
        match pick {
            0..=3 => {
                let v = self.var();
                let e = self.expr(0);
                self.line(&format!("{v} = {e};"));
            }
            4 => {
                let v = self.var();
                self.line(&format!("print(\"{v}\", {v});"));
            }
            5 => {
                // Mixes a float into an integer variable: guards must fail.
                let v = self.var();
                let w = self.var();
                self.line(&format!("{v} = {w} * 0.5;"));
                self.line(&format!("{v} = int({v});"));
            }
            6 | 7 => {
                let c = self.cond(0);
                self.line(&format!("if {c} {{"));
                self.block(2);
                self.line("} else {");
                self.block(2);
                self.line("}");
            }
            8 => {
                self.loops += 1;
                let i = format!("i{}", self.loops);
                let n = self.rng.below(12);
                self.line(&format!("for {i} in 0..{n} {{"));
                self.locals.push(i);
                self.block(3);
                self.locals.pop();
                self.line("}");
            }
            9 => {
                // Alias an array, replace the original, allocate, then read
                // the alias: the alias is then reachable only through a
                // register written back late by buggy code.
                let v = self.var();
                let e = self.expr(1);
                self.loops += 1;
                let t = format!("t{}", self.loops);
                self.line(&format!("{v} = [{e}, \"s\"];"));
                self.line(&format!("let {t} = {v};"));
                self.line(&format!("{v} = [1];"));
                self.line("garbage = [2, 3];");
                self.line(&format!("print({t});"));
                self.line(&format!("{v} = len({t});"));
            }
            10 => {
                let v = self.var();
                let w = self.var();
                self.line(&format!("text = text + str({w});"));
                self.line(&format!("{v} = {v} + len(text) % 7;"));
            }
            11 => {
                // A boolean variable tested at a loop header and in an `if`.
                let f = self.fresh("f");
                let k = self.fresh("k");
                let c = self.cond(1);
                let m = self.rng.below(6);
                // The comparison must directly precede the loop header.
                self.line(&format!("let {k} = 0;"));
                self.line(&format!("let {f} = {c};"));
                self.line(&format!("while {f} {{"));
                self.block(3);
                self.line(&format!("  {k} = {k} + 1;"));
                self.line(&format!("  {f} = {k} < {m};"));
                self.line("}");
                let v = self.var();
                self.line(&format!("if {f} {{ {v} = {v} + 1; }} else {{ {v} = {v} - {k}; }}"));
            }
            12 => {
                // Nested loops whose inner body may side-exit; `break` leaves early.
                let i = self.fresh("i");
                let j = self.fresh("j");
                let n = self.rng.below(5);
                let m = self.rng.below(5);
                let v = self.var();
                let lim = self.int();
                self.line(&format!("for {i} in 0..{n} {{"));
                self.line(&format!("  for {j} in 0..{m} {{"));
                self.locals.push(i.clone());
                self.locals.push(j.clone());
                self.depth += 1;
                self.block(2);
                self.depth -= 1;
                self.locals.pop();
                self.locals.pop();
                self.line(&format!("    if {v} > {lim} {{ break; }}"));
                self.line("  }");
                self.line("}");
            }
            13 => {
                // Closures capturing a loop variable, called after the loop.
                let fs = self.fresh("fs");
                let j = self.fresh("j");
                let q = self.fresh("q");
                let n = self.rng.below(5);
                let v = self.var();
                self.line(&format!("let {fs} = [];"));
                self.line(&format!(
                    "for {j} in 0..{n} {{ push({fs}, fn(x) {{ return x * 3 + {j}; }}); }}"
                ));
                self.line(&format!("for {q} in 0..len({fs}) {{ {v} = {fs}[{q}]({v}); }}"));
            }
            14 => {
                let v = self.var();
                let e = self.wide(5);
                self.line(&format!("{v} = {e};"));
            }
            _ => {
                // The only reference to the first array is a register written
                // by a move; a collection during the following runtime calls
                // must still see it.
                let t = self.fresh("t");
                let u = self.fresh("u");
                let w = self.fresh("w");
                let e = self.expr(1);
                self.line(&format!("let {t} = [{e}, \"s\"];"));
                self.line(&format!("let {u} = {t};"));
                self.line(&format!("{t} = [1];"));
                self.line(&format!("let {w} = {t}[0];"));
                self.line("garbage = [2, 3];");
                self.line(&format!("print({u}, {w});"));
            }
        }
    }

    fn block(&mut self, n: u64) {
        self.depth += 1;
        let k = 1 + self.rng.below(n);
        for _ in 0..k {
            self.stmt();
        }
        self.depth -= 1;
    }
}

/// Generates one deterministic program for a seed.
pub fn program(seed: u64) -> String {
    let mut g = Gen {
        rng: Rng::new(seed),
        out: String::new(),
        locals: vec![],
        depth: 0,
        loops: 0,
    };
    g.out.push_str("let text = \"\";\nlet garbage = nil;\n");
    g.out
        .push_str("fn helper(x) { if x < 0 { return 0 - x; } return x + 1; }\n");
    g.out
        .push_str("fn deep(n) { if n < 1 { return 0; } return deep(n - 1) + 1; }\n");
    g.out
        .push_str("fn make(x) { let c = x; return fn(y) { c = c + y; return c; }; }\n");
    g.locals = vec!["a".into(), "b".into(), "c".into(), "d".into()];
    g.out.push_str("fn work(a, b) {\n  let c = a - b;\n  let d = 3;\n");
    g.block(8);
    g.out.push_str("  return a + b + c;\n}\n");
    let reps = 2 + g.rng.below(6);
    // One program in 16 recurses past the depth limit: a clean error.
    let depth = if g.rng.below(16) == 0 { 9000 } else { g.rng.below(3000) };
    let step = g.int();
    g.out.push_str(&format!(
        "let f = make(1);\nfor r in 0..{reps} {{\n  print(work(r, r * 2 + 1));\n  print(f({step}));\n}}\nprint(deep({depth}));\nprint(text);\n"
    ));
    g.out
}

pub struct Failure {
    pub seed: u64,
    pub detail: String,
}

#[derive(Default)]
pub struct Report {
    pub programs: u64,
    pub runs: u64,
    pub compiles: u64,
    pub deopts: u64,
    pub failures: Vec<Failure>,
}

impl Report {
    pub fn summary(&self) -> String {
        format!(
            "{} programs, {} runs, {} JIT compilations, {} side exits, {} mismatches",
            self.programs,
            self.runs,
            self.compiles,
            self.deopts,
            self.failures.len()
        )
    }
}

/// The engine configurations every program is checked under.
pub fn configs(backend: Backend) -> Vec<(&'static str, Options)> {
    let base = Options {
        jit: JitMode::Eager,
        threshold: 0,
        backend,
        ..Options::default()
    };
    vec![
        ("jit", base.clone()),
        (
            "jit+gc-stress",
            Options {
                gc_stress: true,
                ..base.clone()
            },
        ),
        (
            "jit+force-deopt",
            Options {
                force_deopt: true,
                ..base.clone()
            },
        ),
        (
            "interp+gc-stress",
            Options {
                jit: JitMode::Off,
                gc_stress: true,
                ..base
            },
        ),
    ]
}

/// Compares one source under every configuration against the interpreter.
pub fn check(src: &str, backend: Backend, report: &mut Report) -> Result<(), String> {
    let reference: RunResult = run_source(
        src,
        Options {
            jit: JitMode::Off,
            ..Options::default()
        },
    );
    report.programs += 1;
    for (name, opts) in configs(backend) {
        let r = run_source(src, opts);
        report.runs += 1;
        report.compiles += r.compiles;
        report.deopts += r.deopts;
        if r.transcript() != reference.transcript() {
            return Err(format!(
                "config {name} differs\n--- program\n{src}\n--- interpreter\n{}\n--- {name}\n{}",
                tail(&reference.transcript()),
                tail(&r.transcript())
            ));
        }
    }
    Ok(())
}

fn tail(s: &str) -> String {
    let lines: Vec<&str> = s.lines().collect();
    lines[lines.len().saturating_sub(12)..].join("\n")
}

pub fn differential(seed: u64, count: u64, backend: Backend) -> Report {
    let mut report = Report::default();
    for s in seed..seed + count {
        let src = program(s);
        if let Err(detail) = check(&src, backend, &mut report) {
            report.failures.push(Failure { seed: s, detail });
            break;
        }
    }
    report
}
