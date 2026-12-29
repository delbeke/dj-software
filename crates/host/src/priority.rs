//! Which threads go first when the computer is busy.
//!
//! cpal 0.15.3 asks Windows to raise the audio thread, but passes a thread id
//! where a handle belongs and drops the error, so the thread stays at normal
//! priority. Measured in December 2026. The callback asks for it here, once,
//! in the first buffer of a stream.

/// Raises the thread of one stream in its first buffer.
#[derive(Default)]
pub(crate) struct Raised(bool);

impl Raised {
    pub(crate) fn once(&mut self) {
        if !std::mem::replace(&mut self.0, true) {
            audio();
        }
    }
}

/// The calling thread fills the sound card's buffers. One system call that
/// takes no lock and no memory of ours.
fn audio() {
    #[cfg(windows)]
    set(windows_sys::Win32::System::Threading::THREAD_PRIORITY_TIME_CRITICAL);
}

/// The calling thread does work nobody waits for.
pub(crate) fn background() {
    #[cfg(windows)]
    set(windows_sys::Win32::System::Threading::THREAD_PRIORITY_LOWEST);
}

#[cfg(windows)]
fn set(priority: i32) {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, SetThreadPriority};
    // SAFETY: the pseudo handle is always the calling thread. A refusal leaves
    // the priority as it was.
    unsafe { SetThreadPriority(GetCurrentThread(), priority) };
}

#[cfg(all(test, windows))]
mod tests {
    use windows_sys::Win32::System::Threading::{GetCurrentThread, GetThreadPriority};

    fn after(ask: fn()) -> i32 {
        std::thread::spawn(move || {
            ask();
            // SAFETY: reads the calling thread.
            unsafe { GetThreadPriority(GetCurrentThread()) }
        })
        .join()
        .unwrap()
    }

    #[test]
    fn the_audio_thread_goes_first_and_the_analyser_last() {
        assert_eq!(after(super::audio), 15);
        assert_eq!(after(|| {}), 0);
        assert_eq!(after(super::background), -2);
    }
}
