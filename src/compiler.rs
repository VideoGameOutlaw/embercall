//! Compiles the resolved AST into register bytecode.

use crate::bytecode::{Bin, Capture, Instr, Proto, Reg};
use crate::heap::{Heap, Obj};
use crate::parser::{BinOp, Expr, FuncDef, Program, Stmt, Target, VarId, VarInfo};
use crate::value::Value;
use std::collections::HashMap;

struct FnState {
    id: usize,
    code: Vec<Instr>,
    consts: Vec<Value>,
    next: u16,
    max: u16,
    locals: HashMap<VarId, Reg>,
    upvals: Vec<(VarId, Capture)>,
    breaks: Vec<Vec<usize>>,
}

pub struct Compiler<'a> {
    vars: &'a [VarInfo],
    heap: &'a mut Heap,
    globals: &'a mut Vec<String>,
    protos: Vec<Option<Proto>>,
    fs: Vec<FnState>,
    pending_caps: Vec<Capture>,
}

type CResult<T> = Result<T, String>;

/// Compiles a program. Returns the prototypes; index 0 is the top-level code.
/// `globals` holds global names (natives first) and is extended in place.
pub fn compile(prog: &Program, heap: &mut Heap, globals: &mut Vec<String>) -> CResult<Vec<Proto>> {
    let mut c = Compiler {
        vars: &prog.vars,
        heap,
        globals,
        protos: Vec::new(),
        fs: Vec::new(),
        pending_caps: Vec::new(),
    };
    c.function(&prog.main)?;
    Ok(c.protos.into_iter().map(|p| p.expect("proto")).collect())
}

