//! Semantics of every non-control instruction. The interpreter calls
//! [`Vm::exec`] for anything off its integer fast path, and JIT code calls it
//! (through `rt_exec`) for every instruction it does not specialise, so both
//! engines share one definition of the language.

use crate::bytecode::{Bin, Capture, Instr};
use crate::heap::Obj;
use crate::value::Value;
use crate::vm::{VResult, Vm};

enum Num {
    I(i64),
    F(f64),
}

impl Vm {
    pub fn exec(&mut self, pi: usize, fb: usize, pc: usize) -> VResult<()> {
        let p = self.protos[pi].clone();
        let r = fb + 1;
        let reg = |x: u8| r + x as usize;
        match &p.code[pc] {
            Instr::LoadK(a, k) => self.stack[reg(*a)] = p.consts[*k as usize],
            Instr::LoadNil(a) => self.stack[reg(*a)] = Value::NIL,
            Instr::LoadBool(a, b) => self.stack[reg(*a)] = Value::bool(*b),
            Instr::Move(a, b) => self.stack[reg(*a)] = self.stack[reg(*b)],
            Instr::GetGlobal(a, g) => self.stack[reg(*a)] = self.globals[*g as usize],
            Instr::SetGlobal(g, a) => self.globals[*g as usize] = self.stack[reg(*a)],
            Instr::GetUpval(a, u) => {
                let cell = self.upval(fb, *u);
                self.stack[reg(*a)] = self.cell_get(cell);
            }
            Instr::SetUpval(u, a) => {
                let cell = self.upval(fb, *u);
                let v = self.stack[reg(*a)];
                *self.heap.get_mut(cell) = Obj::Cell(v);
            }
            Instr::NewCell(a) => {
                let v = self.stack[reg(*a)];
                let c = self.alloc(Obj::Cell(v));
                self.stack[reg(*a)] = c;
            }
            Instr::GetCell(a, b) => self.stack[reg(*a)] = self.cell_get(self.stack[reg(*b)]),
            Instr::SetCell(a, b) => {
                let v = self.stack[reg(*b)];
                *self.heap.get_mut(self.stack[reg(*a)]) = Obj::Cell(v);
            }
            Instr::Closure(a, proto, caps) => {
                let up = caps
                    .iter()
                    .map(|c| match c {
                        Capture::Local(x) => self.stack[reg(*x)],
                        Capture::Upval(i) => self.upval(fb, *i),
                    })
                    .collect();
                let v = self.alloc(Obj::Closure {
                    proto: *proto as u32,
                    up,
                });
                self.stack[reg(*a)] = v;
            }
            Instr::Bin(op, d, a, b) => {
                let (x, y) = (self.stack[reg(*a)], self.stack[reg(*b)]);
                if !(x.is_int() && y.is_int()) {
                    self.feedback[pi][pc] = 1;
                }
                let v = match self.binary(*op, x, y) {
                    Ok(v) => v,
                    Err(e) => {
                        self.feedback[pi][pc] = 1;
                        return Err(e);
                    }
                };
                self.stack[reg(*d)] = v;
            }
            Instr::Neg(d, a) => {
                let x = self.stack[reg(*a)];
                let v = match self.num(x) {
                    Some(Num::I(i)) => Value::try_int(-i).ok_or("integer overflow")?,
                    Some(Num::F(f)) => self.alloc(Obj::Float(-f)),
                    None => return Err(format!("cannot negate {}", self.type_name(x))),
                };
                self.stack[reg(*d)] = v;
            }
            Instr::Not(d, a) => self.stack[reg(*d)] = Value::bool(!self.stack[reg(*a)].truthy()),
            Instr::Call(a, n) => {
                let v = self.call_value(reg(*a), *n as usize)?;
                self.stack[reg(*a)] = v;
            }
            Instr::NewArray(d, s, n) => {
                let items = self.stack[reg(*s)..reg(*s) + *n as usize].to_vec();
                let v = self.alloc(Obj::Array(items));
                self.stack[reg(*d)] = v;
            }
            Instr::GetIndex(d, a, i) => {
                let v = self.get_index(self.stack[reg(*a)], self.stack[reg(*i)])?;
                self.stack[reg(*d)] = v;
            }
            Instr::SetIndex(a, i, v) => {
                let (arr, idx, val) = (self.stack[reg(*a)], self.stack[reg(*i)], self.stack[reg(*v)]);
                let tn = self.type_name(arr);
                match arr.is_obj().then(|| self.heap.get_mut(arr)) {
                    Some(Obj::Array(items)) => {
                        let k = index_of(idx, items.len())?;
                        items[k] = val;
                    }
                    _ => return Err(format!("cannot index-assign {tn}")),
                }
            }
            Instr::Jmp(_) | Instr::JmpIf(..) | Instr::JmpIfNot(..) | Instr::Ret(_) => {
                unreachable!("control instruction passed to exec")
            }
        }
        Ok(())
    }

    fn upval(&self, fb: usize, u: u8) -> Value {
        match self.heap.get(self.stack[fb]) {
            Obj::Closure { up, .. } => up[u as usize],
            _ => unreachable!("frame without closure"),
        }
    }

