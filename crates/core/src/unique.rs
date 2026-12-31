use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

/// An identity used once in this process, shared by all kinds of window IDs,
/// revisions and requests. Only copies of the same identity compare equal.
#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct Unique(u64);

impl Unique {
    #[must_use]
    pub fn fresh() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// Its number, to name it to someone outside this process. Another process counts from
/// the start again, so what is to outlast this one says which process it is of.
impl fmt::Display for Unique {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.0.fmt(f)
    }
}
