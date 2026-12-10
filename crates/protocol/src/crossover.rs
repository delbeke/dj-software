//! The low/mid and mid/high splits, in hertz.
//!
//! One pair. The deck EQ cuts these bands, and the coloured waveform measures
//! the same bands, so a colour on screen is the band the knob turns down.
//! The waveform does not measure them yet. The pair is a decade apart.

/// Below this is the low band. Between this and [`HIGH_HZ`] is the mid band.
pub const LOW_HZ: f32 = 250.0;

/// Above this is the high band.
pub const HIGH_HZ: f32 = 2_500.0;

const _: () = assert!(LOW_HZ > 20.0 && LOW_HZ < HIGH_HZ && HIGH_HZ < 20_000.0);
