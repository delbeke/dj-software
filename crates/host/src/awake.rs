//! The screen and the computer stay on while a deck plays. A hand on the
//! controller is no input to Windows, so its idle timer runs through a set.

/// Kept on one thread: Windows ties the request to the thread that made it.
#[derive(Default)]
pub(crate) struct Awake {
    held: bool,
}

impl Awake {
    pub(crate) fn follow(&mut self, playing: bool) {
        if playing != self.held {
            self.held = playing;
            hold(playing);
        }
    }
}

#[cfg(windows)]
fn hold(on: bool) {
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED, ES_SYSTEM_REQUIRED,
    };
    let both = ES_DISPLAY_REQUIRED | ES_SYSTEM_REQUIRED;
    // SAFETY: takes flags alone. A refusal changes nothing.
    unsafe {
        if on {
            SetThreadExecutionState(ES_CONTINUOUS | both);
        } else {
            SetThreadExecutionState(ES_CONTINUOUS);
            // Starts the idle timer again, so the screen does not go dark the
            // moment the music stops.
            SetThreadExecutionState(both);
        }
    }
}

#[cfg(not(windows))]
fn hold(_on: bool) {}

#[cfg(all(test, windows))]
mod tests {
    use super::*;
    use windows_sys::Win32::System::Power::{
        SetThreadExecutionState, ES_CONTINUOUS, ES_DISPLAY_REQUIRED,
    };

    #[test]
    fn the_screen_is_held_on_only_while_a_deck_plays() {
        // SAFETY: flags alone. It answers with what the thread asked before.
        let before = || unsafe { SetThreadExecutionState(ES_CONTINUOUS) };
        let mut awake = Awake::default();
        awake.follow(true);
        assert_ne!(before() & ES_DISPLAY_REQUIRED, 0);
        awake.follow(false);
        assert_eq!(before() & ES_DISPLAY_REQUIRED, 0);
    }
}
