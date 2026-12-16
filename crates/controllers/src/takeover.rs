//! A physical fader must not jump the mix when it is nowhere near the engine.
//!
//! The write is dropped until the hardware crosses the engine value, or comes
//! within 3/128 of it. A single message that travels at least half the throw
//! is a fast sweep and is taken immediately.

const CLOSE: f64 = 3.0 / 128.0;

#[derive(Debug, Clone, Copy, Default)]
pub struct Takeover {
    previous: Option<f64>,
    caught: bool,
}

impl Takeover {
    /// The engine went somewhere the fader did not send it. The fader has to
    /// catch it again, however soon its next move comes.
    pub fn release(&mut self) {
        self.caught = false;
    }

    /// The engine takes the position as it is, so the fader has caught it.
    pub fn take(&mut self, hardware: f64) {
        self.previous = Some(hardware);
        self.caught = true;
    }

    /// `hardware` and `engine` are both on the same 0..1 scale.
    ///
    /// Once the fader has caught the engine, later moves are taken. A fader
    /// that sits still while the engine jumps away has to catch it again.
    pub fn accept(&mut self, hardware: f64, engine: f64) -> bool {
        let previous = self.previous;
        self.previous = Some(hardware);
        let moved = previous.is_some_and(|previous| previous != hardware);
        let close = (hardware - engine).abs() <= CLOSE;
        if self.caught && !moved && !close {
            self.caught = false;
        }
        if self.caught {
            return true;
        }
        let swept = previous.is_some_and(|previous| (hardware - previous).abs() >= 0.5);
        let through = previous.is_some_and(|previous| {
            (previous - engine) * (hardware - engine) <= 0.0 && previous != hardware
        });
        self.caught = close || swept || through;
        self.caught
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_distant_fader_waits_until_it_crosses() {
        let mut takeover = Takeover::default();
        assert!(!takeover.accept(0.0, 0.5));
        assert!(!takeover.accept(0.2, 0.5));
        assert!(takeover.accept(0.55, 0.5));
        assert!(takeover.accept(0.7, 0.5));
    }

    #[test]
    fn a_sitting_fader_lets_go_when_the_engine_moves() {
        let mut takeover = Takeover::default();
        assert!(takeover.accept(0.5, 0.5));
        assert!(!takeover.accept(0.5, 0.0));
    }

    #[test]
    fn a_fast_sweep_is_taken() {
        let mut takeover = Takeover::default();
        assert!(!takeover.accept(0.0, 0.5));
        assert!(takeover.accept(0.9, 0.5));
    }
}
