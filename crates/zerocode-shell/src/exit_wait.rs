//! Whether this thread stands as a window waiting to leave — and a test's way
//! to stand it so (t-223890).
//!
//! A window that waits to leave opens no turn: its mail pass and its hook's
//! shelf ask [`crate::exit_runtime::watching`], and that asks here first. A
//! test of them cannot arm a wait in the way out itself — the suite runs its
//! tests in parallel inside one process, and every other test's mail would
//! stop with it — so it stands its own thread, as a stood clock does
//! ([`crate::standing_clock`]). The seam has a file of its own because
//! `exit_runtime.rs` is read whole by the source contracts up to its test
//! module, and keeps no test item above it.

/// Whether a test stood this thread as waiting. A shipped window never does.
pub(crate) fn here() -> bool {
    #[cfg(test)]
    if HERE.with(std::cell::Cell::get) {
        return true;
    }
    false
}

#[cfg(test)]
thread_local! {
    static HERE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
}

/// This thread waits to leave until this is dropped.
#[cfg(test)]
pub(crate) struct Waiting(());

#[cfg(test)]
pub(crate) fn wait_here() -> Waiting {
    HERE.with(|held| held.set(true));
    Waiting(())
}

#[cfg(test)]
impl Drop for Waiting {
    fn drop(&mut self) {
        HERE.with(|held| held.set(false));
    }
}
