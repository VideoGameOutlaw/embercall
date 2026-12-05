//! Language semantics with known answers, checked under every engine.

use embercall::vm::{run_source, Backend, JitMode, Options};

fn engines() -> Vec<Options> {
    let mut v = vec![
        Options {
            jit: JitMode::Off,
            ..Options::default()
        },
        Options {
            jit: JitMode::Eager,
            backend: Backend::A64Emulated,
            ..Options::default()
        },
        Options {
            jit: JitMode::Eager,
            backend: Backend::A64Emulated,
            gc_stress: true,
            ..Options::default()
        },
    ];
    if embercall::jit::Arch::host().is_some() {
        v.push(Options {
            jit: JitMode::Eager,
            ..Options::default()
        });
        v.push(Options {
            jit: JitMode::On,
            threshold: 3,
            ..Options::default()
        });
        v.push(Options {
            jit: JitMode::Eager,
            gc_stress: true,
            ..Options::default()
        });
        v.push(Options {
            jit: JitMode::Eager,
            force_deopt: true,
            ..Options::default()
        });
    }
    v
}

fn expect(src: &str, want: &str) {
    for o in engines() {
        let r = run_source(src, o.clone());
        assert_eq!(r.transcript(), want, "engine {o:?}\nprogram:\n{src}");
    }
}

#[test]
fn arithmetic_and_integer_edges() {
    expect("print(7 / 2, -7 / 2, 7 % 3, -7 % 3, 2 * 3 + 4);", "3 -3 1 -1 10\n");
    expect(
        "print(2305843009213693951, -2305843009213693952);",
        "2305843009213693951 -2305843009213693952\n",
    );
    expect(
        "let x = 2305843009213693951; print(x - 1); print(x + 1);",
        "2305843009213693950\nerror: integer overflow\n",
    );
    expect(
        "let y = -2305843009213693952; print(y - 1);",
        "error: integer overflow\n",
    );
    expect("let y = -2305843009213693952; print(-y);", "error: integer overflow\n");
    expect(
        "let m = 1073741824; print(m * 2147483647); print(m * m * 4);",
        "2305843008139952128\nerror: integer overflow\n",
    );
    expect("print(1 / 0);", "error: division by zero\n");
}

#[test]
fn floats_strings_and_mixing() {
    expect("print(1.5 + 2, 3 / 2.0, 2.0 * 2, sqrt(16));", "3.5 1.5 4.0 4.0\n");
    expect(
        "print(\"ab\" + \"cd\", len(\"hello\"), \"abc\"[1], \"a\" < \"b\");",
        "abcd 5 b true\n",
    );
    expect(
        "print(str(12) + \"!\", int(\"42\") + 1, int(3.9), 1 == 1.0);",
        "12! 43 3 true\n",
    );
    expect("print(\"a\" - 1);", "error: cannot apply SUB to string and int\n");
}

#[test]
fn control_flow() {
    let src = "
        let total = 0;
        for i in 0..10 { if i % 2 == 0 { total = total + i; } else { total = total - 1; } }
        let n = 0;
        while true { n = n + 1; if n >= 5 { break; } }
        print(total, n, nil or 3, false and 1, !nil);";
    expect(src, "15 5 3 false true\n");
}

#[test]
fn recursion_and_deep_stacks() {
    expect(
        "fn fib(n) { if n < 2 { return n; } return fib(n-1) + fib(n-2); } print(fib(22));",
        "17711\n",
    );
    expect(
        "fn d(n) { if n == 0 { return 0; } return 1 + d(n - 1); } print(d(7000));",
        "7000\n",
    );
    expect("fn d(n) { return d(n + 1); } d(0);", "error: stack overflow\n");
}

#[test]
fn closures_share_captured_variables() {
    let src = "
        fn counter() {
            let c = 0;
            let inc = fn() { c = c + 1; return c; };
            let get = fn() { return c; };
            return [inc, get];
        }
        let p = counter();
        let q = counter();
        p[0](); p[0](); q[0]();
        print(p[1](), q[1]());
        let fs = [];
        for i in 0..3 { push(fs, fn() { return i * 10; }); }
        print(fs[0](), fs[1](), fs[2]());
        fn adder(x) { return fn(y) { return fn(z) { return x + y + z; }; }; }
        print(adder(1)(2)(3));";
    expect(src, "2 1\n0 10 20\n6\n");
}

#[test]
fn arrays_and_errors() {
    expect(
        "let a = [1, [2, 3]]; a[0] = \"x\"; push(a, nil); print(a, len(a), pop(a), a[1][1]);",
        "[x, [2, 3]] 3 nil 3\n",
    );
    expect(
        "let a = [1]; print(a[5]);",
        "error: index 5 out of range for length 1\n",
    );
    expect("let f = 3; f();", "error: cannot call int\n");
    expect(
        "fn g(a) { return a; } g();",
        "error: function 'g' expects 1 arguments, got 0\n",
    );
}

#[test]
fn garbage_is_collected_under_pressure() {
    let src = "
        let keep = [];
        for i in 0..2000 {
            let tmp = [i, str(i), [i]];
            if i % 500 == 0 { push(keep, tmp); }
        }
        let s = \"\";
        for i in 0..50 { s = s + str(i % 10); }
        print(len(keep), keep[3][1], len(s), s[49]);";
    expect(src, "4 1500 50 9\n");
}

#[test]
fn parse_errors_are_reported() {
    let r = run_source("let = 1;", Options::default());
    assert!(r.error.unwrap().starts_with("line 1:"));
    let r = run_source("print(2305843009213693952);", Options::default());
    assert!(r.error.unwrap().contains("62 bits"));
}
