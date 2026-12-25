//! One deck in an engine of its own, heard at full level. Commands take the
//! path they take in the app, and the rest is read from the deck directly. The
//! tests of `dj-host` and `dj-controllers` use this file too.

use std::ops::{Deref, DerefMut};

use dj_engine::{Command, Engine};

pub struct Deck(Engine);

impl Deck {
    pub fn new() -> Self {
        let mut engine = Engine::with_decks(1, 48_000);
        engine.deck_mut(0).unwrap().set_key_lock(false);
        Self(engine)
    }

    pub fn apply(&mut self, command: Command) {
        self.0.apply(0, command);
    }

    pub fn process(&mut self, output: &mut [[f32; 2]], output_rate: u32) {
        self.0.set_output_rate(output_rate);
        self.0.process(output);
    }
}

impl Deref for Deck {
    type Target = dj_engine::Deck;

    fn deref(&self) -> &Self::Target {
        self.0.deck(0).unwrap()
    }
}

impl DerefMut for Deck {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.0.deck_mut(0).unwrap()
    }
}
