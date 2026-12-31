use std::cell::UnsafeCell;
use std::ops::{Deref, DerefMut};
use std::sync::atomic::{AtomicBool, Ordering};

/// Lends its value to one caller at a time. Nobody ever waits, so the audio thread may ask.
pub(super) struct Exclusive<T> {
    is_lent: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `try_borrow` hands the value to one thread at a time, and `T` may move between them.
unsafe impl<T: Send> Sync for Exclusive<T> {}

impl<T> Exclusive<T> {
    pub(super) fn new(value: T) -> Self {
        Self {
            is_lent: AtomicBool::new(false),
            value: UnsafeCell::new(value),
        }
    }

    pub(super) fn try_borrow(&self) -> Option<Lent<'_, T>> {
        let was_lent = self.is_lent.swap(true, Ordering::Acquire);
        (!was_lent).then_some(Lent(self))
    }
}

/// Gives the value back when it's dropped.
pub(super) struct Lent<'a, T>(&'a Exclusive<T>);

impl<T> Deref for Lent<'_, T> {
    type Target = T;

    fn deref(&self) -> &T {
        // SAFETY: `is_lent` stays set while we live, so nobody else has the value.
        unsafe { &*self.0.value.get() }
    }
}

impl<T> DerefMut for Lent<'_, T> {
    fn deref_mut(&mut self) -> &mut T {
        // SAFETY: `is_lent` stays set while we live, so nobody else has the value.
        unsafe { &mut *self.0.value.get() }
    }
}

impl<T> Drop for Lent<'_, T> {
    fn drop(&mut self) {
        self.0.is_lent.store(false, Ordering::Release);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_value_is_lent_once_until_it_comes_back() {
        let exclusive = Exclusive::new(1);
        let mut lent = exclusive.try_borrow().unwrap();
        assert!(exclusive.try_borrow().is_none());

        *lent = 2;
        drop(lent);
        assert_eq!(*exclusive.try_borrow().unwrap(), 2);
    }
}
