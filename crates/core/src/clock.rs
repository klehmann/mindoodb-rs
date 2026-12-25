//! The time that entries are dated with. Tests set it, so that they need not wait.
use std::cell::Cell;

thread_local! { static FIXED: Cell<Option<i64>> = const { Cell::new(None) } }

pub(crate) fn now() -> i64 {
    FIXED.get().unwrap_or_else(crate::now_ms)
}
pub(crate) fn fixed() -> Option<i64> {
    FIXED.get()
}
/// Stops the clock at `at` for this thread, or lets it run again.
#[doc(hidden)]
pub fn fix(at: Option<i64>) {
    FIXED.set(at);
}
