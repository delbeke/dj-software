//! Closing the host's window, signing out, and shutting down.
//!
//! Windows ends the program as soon as its handler answers, so the handler of
//! `ctrlc`, which answers at once, leaves no time to store the cues. This one
//! waits until they are stored. Windows itself waits about five seconds.

use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;

/// Everything is stored, and the program may go.
static STORED: AtomicBool = AtomicBool::new(false);

pub(crate) fn stored() {
    STORED.store(true, Ordering::Release);
}

/// Raise `stop` when the window closes. Call this after `ctrlc` has its
/// handler: Windows asks the newest one first, and Ctrl+C goes on to the other.
#[cfg(windows)]
pub(crate) fn watch(stop: Arc<AtomicBool>) {
    use std::sync::OnceLock;
    use std::time::{Duration, Instant};
    use windows_sys::core::BOOL;
    use windows_sys::Win32::System::Console::{
        SetConsoleCtrlHandler, CTRL_CLOSE_EVENT, CTRL_LOGOFF_EVENT, CTRL_SHUTDOWN_EVENT,
    };

    static STOP: OnceLock<Arc<AtomicBool>> = OnceLock::new();
    const PATIENCE: Duration = Duration::from_millis(4_700);

    unsafe extern "system" fn closing(event: u32) -> BOOL {
        if !matches!(event, CTRL_CLOSE_EVENT | CTRL_LOGOFF_EVENT | CTRL_SHUTDOWN_EVENT) {
            return 0;
        }
        if let Some(stop) = STOP.get() {
            stop.store(true, Ordering::Release);
        }
        let started = Instant::now();
        while !STORED.load(Ordering::Acquire) && started.elapsed() < PATIENCE {
            std::thread::sleep(Duration::from_millis(5));
        }
        1
    }

    if STOP.set(stop).is_ok() {
        // SAFETY: the handler is a plain function that lives as long as the program.
        unsafe { SetConsoleCtrlHandler(Some(closing), 1) };
    }
}

#[cfg(not(windows))]
pub(crate) fn watch(_stop: Arc<AtomicBool>) {}
