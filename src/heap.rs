//! Object heap with a non-moving mark-sweep collector.
//!
//! Objects live in an index-addressed slot table; a heap reference is the slot
//! index shifted left by two. Collection is precise: the VM hands the collector
//! every root (the value stack, globals, constants and the return register).
//! In stress mode the collector runs before every allocation and freed slots
//! are never reused, so a missing root turns into a deterministic
//! "dangling reference" panic instead of silent corruption.

use crate::value::Value;

#[derive(Debug, Clone)]
pub enum Obj {
    Str(String),
    Float(f64),
    Array(Vec<Value>),
    Closure { proto: u32, up: Vec<Value> },
    Cell(Value),
    Native(u8),
}

enum Slot {
    Live { obj: Obj, mark: bool, permanent: bool },
    Freed,
}

pub struct Heap {
    slots: Vec<Slot>,
    free: Vec<u32>,
    pub stress: bool,
    since_gc: usize,
    threshold: usize,
    pub collections: u64,
}

impl Default for Heap {
    fn default() -> Self {
        Self::new()
    }
}

impl Heap {
    pub fn new() -> Heap {
        Heap {
            slots: vec![Slot::Freed],
            free: Vec::new(),
            stress: false,
            since_gc: 0,
            threshold: 4096,
            collections: 0,
        }
    }

    /// True when the next allocation should collect first.
    pub fn wants_gc(&self) -> bool {
        self.stress || self.since_gc >= self.threshold
    }

    pub fn insert(&mut self, obj: Obj) -> Value {
        self.since_gc += 1;
        let slot = Slot::Live {
            obj,
            mark: false,
            permanent: false,
        };
        if !self.stress {
            if let Some(i) = self.free.pop() {
                self.slots[i as usize] = slot;
                return Value::obj(i);
            }
        }
        self.slots.push(slot);
        Value::obj((self.slots.len() - 1) as u32)
    }

    /// Allocates an object that is never collected (compile-time constants).
    pub fn alloc_permanent(&mut self, obj: Obj) -> Value {
        self.slots.push(Slot::Live {
            obj,
            mark: false,
            permanent: true,
        });
        Value::obj((self.slots.len() - 1) as u32)
    }

    pub fn get(&self, v: Value) -> &Obj {
        match self.slots.get(v.obj_index() as usize) {
            Some(Slot::Live { obj, .. }) => obj,
            _ => panic!("dangling reference to freed object #{}", v.obj_index()),
        }
    }

    pub fn get_mut(&mut self, v: Value) -> &mut Obj {
        match self.slots.get_mut(v.obj_index() as usize) {
            Some(Slot::Live { obj, .. }) => obj,
            _ => panic!("dangling reference to freed object #{}", v.obj_index()),
        }
    }

    pub fn live_count(&self) -> usize {
        self.slots.iter().filter(|s| matches!(s, Slot::Live { .. })).count()
    }

    /// Marks everything reachable from `roots` and frees the rest.
    pub fn collect(&mut self, roots: &mut dyn Iterator<Item = Value>) {
        self.collections += 1;
        let mut work: Vec<Value> = roots.filter(|v| v.is_obj()).collect();
        for (i, s) in self.slots.iter().enumerate() {
            if let Slot::Live { permanent: true, .. } = s {
                work.push(Value::obj(i as u32));
            }
        }
        while let Some(v) = work.pop() {
            let slot = match self.slots.get_mut(v.obj_index() as usize) {
                Some(s) => s,
                None => continue,
            };
            let Slot::Live { obj, mark, .. } = slot else {
                panic!(
                    "dangling reference to freed object #{} found while marking",
                    v.obj_index()
                );
            };
            if *mark {
                continue;
            }
            *mark = true;
            match obj {
                Obj::Array(items) => work.extend(items.iter().filter(|x| x.is_obj())),
                Obj::Closure { up, .. } => work.extend(up.iter().filter(|x| x.is_obj())),
                Obj::Cell(x) if x.is_obj() => work.push(*x),
                _ => {}
            }
        }
        let mut live = 0;
        for (i, s) in self.slots.iter_mut().enumerate().skip(1) {
            match s {
                Slot::Live { mark, .. } if *mark => {
                    *mark = false;
                    live += 1;
                }
                Slot::Live { .. } => {
                    *s = Slot::Freed;
                    self.free.push(i as u32);
                }
                Slot::Freed => {}
            }
        }
        self.since_gc = 0;
        self.threshold = (live * 2).max(4096);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn collects_unreachable_and_keeps_reachable() {
        let mut h = Heap::new();
        let s = h.insert(Obj::Str("kept".into()));
        let arr = h.insert(Obj::Array(vec![s, Value::int(1)]));
        let garbage = h.insert(Obj::Float(1.5));
        let cell = h.insert(Obj::Cell(garbage));
        assert_eq!(h.live_count(), 4);
        h.collect(&mut [arr].into_iter());
        assert_eq!(h.live_count(), 2);
        assert!(matches!(h.get(s), Obj::Str(x) if x == "kept"));
        let _ = cell;
    }

    #[test]
    #[should_panic(expected = "dangling reference")]
    fn freed_objects_are_detected() {
        let mut h = Heap::new();
        h.stress = true;
        let s = h.insert(Obj::Str("gone".into()));
        h.collect(&mut std::iter::empty());
        let _ = h.get(s);
    }
}
