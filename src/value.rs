//! Tagged 64-bit values.
//!
//! The low two bits of a word are the tag:
//! - `01`: a 62-bit signed small integer stored as `(n << 2) | 1`.
//! - `10`: a special constant (`nil` = 2, `false` = 6, `true` = 14).
//! - `00`: a heap reference; the object index is stored as `index << 2`.
//!
//! Integers never overflow silently: an arithmetic result outside the 62-bit
//! range raises a runtime error. Floats are boxed heap objects.

/// Smallest integer that fits the 62-bit tag.
pub const INT_MIN: i64 = -(1 << 61);
/// Largest integer that fits the 62-bit tag.
pub const INT_MAX: i64 = (1 << 61) - 1;

pub const NIL_BITS: u64 = 2;
pub const FALSE_BITS: u64 = 6;
pub const TRUE_BITS: u64 = 14;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
#[repr(transparent)]
pub struct Value(pub u64);

impl Value {
    pub const NIL: Value = Value(NIL_BITS);
    pub const FALSE: Value = Value(FALSE_BITS);
    pub const TRUE: Value = Value(TRUE_BITS);

    /// Builds an integer value; the caller guarantees the range.
    pub fn int(n: i64) -> Value {
        debug_assert!((INT_MIN..=INT_MAX).contains(&n));
        Value(((n << 2) | 1) as u64)
    }

    /// Builds an integer value or returns `None` when it does not fit.
    pub fn try_int(n: i64) -> Option<Value> {
        if (INT_MIN..=INT_MAX).contains(&n) {
            Some(Value::int(n))
        } else {
            None
        }
    }

    pub fn bool(b: bool) -> Value {
        if b {
            Value::TRUE
        } else {
            Value::FALSE
        }
    }

    pub fn obj(index: u32) -> Value {
        Value((index as u64) << 2)
    }

    pub fn is_int(self) -> bool {
        self.0 & 3 == 1
    }

    pub fn as_int(self) -> i64 {
        (self.0 as i64) >> 2
    }

    pub fn is_obj(self) -> bool {
        self.0 & 3 == 0
    }

    pub fn obj_index(self) -> u32 {
        (self.0 >> 2) as u32
    }

    /// `nil` and `false` are falsy; everything else is truthy.
    pub fn truthy(self) -> bool {
        self.0 | 4 != FALSE_BITS
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tagging_round_trips_edge_integers() {
        for n in [0, 1, -1, INT_MIN, INT_MAX, 12345, -98765] {
            let v = Value::int(n);
            assert!(v.is_int());
            assert_eq!(v.as_int(), n);
        }
        assert_eq!(Value::try_int(INT_MAX + 1), None);
        assert_eq!(Value::try_int(INT_MIN - 1), None);
        assert_eq!(Value::int(3).0, 13);
    }

    #[test]
    fn truthiness() {
        assert!(!Value::NIL.truthy());
        assert!(!Value::FALSE.truthy());
        assert!(Value::TRUE.truthy());
        assert!(Value::int(0).truthy());
        assert!(Value::obj(7).truthy());
    }
}