impl Compiler<'_> {
    fn f(&mut self) -> &mut FnState {
        self.fs.last_mut().unwrap()
    }
    fn emit(&mut self, i: Instr) -> usize {
        let f = self.f();
        f.code.push(i);
        f.code.len() - 1
    }
    fn here(&mut self) -> u32 {
        self.f().code.len() as u32
    }
    fn patch(&mut self, at: usize, target: u32) {
        let code = &mut self.f().code;
        code[at] = match code[at] {
            Instr::Jmp(_) => Instr::Jmp(target),
            Instr::JmpIf(r, _) => Instr::JmpIf(r, target),
            Instr::JmpIfNot(r, _) => Instr::JmpIfNot(r, target),
            ref other => other.clone(),
        };
    }
    fn temp(&mut self) -> CResult<Reg> {
        let f = self.f();
        if f.next >= 250 {
            return Err(format!("function '{}' needs too many registers", f.id));
        }
        let r = f.next as Reg;
        f.next += 1;
        f.max = f.max.max(f.next);
        Ok(r)
    }
    fn konst(&mut self, v: Value) -> CResult<u16> {
        let f = self.f();
        if v.is_int() {
            if let Some(i) = f.consts.iter().position(|c| *c == v) {
                return Ok(i as u16);
            }
        }
        if f.consts.len() >= u16::MAX as usize {
            return Err("too many constants".into());
        }
        f.consts.push(v);
        Ok((f.consts.len() - 1) as u16)
    }
    fn global(&mut self, name: &str) -> u16 {
        if let Some(i) = self.globals.iter().position(|g| g == name) {
            return i as u16;
        }
        self.globals.push(name.to_string());
        (self.globals.len() - 1) as u16
    }

    fn function(&mut self, def: &FuncDef) -> CResult<u16> {
        let index = self.protos.len();
        self.protos.push(None);
        let mut st = FnState {
            id: def.id,
            code: vec![],
            consts: vec![],
            next: 0,
            max: 0,
            locals: HashMap::new(),
            upvals: vec![],
            breaks: vec![],
        };
        for (i, p) in def.params.iter().enumerate() {
            st.locals.insert(*p, i as Reg);
        }
        st.next = def.params.len() as u16;
        st.max = st.next;
        self.fs.push(st);
        for (i, p) in def.params.iter().enumerate() {
            if self.vars[*p].captured {
                self.emit(Instr::NewCell(i as Reg));
            }
        }
        self.block(&def.body)?;
        let t = self.temp()?;
        self.emit(Instr::LoadNil(t));
        self.emit(Instr::Ret(t));
        let st = self.fs.pop().unwrap();
        self.protos[index] = Some(Proto {
            name: def.name.clone(),
            nparams: def.params.len() as u8,
            nregs: st.max,
            code: st.code,
            consts: st.consts,
            nupvals: st.upvals.len() as u8,
        });
        let caps: Vec<Capture> = st.upvals.iter().map(|u| u.1).collect();
        self.pending_caps = caps;
        Ok(index as u16)
    }

    fn block(&mut self, stmts: &[Stmt]) -> CResult<()> {
        let saved = self.f().next;
        for s in stmts {
            self.stmt(s)?;
        }
        self.f().next = saved;
        Ok(())
    }

    fn stmt(&mut self, s: &Stmt) -> CResult<()> {
        let saved = self.f().next;
        match s {
            Stmt::Let(Target::Local(id), e) => {
                let r = self.temp()?;
                self.expr(e, r)?;
                self.f().locals.insert(*id, r);
                if self.vars[*id].captured {
                    self.emit(Instr::NewCell(r));
                }
                return Ok(());
            }
            Stmt::Let(t, e) | Stmt::Assign(t, e) => self.assign(t, e)?,
            Stmt::Expr(e) => {
                let r = self.temp()?;
                self.expr(e, r)?;
            }
            Stmt::If(c, a, b) => {
                let r = self.operand(c)?;
                let jf = self.emit(Instr::JmpIfNot(r, 0));
                self.f().next = saved;
                self.block(a)?;
                if b.is_empty() {
                    let end = self.here();
                    self.patch(jf, end);
                } else {
                    let je = self.emit(Instr::Jmp(0));
                    let els = self.here();
                    self.patch(jf, els);
                    self.block(b)?;
                    let end = self.here();
                    self.patch(je, end);
                }
            }
            Stmt::While(c, body) => {
                let top = self.here();
                let r = self.operand(c)?;
                let jf = self.emit(Instr::JmpIfNot(r, 0));
                self.f().next = saved;
                self.f().breaks.push(vec![]);
                self.block(body)?;
                self.emit(Instr::Jmp(top));
                let end = self.here();
                self.patch(jf, end);
                for b in self.f().breaks.pop().unwrap() {
                    self.patch(b, end);
                }
            }
            Stmt::For(var, lo, hi, body) => self.for_loop(*var, lo, hi, body)?,
            Stmt::Return(e) => {
                let r = match e {
                    Some(e) => self.operand(e)?,
                    None => {
                        let t = self.temp()?;
                        self.emit(Instr::LoadNil(t));
                        t
                    }
                };
                self.emit(Instr::Ret(r));
            }
            Stmt::Break => {
                let j = self.emit(Instr::Jmp(0));
                match self.f().breaks.last_mut() {
                    Some(b) => b.push(j),
                    None => return Err("break outside a loop".into()),
                }
            }
        }
        self.f().next = saved;
        Ok(())
    }

    fn for_loop(&mut self, var: VarId, lo: &Expr, hi: &Expr, body: &[Stmt]) -> CResult<()> {
        let c = self.temp()?;
        self.expr(lo, c)?;
        let lim = self.temp()?;
        self.expr(hi, lim)?;
        let one = self.temp()?;
        let k1 = self.konst(Value::int(1))?;
        let i = self.temp()?;
        let t = self.temp()?;
        let top = self.here();
        self.emit(Instr::Bin(Bin::Lt, t, c, lim));
        let jf = self.emit(Instr::JmpIfNot(t, 0));
        self.emit(Instr::Move(i, c));
        self.f().locals.insert(var, i);
        if self.vars[var].captured {
            self.emit(Instr::NewCell(i));
        }
        self.f().breaks.push(vec![]);
        self.block(body)?;
        self.emit(Instr::LoadK(one, k1));
        self.emit(Instr::Bin(Bin::Add, c, c, one));
        self.emit(Instr::Jmp(top));
        let end = self.here();
        self.patch(jf, end);
        for b in self.f().breaks.pop().unwrap() {
            self.patch(b, end);
        }
        Ok(())
    }

    fn assign(&mut self, t: &Target, e: &Expr) -> CResult<()> {
        match t {
            Target::Global(name) => {
                let g = self.global(name);
                let r = self.operand(e)?;
                self.emit(Instr::SetGlobal(g, r));
            }
            Target::Local(id) => match self.var_place(*id) {
                Place::Reg(reg) => {
                    let tmp = self.temp()?;
                    self.expr(e, tmp)?;
                    self.emit(Instr::Move(reg, tmp));
                }
                Place::Cell(reg) => {
                    let r = self.operand(e)?;
                    self.emit(Instr::SetCell(reg, r));
                }
                Place::Up(u) => {
                    let r = self.operand(e)?;
                    self.emit(Instr::SetUpval(u, r));
                }
            },
            Target::Index(a, i) => {
                let ra = self.operand(a)?;
                let ri = self.operand(i)?;
                let rv = self.operand(e)?;
                self.emit(Instr::SetIndex(ra, ri, rv));
            }
        }
        Ok(())
    }

    fn var_place(&mut self, id: VarId) -> Place {
        let depth = self.fs.len() - 1;
        if self.vars[id].func == self.fs[depth].id {
            let r = self.fs[depth].locals[&id];
            return if self.vars[id].captured {
                Place::Cell(r)
            } else {
                Place::Reg(r)
            };
        }
        Place::Up(self.upval(depth, id))
    }

    fn upval(&mut self, depth: usize, id: VarId) -> u8 {
        if let Some(i) = self.fs[depth].upvals.iter().position(|u| u.0 == id) {
            return i as u8;
        }
        let cap = if self.vars[id].func == self.fs[depth - 1].id {
            Capture::Local(self.fs[depth - 1].locals[&id])
        } else {
            Capture::Upval(self.upval(depth - 1, id))
        };
        self.fs[depth].upvals.push((id, cap));
        (self.fs[depth].upvals.len() - 1) as u8
    }

    /// Evaluates an expression into some register: a plain local's own
    /// register when possible, otherwise a fresh temporary.
    fn operand(&mut self, e: &Expr) -> CResult<Reg> {
        if let Expr::Local(id) = e {
            if let Place::Reg(r) = self.var_place(*id) {
                return Ok(r);
            }
        }
        let t = self.temp()?;
        self.expr(e, t)?;
        Ok(t)
    }

    fn expr(&mut self, e: &Expr, dst: Reg) -> CResult<()> {
        let saved = self.f().next;
        match e {
            Expr::Int(n) => {
                let k = self.konst(Value::int(*n))?;
                self.emit(Instr::LoadK(dst, k));
            }
            Expr::Float(x) => {
                let v = self.heap.alloc_permanent(Obj::Float(*x));
                let k = self.konst(v)?;
                self.emit(Instr::LoadK(dst, k));
            }
            Expr::Str(s) => {
                let v = self.heap.alloc_permanent(Obj::Str(s.clone()));
                let k = self.konst(v)?;
                self.emit(Instr::LoadK(dst, k));
            }
            Expr::Bool(b) => {
                self.emit(Instr::LoadBool(dst, *b));
            }
            Expr::Nil => {
                self.emit(Instr::LoadNil(dst));
            }
            Expr::Local(id) => match self.var_place(*id) {
                Place::Reg(r) => {
                    if r != dst {
                        self.emit(Instr::Move(dst, r));
                    }
                }
                Place::Cell(r) => {
                    self.emit(Instr::GetCell(dst, r));
                }
                Place::Up(u) => {
                    self.emit(Instr::GetUpval(dst, u));
                }
            },
            Expr::Global(name) => {
                let g = self.global(name);
                self.emit(Instr::GetGlobal(dst, g));
            }
            Expr::Binary(op, l, r) => {
                let a = self.operand(l)?;
                let b = self.operand(r)?;
                let i = match op {
                    BinOp::Add => Instr::Bin(Bin::Add, dst, a, b),
                    BinOp::Sub => Instr::Bin(Bin::Sub, dst, a, b),
                    BinOp::Mul => Instr::Bin(Bin::Mul, dst, a, b),
                    BinOp::Div => Instr::Bin(Bin::Div, dst, a, b),
                    BinOp::Mod => Instr::Bin(Bin::Mod, dst, a, b),
                    BinOp::Lt => Instr::Bin(Bin::Lt, dst, a, b),
                    BinOp::Le => Instr::Bin(Bin::Le, dst, a, b),
                    BinOp::Gt => Instr::Bin(Bin::Lt, dst, b, a),
                    BinOp::Ge => Instr::Bin(Bin::Le, dst, b, a),
                    BinOp::Eq => Instr::Bin(Bin::Eq, dst, a, b),
                    BinOp::Ne => Instr::Bin(Bin::Ne, dst, a, b),
                };
                self.emit(i);
            }
            Expr::And(l, r) | Expr::Or(l, r) => {
                let t = self.temp()?;
                self.expr(l, t)?;
                let j = if matches!(e, Expr::And(..)) {
                    self.emit(Instr::JmpIfNot(t, 0))
                } else {
                    self.emit(Instr::JmpIf(t, 0))
                };
                self.expr(r, t)?;
                let end = self.here();
                self.patch(j, end);
                self.emit(Instr::Move(dst, t));
            }
            Expr::Neg(x) => {
                let a = self.operand(x)?;
                self.emit(Instr::Neg(dst, a));
            }
            Expr::Not(x) => {
                let a = self.operand(x)?;
                self.emit(Instr::Not(dst, a));
            }
            Expr::Call(callee, args) => {
                if args.len() > 32 {
                    return Err("too many arguments".into());
                }
                let base = self.temp()?;
                self.expr(callee, base)?;
                for a in args {
                    let r = self.temp()?;
                    self.expr(a, r)?;
                }
                self.emit(Instr::Call(base, args.len() as u8));
                if base != dst {
                    self.emit(Instr::Move(dst, base));
                }
            }
            Expr::Index(a, i) => {
                let ra = self.operand(a)?;
                let ri = self.operand(i)?;
                self.emit(Instr::GetIndex(dst, ra, ri));
            }
            Expr::Array(items) => {
                if items.len() > 200 {
                    return Err("array literal too long".into());
                }
                let start = self.f().next as Reg;
                for it in items {
                    let r = self.temp()?;
                    self.expr(it, r)?;
                }
                self.emit(Instr::NewArray(dst, start, items.len() as u8));
            }
            Expr::Func(def) => {
                let p = self.function(def)?;
                let caps = std::mem::take(&mut self.pending_caps);
                self.emit(Instr::Closure(dst, p, caps));
            }
        }
        self.f().next = saved;
        Ok(())
    }
}

enum Place {
    Reg(Reg),
    Cell(Reg),
    Up(u8),
}
