//! Pratt parser with scope resolution folded in.
//!
//! Every `let`, parameter and loop variable gets a numeric id. Identifier
//! references resolve to the innermost declaration; a reference from a nested
//! function marks the declaration as captured so the compiler can box it in a
//! heap cell. Names that never resolve are globals.

use crate::lexer::{lex, Tok, Token};
use std::rc::Rc;

pub type VarId = usize;

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum BinOp {
    Add,
    Sub,
    Mul,
    Div,
    Mod,
    Lt,
    Le,
    Gt,
    Ge,
    Eq,
    Ne,
}

#[derive(Debug)]
pub enum Expr {
    Int(i64),
    Float(f64),
    Str(String),
    Bool(bool),
    Nil,
    Local(VarId),
    Global(String),
    Binary(BinOp, Box<Expr>, Box<Expr>),
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Neg(Box<Expr>),
    Not(Box<Expr>),
    Call(Box<Expr>, Vec<Expr>),
    Index(Box<Expr>, Box<Expr>),
    Array(Vec<Expr>),
    Func(Rc<FuncDef>),
}

#[derive(Debug)]
pub enum Target {
    Local(VarId),
    Global(String),
    Index(Expr, Expr),
}

#[derive(Debug)]
pub enum Stmt {
    Let(Target, Expr),
    Assign(Target, Expr),
    Expr(Expr),
    If(Expr, Vec<Stmt>, Vec<Stmt>),
    While(Expr, Vec<Stmt>),
    For(VarId, Expr, Expr, Vec<Stmt>),
    Return(Option<Expr>),
    Break,
}

#[derive(Debug)]
pub struct FuncDef {
    pub name: String,
    pub id: usize,
    pub params: Vec<VarId>,
    pub body: Vec<Stmt>,
}

#[derive(Debug, Clone)]
pub struct VarInfo {
    pub name: String,
    pub func: usize,
    pub captured: bool,
}

pub struct Program {
    pub main: Rc<FuncDef>,
    pub vars: Vec<VarInfo>,
}

struct Parser {
    toks: Vec<Token>,
    pos: usize,
    vars: Vec<VarInfo>,
    scopes: Vec<Vec<VarId>>,
    funcs: Vec<usize>,
    next_func: usize,
    /// Current syntax-tree depth, bounded so that parsing, compiling and
    /// dropping a tree never overflow the native stack.
    depth: usize,
}

/// Deepest syntax tree accepted (nested expressions, blocks and chains).
pub const MAX_NESTING: usize = 1000;

type PResult<T> = Result<T, String>;

pub fn parse(src: &str) -> PResult<Program> {
    let toks = lex(src)?;
    let mut p = Parser {
        toks,
        pos: 0,
        vars: Vec::new(),
        scopes: vec![],
        funcs: vec![0],
        next_func: 1,
        depth: 0,
    };
    let mut body = Vec::new();
    while p.peek() != &Tok::Eof {
        body.push(p.stmt()?);
    }
    let main = Rc::new(FuncDef {
        name: "main".into(),
        id: 0,
        params: vec![],
        body,
    });
    Ok(Program { main, vars: p.vars })
}

impl Parser {
    fn peek(&self) -> &Tok {
        &self.toks[self.pos].tok
    }
    fn line(&self) -> u32 {
        self.toks[self.pos].line
    }
    fn next(&mut self) -> Tok {
        let t = self.toks[self.pos].tok.clone();
        if self.pos + 1 < self.toks.len() {
            self.pos += 1;
        }
        t
    }
    fn err<T>(&self, msg: &str) -> PResult<T> {
        Err(format!("line {}: {msg}", self.line()))
    }
    fn eat_op(&mut self, op: &str) -> bool {
        if matches!(self.peek(), Tok::Op(o) if *o == op) {
            self.next();
            true
        } else {
            false
        }
    }
    fn expect_op(&mut self, op: &str) -> PResult<()> {
        if self.eat_op(op) {
            Ok(())
        } else {
            self.err(&format!("expected '{op}', found {:?}", self.peek()))
        }
    }
    fn eat_kw(&mut self, kw: &str) -> bool {
        if matches!(self.peek(), Tok::Kw(k) if *k == kw) {
            self.next();
            true
        } else {
            false
        }
    }
    fn ident(&mut self) -> PResult<String> {
        match self.next() {
            Tok::Ident(s) => Ok(s),
            t => self.err(&format!("expected a name, found {t:?}")),
        }
    }

    fn is_top_level(&self) -> bool {
        self.funcs.len() == 1 && self.scopes.is_empty()
    }

    fn declare(&mut self, name: String) -> VarId {
        let id = self.vars.len();
        let func = *self.funcs.last().unwrap();
        self.vars.push(VarInfo {
            name,
            func,
            captured: false,
        });
        self.scopes.last_mut().expect("declare outside a scope").push(id);
        id
    }

    fn resolve(&mut self, name: &str) -> Expr {
        let current = *self.funcs.last().unwrap();
        for scope in self.scopes.iter().rev() {
            for &id in scope.iter().rev() {
                if self.vars[id].name == name {
                    if self.vars[id].func != current {
                        self.vars[id].captured = true;
                    }
                    return Expr::Local(id);
                }
            }
        }
        Expr::Global(name.to_string())
    }

