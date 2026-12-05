//! JIT correctness: differential testing, deoptimisation, GC safety,
//! on-stack entry and the optimiser.

use embercall::fuzz;
use embercall::jit::{self, Arch};
use embercall::vm::{run_source, Backend, JitMode, Options, RunResult};

fn interp(src: &str) -> RunResult {
    run_source(
        src,
        Options {
            jit: JitMode::Off,
            ..Options::default()
        },
    )
}

/// Backends that can execute here: the host's own (if supported) and the
/// AArch64 emulator.
fn backends() -> Vec<Backend> {
    let mut v = vec![Backend::A64Emulated];
    if Arch::host().is_some() {
        v.insert(0, Backend::Native);
    }
    v
}

fn eager(backend: Backend) -> Options {
    Options {
        jit: JitMode::Eager,
        backend,
        ..Options::default()
    }
}

#[test]
fn differential_random_programs_native() {
    if Arch::host().is_none() {
        return;
    }
    let r = fuzz::differential(1, 400, Backend::Native);
    if let Some(f) = r.failures.first() {
        panic!("seed {}: {}", f.seed, f.detail);
    }
    assert_eq!(r.programs, 400);
    assert!(r.compiles > 1000, "{}", r.summary());
    assert!(r.deopts > 1000, "{}", r.summary());
}

#[test]
fn differential_random_programs_aarch64_emulated() {
    let r = fuzz::differential(5000, 200, Backend::A64Emulated);
    if let Some(f) = r.failures.first() {
        panic!("seed {}: {}", f.seed, f.detail);
    }
    assert!(r.compiles > 500, "{}", r.summary());
}

const OVERFLOW: &str = "
fn inc(x) { return x + 1; }
print(inc(5));
print(inc(2305843009213693950));
print(inc(2305843009213693951));";

#[test]
fn overflow_guard_deoptimises_and_the_interpreter_reports_it() {
    for b in backends() {
        let r = run_source(OVERFLOW, eager(b));
        assert_eq!(
            r.transcript(),
            "6\n2305843009213693951\nerror: integer overflow\n",
            "{b:?}"
        );
        assert_eq!(r.deopts, 1, "{b:?}");
    }
}

