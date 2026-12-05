//! IR optimisation: constant folding, redundant-guard elimination, unreachable-code
//! removal and dead-code elimination, run to a fixed point.

use super::ir::{Func, Ins, V};
use crate::value::Value;
use std::collections::{HashMap, HashSet};

pub fn optimize(f: &mut Func) {
    loop {
        let before = f.ins.len();
        let changed = fold(f);
        remove_unreachable(f);
        dce(f);
        if !changed && f.ins.len() == before {
            break;
        }
    }
}

fn small(bits: u64) -> Option<i64> {
    let v = Value(bits);
    v.is_int().then(|| v.as_int())
}

/// Folds operations whose inputs are known constants. Returns true when
/// anything changed.
fn fold(f: &mut Func) -> bool {
    let mut k: HashMap<V, u64> = HashMap::new();
    let mut ints: HashSet<V> = HashSet::new();
    let mut changed = false;
    for ins in f.ins.iter_mut() {
        let kind = std::mem::discriminant(&*ins);
        let is_add = kind == std::mem::discriminant(&Ins::Add(0, 0, 0, 0));
        let is_sub = kind == std::mem::discriminant(&Ins::Sub(0, 0, 0, 0));
        let new = match ins {
            Ins::Const(v, b) => {
                k.insert(*v, *b);
                None
            }
            Ins::GuardInt(v, e) => match k.get(v) {
                Some(b) if Value(*b).is_int() => Some(Ins::Label(u32::MAX)),
                Some(_) => Some(Ins::Deopt(*e)),
                // Values are block-local, so an earlier guard or integer
                // definition in instruction order dominates this guard.
                None if ints.contains(v) => Some(Ins::Label(u32::MAX)),
                None => {
                    ints.insert(*v);
                    None
                }
            },
            Ins::Add(d, a, b, _) | Ins::Sub(d, a, b, _) | Ins::Mul(d, a, b, _) => {
                ints.insert(*d);
                match (k.get(a).and_then(|x| small(*x)), k.get(b).and_then(|x| small(*x))) {
                    (Some(x), Some(y)) => {
                        let r = if is_add {
                            x.checked_add(y)
                        } else if is_sub {
                            x.checked_sub(y)
                        } else {
                            x.checked_mul(y)
                        };
                        r.and_then(Value::try_int).map(|v| Ins::Const(*d, v.0))
                    }
                    _ => None,
                }
            }
            Ins::Cmp(d, cc, a, b) => match (k.get(a).and_then(|x| small(*x)), k.get(b).and_then(|x| small(*x))) {
                (Some(x), Some(y)) => Some(Ins::Const(*d, Value::bool(cc.eval(x, y)).0)),
                _ => None,
            },
            Ins::Branch(cc, a, b, t) => match (k.get(a).and_then(|x| small(*x)), k.get(b).and_then(|x| small(*x))) {
                (Some(x), Some(y)) => Some(if cc.eval(x, y) {
                    Ins::Jump(*t)
                } else {
                    Ins::Label(u32::MAX)
                }),
                _ => None,
            },
            Ins::BrTruthy(v, when, t) => k.get(v).map(|b| {
                if Value(*b).truthy() == *when {
                    Ins::Jump(*t)
                } else {
                    Ins::Label(u32::MAX)
                }
            }),
            _ => None,
        };
        if let Some(n) = new {
            if let Ins::Const(v, b) = n {
                k.insert(v, b);
            }
            *ins = n;
            changed = true;
        }
    }
    // `Label(u32::MAX)` marks a deleted instruction.
    f.ins.retain(|i| *i != Ins::Label(u32::MAX));
    changed
}

/// Drops instructions after an unconditional transfer up to the next label,
/// and labels nothing jumps to (except entries and fallthrough targets).
fn remove_unreachable(f: &mut Func) {
    let mut out = Vec::with_capacity(f.ins.len());
    let mut dead = false;
    for ins in f.ins.drain(..) {
        if let Ins::Label(_) = ins {
            dead = false;
        }
        if dead {
            continue;
        }
        dead = matches!(ins, Ins::Jump(_) | Ins::Ret(_) | Ins::Deopt(_));
        out.push(ins);
    }
    f.ins = out;
}

/// Removes definitions nobody reads. Loads, constants and comparisons are
/// pure; arithmetic is kept because its overflow check is observable.
fn dce(f: &mut Func) {
    loop {
        let mut used: HashSet<V> = HashSet::new();
        let mut live_exits: HashSet<usize> = HashSet::new();
        for ins in &f.ins {
            used.extend(ins.uses());
            if let Some(e) = ins.exit() {
                live_exits.insert(e);
            }
        }
        for e in live_exits {
            used.extend(f.exits[e].stores.iter().map(|s| s.1));
        }
        let before = f.ins.len();
        f.ins.retain(|i| match i {
            Ins::Const(v, _) | Ins::Load(v, _) | Ins::Cmp(v, ..) => used.contains(v),
            _ => true,
        });
        if f.ins.len() == before {
            break;
        }
    }
}
