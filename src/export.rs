//! Writes recorded compilations as a JavaScript data file for the web page.

use crate::explain::{explain, loc_name};
use crate::jit::{Arch, Compilation};

fn js(s: &str) -> String {
    let mut o = String::from("\"");
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '<' => o.push_str("\\u003c"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o.push('"');
    o
}

fn list(items: impl Iterator<Item = String>) -> String {
    format!("[{}]", items.collect::<Vec<_>>().join(","))
}

fn lines(text: &str) -> String {
    list(text.lines().map(js))
}

fn machine(c: &Compilation) -> String {
    list(c.code.listing.iter().map(|(off, len, text)| {
        let bytes: Vec<String> = c.code.bytes[*off..off + len]
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        format!("[{off},{},{}]", js(&bytes.join(" ")), js(text))
    }))
}

/// Builds the data file contents for a list of (name, source) samples.
pub fn export(samples: &[(String, String)]) -> Result<String, String> {
    let mut out = Vec::new();
    for (name, src) in samples {
        let (reports, output) = explain(src)?;
        let fns = list(reports.iter().map(|r| {
            let ivs = list(r.x64.alloc.intervals.iter().map(|iv| {
                format!(
                    "[{},{},{},{},{},{}]",
                    iv.v,
                    iv.start,
                    iv.end,
                    js(&loc_name(Arch::X64, r.x64.alloc.locs[iv.v as usize])),
                    js(&loc_name(Arch::A64, r.a64.alloc.locs[iv.v as usize])),
                    iv.crosses_call
                )
            }));
            format!(
                "{{\"name\":{},\"bytecode\":{},\"irBefore\":{},\"irAfter\":{},\"intervals\":{},\"x64\":{},\"a64\":{}}}",
                js(&r.name),
                list(r.bytecode.iter().map(|b| js(b))),
                lines(&r.x64.ir_before.to_string()),
                lines(&r.x64.ir.to_string()),
                ivs,
                machine(&r.x64),
                machine(&r.a64)
            )
        }));
        out.push(format!(
            "{{\"name\":{},\"source\":{},\"output\":{},\"functions\":{}}}",
            js(name),
            js(src),
            js(&output),
            fns
        ));
    }
    Ok(format!("window.EMBERCALL_SAMPLES = [{}];\n", out.join(",\n")))
}
