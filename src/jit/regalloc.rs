//! Linear-scan register allocation (Poletto and Sarkar).
//!
//! Every IR value is block-local, so its live interval is simply
//! `[definition, last use]` in instruction order, where a side exit that
//! stores the value counts as a use at the guard. Intervals that span a
//! runtime call (`Exec`) may only take callee-saved registers. When no
//! register is free the interval that ends last is spilled to a stack slot.

use super::ir::{Func, Ins, V};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Loc {
    /// Index into the target's allocatable register list.
    Reg(u8),
    /// Spill slot number.
    Spill(u16),
    /// Value never used (dead definition kept for its side effect).
    None,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Interval {
    pub v: V,
    pub start: usize,
    pub end: usize,
    pub crosses_call: bool,
}

#[derive(Clone, Debug)]
pub struct Allocation {
    pub locs: Vec<Loc>,
    pub intervals: Vec<Interval>,
    pub nspill: u16,
}

pub fn intervals(f: &Func) -> Vec<Interval> {
    let n = f.nvals as usize;
    let mut start = vec![usize::MAX; n];
    let mut end = vec![0usize; n];
    for (i, ins) in f.ins.iter().enumerate() {
        if let Some(d) = ins.def() {
            start[d as usize] = i;
            end[d as usize] = end[d as usize].max(i);
        }
        let mut uses = ins.uses();
        if let Some(e) = ins.exit() {
            uses.extend(f.exits[e].stores.iter().map(|s| s.1));
        }
        for u in uses {
            end[u as usize] = end[u as usize].max(i);
        }
    }
    let calls: Vec<usize> = f
        .ins
        .iter()
        .enumerate()
        .filter(|(_, i)| matches!(i, Ins::Exec(_)))
        .map(|(i, _)| i)
        .collect();
    let mut out: Vec<Interval> = (0..n)
        .filter(|&v| start[v] != usize::MAX)
        .map(|v| Interval {
            v: v as V,
            start: start[v],
            end: end[v],
            crosses_call: calls.iter().any(|&c| c > start[v] && c < end[v]),
        })
        .collect();
    out.sort_by_key(|i| (i.start, i.v));
    out
}

/// Allocates registers. `callee_saved[r]` says whether register index `r`
/// survives runtime calls.
pub fn allocate(f: &Func, callee_saved: &[bool]) -> Allocation {
    let ivs = intervals(f);
    let mut locs = vec![Loc::None; f.nvals as usize];
    let mut free: Vec<bool> = vec![true; callee_saved.len()];
    let mut active: Vec<(usize, V, u8)> = Vec::new();
    let mut free_spills: Vec<u16> = Vec::new();
    let mut nspill = 0u16;
    let mut spill_end: Vec<(usize, u16)> = Vec::new();
    for iv in &ivs {
        // An instruction reads its operands before writing its result, so a
        // register whose interval ends here can hold the new definition.
        active.retain(|&(end, _, r)| {
            if end <= iv.start {
                free[r as usize] = true;
                false
            } else {
                true
            }
        });
        spill_end.retain(|&(end, s)| {
            if end <= iv.start {
                free_spills.push(s);
                false
            } else {
                true
            }
        });
        let ok = |r: usize| free[r] && (!iv.crosses_call || callee_saved[r]);
        // Prefer caller-saved registers for short intervals to keep
        // callee-saved ones for values that live across calls.
        let pick = (0..free.len())
            .filter(|&r| ok(r) && !callee_saved[r])
            .chain((0..free.len()).filter(|&r| ok(r) && callee_saved[r]))
            .next();
        // A freed slot is only free from now on, so it may hold the current
        // interval (`reuse`) but not a victim that started earlier.
        let mut spill = |end: usize, reuse: bool| {
            let s = if reuse { free_spills.pop() } else { None }.unwrap_or_else(|| {
                nspill += 1;
                nspill - 1
            });
            spill_end.push((end, s));
            Loc::Spill(s)
        };
        match pick {
            Some(r) => {
                free[r] = false;
                active.push((iv.end, iv.v, r as u8));
                locs[iv.v as usize] = Loc::Reg(r as u8);
            }
            None => {
                // Spill whichever eligible active interval ends last, if it
                // outlives the current one; otherwise spill the current one.
                let victim = active
                    .iter()
                    .enumerate()
                    .filter(|(_, a)| !iv.crosses_call || callee_saved[a.2 as usize])
                    .max_by_key(|(_, a)| a.0)
                    .map(|(i, a)| (i, *a));
                match victim {
                    Some((i, (end, v, r))) if end > iv.end => {
                        locs[v as usize] = spill(end, false);
                        active.remove(i);
                        active.push((iv.end, iv.v, r));
                        locs[iv.v as usize] = Loc::Reg(r);
                    }
                    _ => locs[iv.v as usize] = spill(iv.end, true),
                }
            }
        }
    }
    Allocation {
        locs,
        intervals: ivs,
        nspill,
    }
}

/// Checks an allocation: two values whose intervals overlap never share a
/// register or spill slot, and a value live across a runtime call is never
/// in a caller-saved register. Linear: intervals are sorted by start, so it
/// is enough to remember the latest end seen for each location.
pub fn verify(alloc: &Allocation, callee_saved: &[bool]) -> Result<(), String> {
    let mut reg_end: Vec<Option<(usize, V)>> = vec![None; callee_saved.len()];
    let mut spill_end: Vec<Option<(usize, V)>> = vec![None; alloc.nspill as usize];
    for iv in &alloc.intervals {
        let slot = match alloc.locs[iv.v as usize] {
            Loc::Reg(r) => {
                if iv.crosses_call && !callee_saved[r as usize] {
                    return Err(format!("v{} lives across a call in caller-saved register {r}", iv.v));
                }
                &mut reg_end[r as usize]
            }
            Loc::Spill(k) => &mut spill_end[k as usize],
            Loc::None => continue,
        };
        if let Some((end, other)) = *slot {
            if end > iv.start {
                return Err(format!(
                    "v{other} (live until {end}) and v{} (from {}) share {:?}",
                    iv.v, iv.start, alloc.locs[iv.v as usize]
                ));
            }
        }
        if slot.is_none_or(|(end, _)| end < iv.end) {
            *slot = Some((iv.end, iv.v));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::jit::ir::{Exit, Func, Ins};

    fn func(ins: Vec<Ins>, nvals: u32) -> Func {
        Func {
            ins,
            exits: vec![Exit { pc: 0, stores: vec![] }],
            nvals,
            entries: vec![],
        }
    }

    #[test]
    fn reuses_registers_after_intervals_end() {
        let f = func(
            vec![
                Ins::Const(0, 5),
                Ins::Const(1, 9),
                Ins::Add(2, 0, 1, 0),
                Ins::Const(3, 13),
                Ins::Add(4, 2, 3, 0),
                Ins::Ret(4),
            ],
            5,
        );
        let a = allocate(&f, &[false, false]);
        assert_eq!(a.nspill, 0);
        assert_eq!(a.locs[0], Loc::Reg(0));
        assert_eq!(a.locs[1], Loc::Reg(1));
        // v0 and v1 die at the first add; v2 reuses one of their registers.
        assert!(matches!(a.locs[2], Loc::Reg(_)));
        assert_ne!(a.locs[3], a.locs[2]);
    }

    #[test]
    fn spills_when_pressure_exceeds_registers_and_respects_calls() {
        let f = func(
            vec![
                Ins::Const(0, 1),
                Ins::Const(1, 5),
                Ins::Const(2, 9),
                Ins::Exec(3),
                Ins::Add(3, 0, 1, 0),
                Ins::Add(4, 3, 2, 0),
                Ins::Ret(4),
            ],
            5,
        );
        let a = allocate(&f, &[false, true]);
        let ivs = intervals(&f);
        assert!(ivs.iter().all(|i| i.v > 2 || i.crosses_call));
        // Only one callee-saved register exists, so two of v0..v2 spill.
        let spilled = (0..3).filter(|v| matches!(a.locs[*v], Loc::Spill(_))).count();
        assert_eq!(spilled, 2);
        assert_eq!(a.nspill, 2);
        for v in 0..3 {
            assert_ne!(a.locs[v], Loc::Reg(0), "caller-saved register across a call");
        }
    }

    #[test]
    fn random_pressure_never_shares_a_location() {
        // Random straight-line code: constants defined in order, each read by
        // stores at random later points, sometimes across a runtime call.
        let mut rng = crate::fuzz::Rng::new(7);
        for _ in 0..3000 {
            let n = 4 + rng.below(20) as u32;
            let mut ins = Vec::new();
            let mut pending: Vec<(usize, u32)> = Vec::new();
            for v in 0..n {
                ins.push(Ins::Const(v, 1));
                let gap = 1 + rng.below(12) as usize;
                pending.push((ins.len() + gap, v));
                if rng.below(9) == 0 {
                    ins.push(Ins::Exec(0));
                }
                pending.sort();
                while pending.first().is_some_and(|p| p.0 <= ins.len()) {
                    let (_, u) = pending.remove(0);
                    ins.push(Ins::Store(0, u));
                }
            }
            for (_, u) in pending {
                ins.push(Ins::Store(0, u));
            }
            let f = func(ins, n);
            for saved in [&[false, false, true][..], &[false, true, true, true], &[true, false]] {
                let a = allocate(&f, saved);
                if let Err(e) = verify(&a, saved) {
                    panic!("{e}\n{f}");
                }
            }
        }
    }
}
