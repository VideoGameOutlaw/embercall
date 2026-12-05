//! Planted bugs for the mutation check in `scripts/planted-bugs.sh`.
//!
//! Building with `EMBERCALL_PLANT=<name>` compiles one deliberate bug into
//! the JIT. A normal build has no planted bug; `active` is then a constant
//! `false` and the optimiser removes every check.

const PLANTED: Option<&str> = option_env!("EMBERCALL_PLANT");

/// Names: `add-overflow`, `deopt-stale`, `a64-unscaled`, `rex-b`, `gc-root`.
pub fn active(name: &str) -> bool {
    matches!(PLANTED, Some(p) if p == name)
}