    fn block(&mut self) -> PResult<Vec<Stmt>> {
        self.nest(1)?;
        self.depth += 1;
        let r = self.block_inner();
        self.depth -= 1;
        r
    }

    fn block_inner(&mut self) -> PResult<Vec<Stmt>> {
        self.expect_op("{")?;
        self.scopes.push(Vec::new());
        let mut out = Vec::new();
        while !self.eat_op("}") {
            if self.peek() == &Tok::Eof {
                return self.err("unexpected end of file in block");
            }
            out.push(self.stmt()?);
        }
        self.scopes.pop();
        Ok(out)
    }

    fn stmt(&mut self) -> PResult<Stmt> {
        if self.eat_kw("let") {
            let name = self.ident()?;
            self.expect_op("=")?;
            let e = self.expr(0)?;
            self.expect_op(";")?;
            let target = if self.is_top_level() {
                Target::Global(name)
            } else {
                Target::Local(self.declare(name))
            };
            return Ok(Stmt::Let(target, e));
        }
        if matches!(self.peek(), Tok::Kw("fn")) && matches!(self.toks[self.pos + 1].tok, Tok::Ident(_)) {
            self.next();
            let name = self.ident()?;
            let target = if self.is_top_level() {
                Target::Global(name.clone())
            } else {
                Target::Local(self.declare(name.clone()))
            };
            let f = self.func_rest(name)?;
            return Ok(Stmt::Let(target, Expr::Func(f)));
        }
        if self.eat_kw("if") {
            return self.if_rest();
        }
        if self.eat_kw("while") {
            let c = self.expr(0)?;
            let body = self.block()?;
            return Ok(Stmt::While(c, body));
        }
        if self.eat_kw("for") {
            let name = self.ident()?;
            if !self.eat_kw("in") {
                return self.err("expected 'in'");
            }
            let lo = self.expr(0)?;
            self.expect_op("..")?;
            let hi = self.expr(0)?;
            self.scopes.push(Vec::new());
            let var = self.declare(name);
            let body = self.block()?;
            self.scopes.pop();
            return Ok(Stmt::For(var, lo, hi, body));
        }
        if self.eat_kw("return") {
            if self.eat_op(";") {
                return Ok(Stmt::Return(None));
            }
            let e = self.expr(0)?;
            self.expect_op(";")?;
            return Ok(Stmt::Return(Some(e)));
        }
        if self.eat_kw("break") {
            self.expect_op(";")?;
            return Ok(Stmt::Break);
        }
        let e = self.expr(0)?;
        if self.eat_op("=") {
            let target = match e {
                Expr::Local(id) => Target::Local(id),
                Expr::Global(n) => Target::Global(n),
                Expr::Index(a, i) => Target::Index(*a, *i),
                _ => return self.err("cannot assign to this expression"),
            };
            let v = self.expr(0)?;
            self.expect_op(";")?;
            return Ok(Stmt::Assign(target, v));
        }
        self.expect_op(";")?;
        Ok(Stmt::Expr(e))
    }

    fn if_rest(&mut self) -> PResult<Stmt> {
        let c = self.expr(0)?;
        let then = self.block()?;
        let els = if self.eat_kw("else") {
            if self.eat_kw("if") {
                self.nest(1)?;
                self.depth += 1;
                let r = self.if_rest();
                self.depth -= 1;
                vec![r?]
            } else {
                self.block()?
            }
        } else {
            vec![]
        };
        Ok(Stmt::If(c, then, els))
    }

    fn func_rest(&mut self, name: String) -> PResult<Rc<FuncDef>> {
        let id = self.next_func;
        self.next_func += 1;
        self.funcs.push(id);
        let saved_scopes = self.scopes.len();
        self.scopes.push(Vec::new());
        self.expect_op("(")?;
        let mut params = Vec::new();
        if !self.eat_op(")") {
            loop {
                let p = self.ident()?;
                params.push(self.declare(p));
                if self.eat_op(")") {
                    break;
                }
                self.expect_op(",")?;
            }
        }
        if params.len() > 32 {
            return self.err("too many parameters");
        }
        let body = self.block()?;
        self.scopes.truncate(saved_scopes);
        self.funcs.pop();
        Ok(Rc::new(FuncDef { name, id, params, body }))
    }

    /// Enters one more level of nesting (`extra` counts chain links that
    /// deepen the tree without recursion).
    fn nest(&mut self, extra: usize) -> PResult<()> {
        if self.depth + extra > MAX_NESTING {
            return self.err("program nested too deeply");
        }
        Ok(())
    }

    fn expr(&mut self, min_prec: u8) -> PResult<Expr> {
        self.nest(1)?;
        self.depth += 1;
        let r = self.expr_inner(min_prec);
        self.depth -= 1;
        r
    }

