//! The tiny standard library: native functions bound to globals.

use crate::heap::Obj;
use crate::value::Value;
use crate::vm::{VResult, Vm};

pub const NATIVES: &[&str] = &["print", "len", "push", "pop", "str", "int", "float", "sqrt", "gc"];

pub fn install(vm: &mut Vm) {
    for (i, name) in NATIVES.iter().enumerate() {
        let v = vm.heap.alloc_permanent(Obj::Native(i as u8));
        vm.global_names.push(name.to_string());
        vm.globals.push(v);
    }
}

pub fn call_native(vm: &mut Vm, id: u8, fb: usize, nargs: usize) -> VResult<Value> {
    let name = NATIVES[id as usize];
    let arg = |vm: &Vm, i: usize| vm.stack[fb + 1 + i];
    let want = |n: usize| -> VResult<()> {
        if nargs == n {
            Ok(())
        } else {
            Err(format!("{name} expects {n} arguments, got {nargs}"))
        }
    };
    match name {
        "print" => {
            let parts: Vec<String> = (0..nargs).map(|i| vm.display(arg(vm, i), 0)).collect();
            vm.out.push_str(&parts.join(" "));
            vm.out.push('\n');
            Ok(Value::NIL)
        }
        "len" => {
            want(1)?;
            let v = arg(vm, 0);
            match v.is_obj().then(|| vm.heap.get(v)) {
                Some(Obj::Array(a)) => Ok(Value::int(a.len() as i64)),
                Some(Obj::Str(s)) => Ok(Value::int(s.len() as i64)),
                _ => Err(format!("len of {}", vm.type_name(v))),
            }
        }
        "push" | "pop" => {
            want(if name == "push" { 2 } else { 1 })?;
            let a = arg(vm, 0);
            let x = if nargs == 2 { arg(vm, 1) } else { Value::NIL };
            let tn = vm.type_name(a);
            match a.is_obj().then(|| vm.heap.get_mut(a)) {
                Some(Obj::Array(items)) if name == "push" => {
                    items.push(x);
                    Ok(Value::NIL)
                }
                Some(Obj::Array(items)) => items.pop().ok_or_else(|| "pop from empty array".into()),
                _ => Err(format!("{name} on {tn}")),
            }
        }
        "str" => {
            want(1)?;
            let s = vm.display(arg(vm, 0), 0);
            Ok(vm.alloc(Obj::Str(s)))
        }
        "int" => {
            want(1)?;
            let v = arg(vm, 0);
            if v.is_int() {
                return Ok(v);
            }
            match v.is_obj().then(|| vm.heap.get(v)) {
                Some(Obj::Float(f)) if f.is_finite() => {
                    Value::try_int(f.trunc() as i64).ok_or_else(|| "integer overflow".into())
                }
                Some(Obj::Str(s)) => Ok(s
                    .trim()
                    .parse::<i64>()
                    .ok()
                    .and_then(Value::try_int)
                    .unwrap_or(Value::NIL)),
                _ => Err(format!("int of {}", vm.type_name(v))),
            }
        }
        "float" | "sqrt" => {
            want(1)?;
            let v = arg(vm, 0);
            let f = if v.is_int() {
                v.as_int() as f64
            } else {
                match v.is_obj().then(|| vm.heap.get(v)) {
                    Some(Obj::Float(f)) => *f,
                    _ => return Err(format!("{name} of {}", vm.type_name(v))),
                }
            };
            let r = if name == "sqrt" { f.sqrt() } else { f };
            Ok(vm.alloc(Obj::Float(r)))
        }
        "gc" => {
            vm.gc();
            Ok(Value::NIL)
        }
        _ => unreachable!(),
    }
}
