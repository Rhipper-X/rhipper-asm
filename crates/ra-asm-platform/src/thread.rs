//! Which of a run's threads the system lets go first.

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetCurrentThread() -> isize;
    fn SetThreadPriority(thread: isize, priority: i32) -> i32;
}

/// This thread makes the frame someone waits for: it goes before what compiles beside it.
pub fn ahead() {
    priority(1);
}

/// This thread works for later.
pub fn behind() {
    priority(-1);
}

#[cfg(windows)]
fn priority(level: i32) {
    // SAFETY: the handle is this thread's own, which needs no closing. A priority that is not
    // given is no harm.
    unsafe { SetThreadPriority(GetCurrentThread(), level) };
}

#[cfg(not(windows))]
fn priority(_: i32) {}