const STALE: &str = "
fn f(a, b) {
  let c = a + 1;
  let d = c + b;
  return d + c;
}
print(f(1, 2));
print(f(1, 0.5));
print(f(10, \"x\" == \"x\"));";

#[test]
fn side_exit_restores_pending_registers() {
    // The second call fails the guard on `b` while `c` is still only in a
    // machine register; the exit must write it back before resuming.
    let want = "6\n4.5\nerror: cannot apply ADD to int and bool\n";
    assert_eq!(interp(STALE).transcript(), want);
    for b in backends() {
        let r = run_source(STALE, eager(b));
        assert_eq!(r.transcript(), want, "{b:?}");
        assert!(r.deopts >= 1);
    }
}

#[test]
fn every_guard_forced_to_fail_still_matches() {
    let progs = [
        OVERFLOW,
        STALE,
        "fn s(n) { let t = 0; for i in 0..n { t = t + i * 2; } return t; } print(s(100), s(7));",
    ];
    for src in progs {
        let want = interp(src).transcript();
        for b in backends() {
            let r = run_source(
                src,
                Options {
                    force_deopt: true,
                    ..eager(b)
                },
            );
            assert_eq!(r.transcript(), want, "{b:?}\n{src}");
            assert!(r.deopts > 0);
        }
    }
}

#[test]
fn deopt_then_recompile_with_generic_code() {
    let src = "
fn sum(a) { let t = 0; for i in 0..len(a) { t = t + a[i]; } return t; }
let ints = [1, 2, 3];
let mixed = [1, 2.5, 3];
for k in 0..30 { sum(ints); }
print(sum(mixed));
for k in 0..30 { sum(mixed); }
print(sum(ints), sum(mixed));";
    for b in backends() {
        let r = run_source(
            src,
            Options {
                jit: JitMode::On,
                threshold: 5,
                backend: b,
                ..Options::default()
            },
        );
        assert_eq!(r.transcript(), "6.5\n6 6.5\n");
        assert!(r.compiles >= 2, "expected a recompilation, got {}", r.compiles);
        assert!(r.deopts >= 1);
    }
}

const ALIAS: &str = "
fn f(n) {
  let a = [n, \"s\"];
  let t = a;
  a = [1];
  let first = a[0];
  let g = [2, 3];
  print(t, a, g, first);
  return len(t);
}
print(f(1), f(2));";

#[test]
fn values_pending_across_runtime_calls_are_gc_roots() {
    let want = "[1, s] [1] [2, 3] 1\n[2, s] [1] [2, 3] 1\n2 2\n";
    assert_eq!(interp(ALIAS).transcript(), want);
    for b in backends() {
        let r = run_source(
            ALIAS,
            Options {
                gc_stress: true,
                ..eager(b)
            },
        );
        assert_eq!(r.transcript(), want, "{b:?}");
    }
}

#[test]
fn on_stack_entry_runs_hot_top_level_loops() {
    let src = "let t = 0; let i = 0; while i < 5000 { t = t + i; i = i + 1; } print(t);";
    for b in backends() {
        let r = run_source(
            src,
            Options {
                jit: JitMode::On,
                threshold: 10,
                backend: b,
                ..Options::default()
            },
        );
        assert_eq!(r.transcript(), "12497500\n");
        assert_eq!(
            r.compiles, 1,
            "the top-level code is compiled once and entered at the loop"
        );
    }
}

fn compiled(src: &str, name: &str) -> jit::Compilation {
    let (reports, _) = embercall::explain::explain(src).unwrap();
    reports.into_iter().find(|r| r.name == name).unwrap().x64
}

#[test]
fn constant_folding_and_dead_code_elimination() {
    let c = compiled(
        "fn f(x) { let a = 2; let b = 3; let unused = x; return a * b + 4; } print(f(1));",
        "f",
    );
    let after = c.ir.to_string();
    assert!(after.contains("const 10"), "{after}");
    assert!(
        !after.contains("add") && !after.contains("mul") && !after.contains("guard"),
        "{after}"
    );
    assert!(!after.contains("load r0"), "dead load of x kept:\n{after}");
    let before = c.ir_before.to_string();
    assert!(before.contains("mul") && before.contains("guard_int"));
}

#[test]
fn branches_on_comparisons_are_fused() {
    let c = compiled(
        "fn f(n) { let t = 0; while t < n { t = t + 1; } return t; } print(f(3));",
        "f",
    );
    let ir = c.ir.to_string();
    assert!(ir.contains("br.ge"), "{ir}");
    assert!(!ir.contains("br.false"), "{ir}");
    assert_eq!(c.ir.entries, vec![1]);
}

#[test]
fn generic_sites_call_the_runtime() {
    // Feedback from the interpreter run marks the float add as generic.
    let c = compiled("fn f(x) { return x + 1; } print(f(1.5));", "f");
    let ir = c.ir.to_string();
    assert!(ir.contains("exec @"), "{ir}");
    assert!(!ir.contains("guard_int"), "{ir}");
}

#[test]
fn redundant_guards_are_removed() {
    let src = "fn s(n) { let t = 0; for i in 0..n { t = t + i * 2; } return t; } print(s(10));";
    let c = compiled(src, "s");
    let count = |f: &jit::ir::Func| f.ins.iter().filter(|i| matches!(i, jit::ir::Ins::GuardInt(..))).count();
    assert_eq!(count(&c.ir_before), 8);
    // Loop test (2), the loop variable once, the accumulator once; the
    // product and constants are known integers.
    assert_eq!(count(&c.ir), 4, "{}", c.ir);
}

#[test]
fn register_allocations_never_overlap() {
    // Every function of many random programs, for both targets: no two
    // overlapping live intervals share a register or a spill slot.
    let mut checked = 0;
    for seed in 1..400 {
        let src = fuzz::program(seed);
        let (reports, _) = embercall::explain::explain(&src).unwrap();
        for r in reports {
            for (c, regs) in [
                (
                    &r.x64,
                    <jit::x64gen::X64 as jit::lower::Masm>::alloc_regs(&jit::x64gen::X64::new(0)),
                ),
                (
                    &r.a64,
                    <jit::a64gen::A64 as jit::lower::Masm>::alloc_regs(&jit::a64gen::A64::new(0)),
                ),
            ] {
                let saved: Vec<bool> = regs.iter().map(|r| r.1).collect();
                if let Err(e) = jit::regalloc::verify(&c.alloc, &saved) {
                    panic!("seed {seed}, {}: {e}\n{}", r.name, c.ir);
                }
                checked += 1;
            }
        }
    }
    assert!(checked > 1000);
}

#[test]
fn comparison_is_not_fused_into_a_branch_that_starts_a_block() {
    // `while f` starts at a loop header right after `let f = a < b`. Only the
    // fall-through path computed `a < b`; the back edge must test `f`.
    let src = "
fn h(a, b) {
  let n = 0;
  let f = a < b;
  while f { n = n + 1; f = n < 5; }
  return n;
}
let s = 0;
for i in 0..300 { s = s + h(i % 2, 1); }
print(s);";
    assert_eq!(interp(src).transcript(), "750\n");
    for b in backends() {
        for jit in [JitMode::On, JitMode::Eager] {
            let r = run_source(
                src,
                Options {
                    jit,
                    backend: b,
                    ..Options::default()
                },
            );
            assert_eq!(r.transcript(), "750\n", "{b:?} {jit:?}");
        }
    }
}

/// A function whose AArch64 code is over 1 MiB, so every conditional branch
/// takes the long form (inverted condition over an unconditional `b`).
fn huge_function(statements: usize) -> String {
    let mut s = String::from("fn big(x) {\n  let a = x;\n  let i = 0;\n  while i < 2 {\n");
    for k in 0..statements {
        s.push_str(if k % 2 == 0 {
            "    a = a + 3;\n"
        } else {
            "    a = a - 1;\n"
        });
    }
    s.push_str("    i = i + 1;\n  }\n  return a;\n}\nprint(big(5));\nprint(big(2305843009213693951 - 100000));\nprint(big(2305843009213693951 - 2));\n");
    s
}

#[test]
fn huge_functions_use_long_branches_correctly() {
    let n = 24000;
    let src = huge_function(n);
    let want = format!(
        "{}\n{}\nerror: integer overflow\n",
        5 + 2 * n,
        2305843009213693951i64 - 100000 + 2 * n as i64
    );
    assert_eq!(interp(&src).transcript(), want);
    let (reports, _) = embercall::explain::explain(&src).unwrap();
    let big = reports.iter().find(|r| r.name == "big").unwrap();
    assert!(big.a64.code.bytes.len() > 1 << 20, "{} bytes", big.a64.code.bytes.len());
    for b in backends() {
        let r = run_source(&src, eager(b));
        assert_eq!(r.transcript(), want, "{b:?}");
        assert!(r.compiles >= 1 && r.deopts <= 2, "{b:?}: {} deopts", r.deopts);
    }
}

#[test]
fn arithmetic_at_the_62_bit_edges() {
    // (expression over a and b, a, b, expected output or overflow). Values
    // checked with Python's unbounded integers against the 62-bit range.
    let min = "(-2305843009213693952)";
    let max = "2305843009213693951";
    let cases: &[(&str, &str, &str, &str)] = &[
        ("a * b", min, "1", "-2305843009213693952"),
        ("a * b", min, "(-1)", "error: integer overflow"),
        ("a * b", "1073741824", "2147483648", "error: integer overflow"),
        ("a * b", "2147483648", "1073741824", "error: integer overflow"),
        ("a * b", "(-1073741824)", "2147483648", "-2305843009213693952"),
        ("a * b", max, "(-1)", "-2305843009213693951"),
        ("a * b", "3", "768614336404564650", "2305843009213693950"),
        ("a * b", "(-3)", "768614336404564651", "error: integer overflow"),
        ("a * b", "4294967296", "4294967296", "error: integer overflow"),
        ("a - b", min, "1", "error: integer overflow"),
        ("a - b", "0", min, "error: integer overflow"),
        ("a - b", "(-1)", min, "2305843009213693951"),
        ("a + b", max, min, "-1"),
        ("a + b", max, "1", "error: integer overflow"),
        ("a / b", min, "(-1)", "error: integer overflow"),
        ("a % b", min, "(-1)", "0"),
        ("a / b", "7", "0", "error: division by zero"),
        ("a % b", "(-7)", "2", "-1"),
        ("a / b", "(-7)", "2", "-3"),
    ];
    for (e, a, b, want) in cases {
        // Called twice so the second call runs compiled code with clean feedback.
        let src = format!("fn f(a, b) {{ return {e}; }}\nprint(f(2, 3) * 0);\nprint(f({a}, {b}));");
        let want = format!("0\n{want}\n");
        assert_eq!(interp(&src).transcript(), want, "{src}");
        for bk in backends() {
            let r = run_source(&src, eager(bk));
            assert_eq!(r.transcript(), want, "{bk:?}\n{src}");
        }
    }
}

#[test]
fn explaining_a_deeply_recursive_program_reaches_the_depth_limit_cleanly() {
    // `explain` runs the program first; on a default 2 MiB test thread that
    // used to overflow the native stack long before the VM's depth limit.
    let src = "fn d(n) { if n < 1 { return 0; } return d(n - 1) + 1; } print(d(7000)); print(d(9000));";
    let (_, out) = embercall::explain::explain(src).unwrap();
    assert_eq!(out, "7000\nerror: stack overflow\n");
}
