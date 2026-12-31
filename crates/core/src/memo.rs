use std::ops::Deref;
use std::sync::Arc;

use crate::Unique;

/// A value with a fresh revision on every mutable borrow. Do not keep a value
/// that can change through a shared reference here. A memo would miss it.
pub struct Kept<T> {
    value: T,
    revision: Unique,
}

impl<T: Default> Default for Kept<T> {
    fn default() -> Self {
        Self::new(T::default())
    }
}

impl<T> Kept<T> {
    pub fn new(value: T) -> Self {
        Self {
            value,
            revision: Unique::fresh(),
        }
    }

    pub fn get(&self) -> &T {
        &self.value
    }

    /// Another one after each [`Self::change`].
    pub fn revision(&self) -> Unique {
        self.revision
    }

    pub fn change(&mut self) -> &mut T {
        self.revision = Unique::fresh();
        &mut self.value
    }
}

/// A large value that others hold too, compared by when it was changed. Whoever holds one
/// from before keeps that as it was. So changing it copies it while someone does.
#[derive(Debug, Default)]
pub struct Shared<T> {
    value: Arc<T>,
    revision: Revision,
}

/// Another one for each value that was made, also by `Default`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Revision(Unique);

impl Default for Revision {
    fn default() -> Self {
        Self(Unique::fresh())
    }
}

impl<T> Shared<T> {
    pub fn new(value: T) -> Self {
        Self {
            value: Arc::new(value),
            revision: Revision::default(),
        }
    }

    /// Another one after each [`Self::change`].
    pub fn revision(&self) -> Unique {
        self.revision.0
    }
}

impl<T: Clone> Shared<T> {
    pub fn change(&mut self) -> &mut T {
        self.revision = Revision::default();
        Arc::make_mut(&mut self.value)
    }
}

impl<T> Clone for Shared<T> {
    fn clone(&self) -> Self {
        Self {
            value: self.value.clone(),
            revision: self.revision,
        }
    }
}

impl<T> PartialEq for Shared<T> {
    fn eq(&self, other: &Self) -> bool {
        self.revision == other.revision
    }
}

impl<T> Eq for Shared<T> {}

impl<T> Deref for Shared<T> {
    type Target = T;

    fn deref(&self) -> &T {
        &self.value
    }
}

// Only these inputs tie every mutable borrow to a fresh revision.
mod sealed {
    pub trait Sealed {}

    impl<T> Sealed for super::Kept<T> {}
    impl<A: super::Inputs, B: super::Inputs> Sealed for (A, B) {}
}

/// The inputs of a [`Memo`], either one [`Kept`] or a pair of inputs.
/// Nest pairs to track more than two values.
pub trait Inputs: sealed::Sealed + 'static {
    type Refs<'a>;
    type Revisions: PartialEq;

    fn revisions(refs: &Self::Refs<'_>) -> Self::Revisions;
}

impl<T: 'static> Inputs for Kept<T> {
    type Refs<'a> = &'a Self;
    type Revisions = Unique;

    fn revisions(refs: &&Self) -> Unique {
        refs.revision
    }
}

impl<A: Inputs, B: Inputs> Inputs for (A, B) {
    type Refs<'a> = (A::Refs<'a>, B::Refs<'a>);
    type Revisions = (A::Revisions, B::Revisions);

    fn revisions(refs: &Self::Refs<'_>) -> Self::Revisions {
        (A::revisions(&refs.0), B::revisions(&refs.1))
    }
}

/// Caches one result until an input changes. The function is fixed at
/// construction and cannot capture anything outside its inputs.
///
/// ```compile_fail,E0308
/// use tern_core::{Kept, Memo};
///
/// let offset = 1;
/// let sum = Memo::<Kept<i32>, i32>::new(|value| *value.get() + offset);
/// ```
pub struct Memo<I: Inputs, V> {
    work_out: for<'a> fn(I::Refs<'a>) -> V,
    last: Option<(I::Revisions, V)>,
}

impl<I: Inputs, V> Memo<I, V> {
    pub fn new(work_out: for<'a> fn(I::Refs<'a>) -> V) -> Self {
        Self {
            work_out,
            last: None,
        }
    }

    pub fn of(&mut self, inputs: I::Refs<'_>) -> &V {
        let now = I::revisions(&inputs);
        if self.last.as_ref().is_some_and(|(at, _)| *at != now) {
            self.last = None;
        }
        let (_, value) = self
            .last
            .get_or_insert_with(|| (now, (self.work_out)(inputs)));
        value
    }

    /// What [`Self::of`] worked out from `inputs` as they are, for whoever may only
    /// read. `None` where it was not asked since one of them changed: a result of
    /// before is never lent.
    pub fn known(&self, inputs: I::Refs<'_>) -> Option<&V> {
        let now = I::revisions(&inputs);
        let (_, value) = self.last.as_ref().filter(|(at, _)| *at == now)?;
        Some(value)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn revisions_are_fresh_across_values_and_changes() {
        let mut a = Kept::new(0);
        let b = Kept::<u8>::default();
        let first = a.revision;
        assert_ne!(first, b.revision);
        *a.change() = 0;
        assert_ne!(a.revision, first);
        assert_ne!(a.revision, b.revision);
    }

    #[test]
    fn a_shared_value_is_another_once_changed_and_whoever_holds_the_last_keeps_it() {
        let mut list = Shared::new(vec![1]);
        let held = list.clone();
        assert_eq!(held, list);
        list.change().push(2);
        assert_ne!(held, list);
        assert_eq!((held.as_slice(), list.as_slice()), (&[1][..], &[1, 2][..]));
        assert_ne!(Shared::new(1), Shared::new(1), "two that were made are two");
    }

    #[test]
    fn memo_reuses_its_result_until_either_input_changes_or_is_replaced() {
        let mut a = Kept::new(1);
        let mut b = Kept::new(2);
        // A fresh identity distinguishes two computations of the same sum.
        let mut sum =
            Memo::<(Kept<i32>, Kept<i32>), _>::new(|(a, b)| (a.get() + b.get(), Unique::fresh()));
        let first = *sum.of((&a, &b));
        assert_eq!(first.0, 3);
        assert_eq!(*sum.of((&a, &b)), first);
        *a.change() += 1;
        let second = *sum.of((&a, &b));
        assert_eq!(second.0, 4);
        assert_eq!(*sum.of((&a, &b)), second);
        *b.change() += 2;
        let third = *sum.of((&a, &b));
        assert_eq!(third.0, 6);
        assert_eq!(*sum.of((&a, &b)), third);
        b = Kept::new(4);
        assert_ne!(sum.of((&a, &b)).1, third.1);
    }

    #[test]
    fn a_memo_lends_only_what_it_worked_out_from_the_inputs_as_they_are() {
        let mut a = Kept::new(1);
        let mut double = Memo::<Kept<i32>, i32>::new(|a| a.get() * 2);
        assert_eq!(double.known(&a), None);
        double.of(&a);
        assert_eq!(double.known(&a), Some(&2));
        *a.change() = 2;
        assert_eq!(double.known(&a), None);
        assert_eq!(double.of(&a), &4);
        assert_eq!(double.known(&Kept::new(2)), None);
    }
}
