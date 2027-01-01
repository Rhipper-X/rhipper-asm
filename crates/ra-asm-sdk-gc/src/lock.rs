//! The guard the console puts around what it changes: a lock that spins. The console has no
//! kernel to wait in, and a holder never keeps the lock across a wait for anything but a device.
//!
//! An interrupt handler must not take a lock the code it interrupted may hold; the one call of
//! the console meant for a handler, its count of vertical blanks, takes none.

use core::cell::UnsafeCell;
use core::sync::atomic::{AtomicBool, Ordering};

/// A value only one caller at a time can reach.
#[derive(Debug)]
pub struct Lock<T> {
    held: AtomicBool,
    value: UnsafeCell<T>,
}

// SAFETY: `with` lets one caller at a time reach the value, so sharing the lock only ever moves
// the value's use from thread to thread.
unsafe impl<T: Send> Sync for Lock<T> {}

/// Gives the lock back when the holder is done, also when it panics.
struct Held<'a>(&'a AtomicBool);

impl Drop for Held<'_> {
    fn drop(&mut self) {
        self.0.store(false, Ordering::Release);
    }
}

impl<T> Lock<T> {
    /// The lock around `value`, free.
    pub const fn new(value: T) -> Self {
        Self { held: AtomicBool::new(false), value: UnsafeCell::new(value) }
    }

    /// Waits for the lock, runs `f` on the value and gives the lock back.
    pub fn with<R>(&self, f: impl FnOnce(&mut T) -> R) -> R {
        while self.held.swap(true, Ordering::Acquire) {
            core::hint::spin_loop();
        }
        let _held = Held(&self.held);
        // SAFETY: the flag was clear and is now set, so no other caller is past the loop above.
        f(unsafe { &mut *self.value.get() })
    }

    /// The value, when the lock is no longer shared.
    pub fn into_inner(self) -> T {
        self.value.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_lock_gives_the_value_to_one_caller_at_a_time() {
        let lock = Lock::new(0_u32);
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..1000 {
                        lock.with(|value| *value += 1);
                    }
                });
            }
        });
        assert_eq!(lock.with(|value| *value), 4000);
        assert_eq!(lock.into_inner(), 4000);
    }
}
