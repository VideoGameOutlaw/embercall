# Embercall

Embercall is a small dynamically typed language with a register bytecode interpreter and a method JIT that writes its own x86-64 and AArch64 machine code, in Rust with no dependencies.

[Open the live demo](https://videogameoutlaw.github.io/embercall/)

![The JIT explorer showing live intervals for a loop](docs/explorer.png)

> Built by Claude Opus 5.5, published as an experiment.

## Features

- Language: 62-bit tagged integers, boxed floats, booleans, nil, strings, arrays, first-class functions, closures with shared captured variables, `if`, `while`, `for i in a..b`, `break`, recursion, and a tiny standard library (`print`, `len`, `push`, `pop`, `str`, `int`, `float`, `sqrt`, `gc`).
- Front end: hand-written lexer, Pratt parser with scope resolution, compiler to register bytecode.
- Mark-sweep garbage collector with precise roots and a stress mode that collects before every allocation.
- Method JIT triggered by call counters and loop back-edge counters, with on-stack entry at loop headers.
- SSA-style IR with constant folding, redundant-guard elimination, unreachable-code removal and dead-code elimination; linear-scan register allocation with spilling, restricted to callee-saved registers for any value that spans a runtime call (the IR builder currently never produces such a value; only the planted `gc-root` bug does), and a linear-time checker that rejects any allocation where two live values share a location.
- Integer fast paths with type guards and overflow checks that side-exit back to the interpreter with an exact frame.
- Two code generators behind one lowering layer: x86-64 (REX, ModRM and SIB encoded by hand) and AArch64 (fixed-width encodings, movz/movk constants, branch range checks with a long form).
- A built-in AArch64 emulator for the generator's instruction subset, so the AArch64 backend runs the whole test suite on an x86-64 machine too. It is stricter than the hardware about the ABI: it faults on any use of x18 (reserved on Apple platforms), on a call or stack access with `sp` not 16-byte aligned, on a call without a valid x29/x30 frame record, on unaligned loads and stores, and on a return with any of x19 to x29, x30 or `sp` not restored. `blr` clobbers x1 to x17 and the flags and writes the link register.
- Differential tester, forced-deopt mode, GC stress mode, byte-exact encoder tests, and a planted-bug script.
- A static web page that shows recorded compilations stage by stage.

## How it works

**Values.** A value is one 64-bit word. The low two bits are a tag: `01` is a small integer stored as `n << 2 | 1`, `10` is nil, false or true, and `00` is a heap reference. Integers have 62 bits; a result outside that range raises `integer overflow` (no silent wrap, no bignums). Floats are boxed heap objects.

**Bytecode.** Each call frame is a window of the VM's value stack. Register `r` of a frame lives at `stack[fb + 1 + r]` and the callee closure sits at `stack[fb]`. A call `CALL a, n` finds the callee in `a` and arguments in `a+1..`, so the callee frame starts at the caller's register `a` and nothing is copied. Captured variables are boxed in heap cells when declared, which the parser knows because scope resolution marks every variable referenced from a nested function.

**Interpreter and runtime.** The interpreter handles control flow and the integer fast path inline. Every other instruction goes through `Vm::exec`, which is also what JIT code calls for instructions it does not specialise. Both engines therefore share one definition of the language.

**Tiering.** Each function counts calls and backward jumps. When either passes the threshold (100 by default, 0 with `--jit=eager`), the function is compiled. The interpreter also records type feedback per arithmetic instruction: once it sees a non-integer operand or an overflow there, the JIT compiles that site as a runtime call instead of an integer fast path.

**IR.** The builder walks each basic block keeping a map from bytecode register to the IR value that currently holds it. Writes are deferred: a written register is stored back to its frame slot only at the end of the block, before a runtime call, or inside a side exit. So every IR value is block-local, and at every block boundary and every runtime call the frame slots hold the exact interpreter state. This one invariant makes three things simple:

- Side exits. A guard records the pending (register, value) writes at that point. The exit stub stores them, writes the resume pc and returns status 2, and the interpreter continues at that instruction in the same frame.
- On-stack entry. Any loop header can be entered from the interpreter because nothing is kept in registers across blocks. The compiled function takes the entry pc as an argument and dispatches to the right block.
- GC safety. The value stack is a shadow stack: before every runtime call (the only place a collection can happen) every pending value has been stored to its slot, so the collector's roots are just the stack below `top` plus the globals. No stack maps are needed. The planted `gc-root` bug shows what happens when this rule is broken.

**Optimisation.** Constant folding evaluates arithmetic, comparisons and branches on constants (overflowing folds are left for runtime). A guard on a value that is already known to be an integer (a constant, an arithmetic result, or a value guarded earlier in the block) is removed. Unreachable code after jumps is dropped, and dead pure definitions (loads, constants, comparisons) are removed to a fixed point. A comparison feeding a conditional jump becomes one compare-and-branch.

**Register allocation.** Because values are block-local, a live interval is just definition to last use in instruction order, where a side exit that stores a value counts as a use. The allocator is Poletto and Sarkar linear scan: intervals that span a runtime call may only take callee-saved registers, short ones prefer caller-saved registers, and under pressure the interval that ends last is spilled to a stack slot.

**Code generation.** A shared lowering layer handles value locations, labels, exit stubs and entry dispatch, and calls a small `Masm` trait that each target implements. Tagged arithmetic needs no untagging: `(4x+1) - 1 + (4y+1) = 4(x+y)+1`, and a 64-bit signed overflow of that sum happens exactly when `x+y` leaves the 62-bit range, so `jo` (x86-64) or `b.vs` (AArch64) is the overflow check. Multiplication checks the high half (`imul` overflow flag, or `smulh` compared with the sign of the low half).

**Executable memory.** On x86-64 the code is copied into a read-write mapping that is then switched to read-execute. On macOS on Apple Silicon it uses `MAP_JIT`, `pthread_jit_write_protect_np` and `sys_icache_invalidate`. The few libc functions are declared directly; there are no crates.

## Usage

```sh
cargo build --release
./target/release/embercall run examples/basics.ec               # JIT after 100 calls
./target/release/embercall run examples/basics.ec --jit=off
./target/release/embercall run examples/basics.ec --jit=eager --trace-jit
./target/release/embercall run examples/basics.ec --jit=eager --a64-emu --gc-stress --force-deopt
./target/release/embercall disasm-ir web/samples/sum.ec         # bytecode, IR, intervals, both machine codes
./target/release/embercall bench bench/*.ec
./target/release/embercall fuzz --count=2000                    # differential tester
./target/release/embercall fuzz --show=27                       # print one generated program
```

A program:

```
fn counter(step) {
  let count = 0;
  return fn() { count = count + step; return count; };
}
let tick = counter(3);
tick();
print(tick());          // 6
print(7 / 2, 1.5 * 2);  // 3 3.0
```

To build the web page locally: `cargo run --release -- export-web web/dist web/samples/*.ec`, then open `web/dist/index.html`.

## Testing

```sh
cargo test --release            # unit, language, encoder and JIT tests
sh scripts/planted-bugs.sh      # each planted bug must make a test fail
```

- `tests/language.rs` checks known outputs under the interpreter, the native JIT (eager, threshold 3, GC stress, forced deopt) and the emulated AArch64 JIT.
- `tests/jit.rs` runs 400 random programs natively and 200 through the AArch64 emulator, each under four configurations (eager JIT, JIT with GC stress, JIT with every guard compiled as a side exit, interpreter with GC stress), and compares the full transcript with the plain interpreter. Programs use integers near the 62-bit limits, multiplication and division by negative numbers and by variables (so division by zero and `INT_MIN / -1`), floats flowing into integer code, comparisons of integers with nil, booleans, floats and strings, boolean variables tested at loop headers, nested loops with `break` and side exits in the inner body, closures capturing loop variables, wide expressions that force spills, deep recursion (up to 3000 frames, and past the 8000-frame limit in one program in 16), string building and array aliasing under allocation. It also tests side exits with pending registers, recompilation after a deopt, on-stack entry, constant folding, guard removal, multiplication, subtraction and division at the 62-bit edges against values computed independently, a function whose AArch64 code is over 1 MiB (long conditional branches), and that no two overlapping live intervals share a register or spill slot in any function of 400 random programs.
- Unit tests cover the allocator under random register pressure, the parser's nesting limit and the emulator's ABI checks.

An independent review found that the planted `gc-root` bug changed x86-64 output even when no collection ran. The cause was a real allocator bug: when linear scan spilled an interval that was already active, it could reuse a spill slot freed only after that interval had started, so two live values shared one slot. The planted bug made this likely, because values that span a call may only use the three callee-saved x86-64 registers; normal builds needed heavy register pressure to hit it. The same review fixed a compare-and-branch fusion that crossed a block boundary (a `while` testing a boolean computed just before the loop read stale registers on the back edge), the AArch64 long branch form that inverted `b.vs` to `b.vs` (functions over 1 MiB of code wrapped on overflow instead of side-exiting), quadratic time when patching branches in very large AArch64 functions, and native stack overflows in the parser and in `explain`. Each fix has a regression test, and the random tester now finds the fusion bug and the `gc-root` plant on its own.
- `tests/encoders.rs` checks every instruction form of both encoders byte for byte. The expected bytes came from the system assembler (LLVM 17), including the cases that need REX.B, a SIB byte (rsp/r12 bases) or a zero displacement (rbp/r13 bases), and scaled AArch64 branch offsets.
- `scripts/planted-bugs.sh` builds with `EMBERCALL_PLANT=<bug>` and expects failures: missing overflow check on add (overflow test and fuzzer), a side exit that skips the newest pending register (deopt test and fuzzer), values kept in registers across a runtime call so the GC cannot see them (GC test and fuzzer), unscaled AArch64 branch offsets (encoder test and emulated fuzzer), and a missing REX.B bit for r8 to r15 base registers (encoder test).

CI runs everything on ubuntu (x86-64) and macos-15 (Apple Silicon), where the AArch64 code runs natively, and prints the benchmark table.

## Benchmarks

`embercall bench bench/*.ec`, best of three in-process runs, on the x86-64 Mac this was built on (a busy machine, so treat the numbers as rough):

| benchmark | interpreter | JIT | speedup |
|---|---|---|---|
| loop (integer loop, 5M iterations) | 708 ms | 24 ms | 29.2x |
| arraysum (indexing through the runtime) | 511 ms | 135 ms | 3.8x |
| fib(30) | 311 ms | 140 ms | 2.2x |
| closures (cell access through the runtime) | 379 ms | 179 ms | 2.1x |
| nbody (boxed floats) | 769 ms | 582 ms | 1.3x |
| strings (concatenation) | 221 ms | 182 ms | 1.2x |

The integer loop is the JIT's best case. Everything that allocates or touches the heap goes through `Vm::exec`, so float, string and array code only saves the dispatch overhead. Calls also go through the runtime, which caps fib.

## Limitations

- Only integer arithmetic and comparisons are compiled inline. Floats, strings, arrays, globals, upvalues and calls are runtime calls; floats are boxed, so float code allocates on every operation.
- Values never stay in registers across blocks, so loop-carried values are stored and reloaded every iteration, and stores of dead temporaries are not removed.
- Deoptimisation throws the compiled code away (after 64 side exits a function stays interpreted). There is no inlining and no polymorphic call cache.
- The JIT targets the System V and AAPCS64 calling conventions on Unix; Windows is not supported. On AArch64 Linux the code path exists but is untested.
- On this machine the AArch64 backend is only executed by the built-in emulator, which implements exactly the instructions the generator emits; native AArch64 execution relies on the macOS CI runner.
- Expressions that need more than 250 registers in one function (for example a sum of a few hundred terms) are rejected by the compiler, and the parser rejects syntax nested more than 1000 levels deep. Both are clean errors.
- JIT code reaches the VM through a raw pointer while the VM is mutably borrowed further up the Rust stack. It works, but it is outside what Rust's aliasing rules promise.
- The web page shows recorded compilations; it does not run code. The x86-64 call targets in it are helper addresses on the recording machine.

## License

MIT