    fn expr_inner(&mut self, min_prec: u8) -> PResult<Expr> {
        let mut lhs = self.prefix()?;
        let mut links = 0;
        loop {
            let (prec, op) = match self.peek() {
                Tok::Kw("or") => (1, None),
                Tok::Kw("and") => (2, None),
                Tok::Op(o) => match *o {
                    "==" => (3, Some(BinOp::Eq)),
                    "!=" => (3, Some(BinOp::Ne)),
                    "<" => (4, Some(BinOp::Lt)),
                    "<=" => (4, Some(BinOp::Le)),
                    ">" => (4, Some(BinOp::Gt)),
                    ">=" => (4, Some(BinOp::Ge)),
                    "+" => (5, Some(BinOp::Add)),
                    "-" => (5, Some(BinOp::Sub)),
                    "*" => (6, Some(BinOp::Mul)),
                    "/" => (6, Some(BinOp::Div)),
                    "%" => (6, Some(BinOp::Mod)),
                    _ => break,
                },
                _ => break,
            };
            if prec <= min_prec {
                break;
            }
            links += 1;
            self.nest(links)?;
            let t = self.next();
            let rhs = self.expr(prec)?;
            lhs = match (op, t) {
                (Some(op), _) => Expr::Binary(op, Box::new(lhs), Box::new(rhs)),
                (None, Tok::Kw("or")) => Expr::Or(Box::new(lhs), Box::new(rhs)),
                _ => Expr::And(Box::new(lhs), Box::new(rhs)),
            };
        }
        Ok(lhs)
    }

    fn prefix(&mut self) -> PResult<Expr> {
        let mut e = match self.next() {
            Tok::Int(n) => {
                if n > crate::value::INT_MAX {
                    return self.err("integer literal does not fit 62 bits");
                }
                Expr::Int(n)
            }
            Tok::Float(f) => Expr::Float(f),
            Tok::Str(s) => Expr::Str(s),
            Tok::Kw("true") => Expr::Bool(true),
            Tok::Kw("false") => Expr::Bool(false),
            Tok::Kw("nil") => Expr::Nil,
            Tok::Kw("fn") => Expr::Func(self.func_rest("<anon>".into())?),
            Tok::Ident(name) => self.resolve(&name),
            Tok::Op("(") => {
                let e = self.expr(0)?;
                self.expect_op(")")?;
                e
            }
            Tok::Op("-") => {
                if let Tok::Int(n) = *self.peek() {
                    if n == -crate::value::INT_MIN {
                        self.next();
                        return Ok(Expr::Int(crate::value::INT_MIN));
                    }
                }
                Expr::Neg(Box::new(self.expr(7)?))
            }
            Tok::Op("!") => Expr::Not(Box::new(self.expr(7)?)),
            Tok::Op("[") => {
                let mut items = Vec::new();
                if !self.eat_op("]") {
                    loop {
                        items.push(self.expr(0)?);
                        if self.eat_op("]") {
                            break;
                        }
                        self.expect_op(",")?;
                    }
                }
                Expr::Array(items)
            }
            t => return self.err(&format!("unexpected token {t:?}")),
        };
        let mut links = 0;
        loop {
            links += 1;
            self.nest(links)?;
            if self.eat_op("(") {
                let mut args = Vec::new();
                if !self.eat_op(")") {
                    loop {
                        args.push(self.expr(0)?);
                        if self.eat_op(")") {
                            break;
                        }
                        self.expect_op(",")?;
                    }
                }
                e = Expr::Call(Box::new(e), args);
            } else if self.eat_op("[") {
                let i = self.expr(0)?;
                self.expect_op("]")?;
                e = Expr::Index(Box::new(e), Box::new(i));
            } else {
                break;
            }
        }
        Ok(e)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn precedence_and_resolution() {
        let p = parse("let g = 1; fn f(a) { let b = a + 2 * 3; return fn() { return b; }; }").unwrap();
        assert_eq!(p.main.body.len(), 2);
        let b = p.vars.iter().find(|v| v.name == "b").unwrap();
        assert!(b.captured);
        let a = p.vars.iter().find(|v| v.name == "a").unwrap();
        assert!(!a.captured);
        if let Stmt::Let(Target::Global(n), Expr::Int(1)) = &p.main.body[0] {
            assert_eq!(n, "g");
        } else {
            panic!("expected a global let");
        }
    }

    #[test]
    fn reports_errors_with_lines() {
        let e = parse("let x = 1;\nlet = 2;").err().unwrap();
        assert!(e.starts_with("line 2:"), "{e}");
    }

    #[test]
    fn deep_nesting_is_a_clean_error() {
        let n = 200_000;
        let cases = [
            format!("print({}1{});", "(".repeat(n), ")".repeat(n)),
            format!("print({}1);", "-".repeat(n)),
            format!("print(1{});", "+1".repeat(n)),
            format!("print(f{});", "()".repeat(n)),
            format!("{}{}", "if true { ".repeat(n), "}".repeat(n)),
            format!("if true {{}}{} print(1);", " else if true {}".repeat(n)),
        ];
        for src in cases {
            let e = parse(&src).err().expect("rejected");
            assert!(e.contains("nested too deeply"), "{e}");
        }
        let ok = format!("print({}1{});", "(".repeat(900), ")".repeat(900));
        assert!(parse(&ok).is_ok());
    }
}