    fn cell_get(&self, cell: Value) -> Value {
        match self.heap.get(cell) {
            Obj::Cell(v) => *v,
            _ => unreachable!("not a cell"),
        }
    }

    fn num(&self, v: Value) -> Option<Num> {
        if v.is_int() {
            return Some(Num::I(v.as_int()));
        }
        match v.is_obj().then(|| self.heap.get(v)) {
            Some(Obj::Float(f)) => Some(Num::F(*f)),
            _ => None,
        }
    }

    pub fn str_of(&self, v: Value) -> Option<&str> {
        match v.is_obj().then(|| self.heap.get(v)) {
            Some(Obj::Str(s)) => Some(s),
            _ => None,
        }
    }

    pub fn binary(&mut self, op: Bin, x: Value, y: Value) -> VResult<Value> {
        if let (Some(a), Some(b)) = (self.num(x), self.num(y)) {
            if let (Num::I(i), Num::I(j)) = (&a, &b) {
                let (i, j) = (*i, *j);
                let r = match op {
                    Bin::Add => i.checked_add(j),
                    Bin::Sub => i.checked_sub(j),
                    Bin::Mul => i.checked_mul(j),
                    Bin::Div | Bin::Mod if j == 0 => return Err("division by zero".into()),
                    Bin::Div => i.checked_div(j),
                    Bin::Mod => i.checked_rem(j),
                    Bin::Lt => return Ok(Value::bool(i < j)),
                    Bin::Le => return Ok(Value::bool(i <= j)),
                    Bin::Eq => return Ok(Value::bool(i == j)),
                    Bin::Ne => return Ok(Value::bool(i != j)),
                };
                return r.and_then(Value::try_int).ok_or_else(|| "integer overflow".to_string());
            }
            let f = |n: Num| match n {
                Num::I(i) => i as f64,
                Num::F(f) => f,
            };
            let (a, b) = (f(a), f(b));
            let r = match op {
                Bin::Add => a + b,
                Bin::Sub => a - b,
                Bin::Mul => a * b,
                Bin::Div => a / b,
                Bin::Mod => a % b,
                Bin::Lt => return Ok(Value::bool(a < b)),
                Bin::Le => return Ok(Value::bool(a <= b)),
                Bin::Eq => return Ok(Value::bool(a == b)),
                Bin::Ne => return Ok(Value::bool(a != b)),
            };
            return Ok(self.alloc(Obj::Float(r)));
        }
        if let (Some(a), Some(b)) = (self.str_of(x), self.str_of(y)) {
            let r = match op {
                Bin::Add => {
                    let s = format!("{a}{b}");
                    return Ok(self.alloc(Obj::Str(s)));
                }
                Bin::Lt => a < b,
                Bin::Le => a <= b,
                Bin::Eq => a == b,
                Bin::Ne => a != b,
                _ => return Err(format!("cannot apply {op} to strings")),
            };
            return Ok(Value::bool(r));
        }
        match op {
            Bin::Eq => Ok(Value::bool(x == y)),
            Bin::Ne => Ok(Value::bool(x != y)),
            _ => Err(format!(
                "cannot apply {op} to {} and {}",
                self.type_name(x),
                self.type_name(y)
            )),
        }
    }

    fn get_index(&mut self, arr: Value, idx: Value) -> VResult<Value> {
        let s = match arr.is_obj().then(|| self.heap.get(arr)) {
            Some(Obj::Array(items)) => return Ok(items[index_of(idx, items.len())?]),
            Some(Obj::Str(s)) => {
                let k = index_of(idx, s.len())?;
                s.get(k..k + 1).unwrap_or("?").to_string()
            }
            _ => return Err(format!("cannot index {}", self.type_name(arr))),
        };
        Ok(self.alloc(Obj::Str(s)))
    }

    /// Formats a value the way `print` and `str` show it.
    pub fn display(&self, v: Value, depth: u32) -> String {
        if v.is_int() {
            return v.as_int().to_string();
        }
        match v {
            Value::NIL => return "nil".into(),
            Value::TRUE => return "true".into(),
            Value::FALSE => return "false".into(),
            _ => {}
        }
        match self.heap.get(v) {
            Obj::Str(s) => s.clone(),
            Obj::Float(f) => fmt_float(*f),
            Obj::Array(items) => {
                if depth > 4 {
                    return "[...]".into();
                }
                let parts: Vec<String> = items.iter().map(|x| self.display(*x, depth + 1)).collect();
                format!("[{}]", parts.join(", "))
            }
            Obj::Closure { proto, .. } => format!("<fn {}>", self.protos[*proto as usize].name),
            Obj::Native(id) => format!("<native {}>", crate::stdlib::NATIVES[*id as usize]),
            Obj::Cell(_) => "<cell>".into(),
        }
    }
}

pub fn fmt_float(f: f64) -> String {
    let s = format!("{f}");
    if s.contains(['.', 'e', 'i', 'N']) {
        s
    } else {
        format!("{s}.0")
    }
}

fn index_of(idx: Value, len: usize) -> VResult<usize> {
    if !idx.is_int() {
        return Err("index must be an integer".into());
    }
    let i = idx.as_int();
    if i < 0 || i as usize >= len {
        return Err(format!("index {i} out of range for length {len}"));
    }
    Ok(i as usize)
}
