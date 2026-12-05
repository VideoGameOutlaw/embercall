//! Command-line interface.

use embercall::explain;
use embercall::vm::{run_source, Backend, JitMode, Options};
use std::process::ExitCode;

const USAGE: &str = "usage:
  embercall run FILE [--jit=off|on|eager] [--trace-jit] [--gc-stress] [--force-deopt] [--a64-emu]
  embercall disasm-ir FILE
  embercall bench FILE...
  embercall export-web OUT_DIR SAMPLE.ec...
  embercall fuzz [--count=N] [--seed=S] [--a64-emu]
  embercall fuzz --show=SEED";

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let flag = |name: &str| args.iter().any(|a| a == name);
    let value = |name: &str| {
        args.iter()
            .find_map(|a| a.strip_prefix(&format!("{name}=")).map(str::to_string))
    };
    let read = |i: usize| -> Result<String, String> {
        let path = args.get(i).ok_or("missing file")?;
        std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))
    };
    let result = match args.first().map(String::as_str) {
        Some("run") => read(1).and_then(|src| {
            let jit = match value("--jit").as_deref() {
                Some("off") => JitMode::Off,
                Some("eager") => JitMode::Eager,
                None | Some("on") => JitMode::On,
                Some(other) => return Err(format!("unknown --jit mode {other}")),
            };
            let opts = Options {
                jit,
                trace_jit: flag("--trace-jit"),
                gc_stress: flag("--gc-stress"),
                force_deopt: flag("--force-deopt"),
                backend: if flag("--a64-emu") {
                    Backend::A64Emulated
                } else {
                    Backend::Native
                },
                ..Options::default()
            };
            let r = run_source(&src, opts);
            print!("{}", r.output);
            match r.error {
                Some(e) => Err(e),
                None => Ok(()),
            }
        }),
        Some("disasm-ir") => read(1).and_then(|src| {
            let (reports, _) = explain::explain(&src)?;
            for r in &reports {
                println!("{}", explain::render(r));
            }
            Ok(())
        }),
        Some("bench") => bench(&args[1..]),
        Some("export-web") => export_web(&args[1..]),
        Some("fuzz") if value("--show").is_some() => {
            let seed = value("--show").and_then(|v| v.parse().ok()).unwrap_or(1);
            print!("{}", embercall::fuzz::program(seed));
            Ok(())
        }
        Some("fuzz") => {
            let count = value("--count").and_then(|v| v.parse().ok()).unwrap_or(500);
            let seed = value("--seed").and_then(|v| v.parse().ok()).unwrap_or(1);
            let backend = if flag("--a64-emu") {
                Backend::A64Emulated
            } else {
                Backend::Native
            };
            let report = embercall::fuzz::differential(seed, count, backend);
            println!("{}", report.summary());
            match report.failures.first() {
                Some(f) => Err(format!("mismatch for seed {}:\n{}", f.seed, f.detail)),
                None => Ok(()),
            }
        }
        _ => Err(USAGE.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("error: {e}");
            ExitCode::FAILURE
        }
    }
}

/// Times each file with the interpreter and with the JIT (best of three
/// in-process runs, startup excluded) and prints a table.
fn bench(files: &[String]) -> Result<(), String> {
    println!(
        "{:<14} {:>12} {:>12} {:>8}",
        "benchmark", "interp ms", "jit ms", "speedup"
    );
    for path in files {
        let src = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let mut best = [f64::MAX; 2];
        let mut outputs = [String::new(), String::new()];
        for _ in 0..3 {
            for (i, jit) in [JitMode::Off, JitMode::On].into_iter().enumerate() {
                let t = std::time::Instant::now();
                let r = run_source(
                    &src,
                    Options {
                        jit,
                        ..Options::default()
                    },
                );
                best[i] = best[i].min(t.elapsed().as_secs_f64() * 1000.0);
                outputs[i] = r.transcript();
            }
        }
        if outputs[0] != outputs[1] {
            return Err(format!("{path}: interpreter and JIT disagree"));
        }
        let name = std::path::Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        println!(
            "{name:<14} {:>12.1} {:>12.1} {:>7.2}x",
            best[0],
            best[1],
            best[0] / best[1]
        );
    }
    Ok(())
}

/// Copies the static page and writes `data.js` with recorded compilations.
fn export_web(args: &[String]) -> Result<(), String> {
    let (out, files) = args.split_first().ok_or("missing output directory")?;
    let mut samples = Vec::new();
    for path in files {
        let src = std::fs::read_to_string(path).map_err(|e| format!("{path}: {e}"))?;
        let name = std::path::Path::new(path)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(path);
        samples.push((name.to_string(), src));
    }
    let data = embercall::export::export(&samples)?;
    std::fs::create_dir_all(out).map_err(|e| e.to_string())?;
    std::fs::write(std::path::Path::new(out).join("data.js"), data).map_err(|e| e.to_string())?;
    for page in ["index.html", "app.js", "style.css"] {
        let from = std::path::Path::new("web").join(page);
        std::fs::copy(&from, std::path::Path::new(out).join(page)).map_err(|e| format!("{}: {e}", from.display()))?;
    }
    println!("wrote {} samples to {out}", samples.len());
    Ok(())
}
