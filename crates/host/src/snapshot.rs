//! What the decks and the mixer look like after one buffer.
//!
//! The callback takes one of these at the end of each buffer and publishes it
//! whole, in a [`crate::latest::Latest`]. The screen, the controller, and the
//! write-back to the catalogue all read this one, so they agree on the moment.

use std::time::Instant;

use dj_engine::{
    BeatGrid, ColorFx, CueSlot, Deck, Engine, EqBand, FxTarget, Pad, Quantize, SyncMode, HOT_CUES,
    MEMORY_CUES,
};
use dj_protocol::FxState;

pub const DECKS: usize = 2;

#[derive(Debug, Clone, Copy)]
pub struct Snapshot {
    /// False until the callback has rendered a buffer. The cues are not
    /// written back before that.
    pub rendered: bool,
    /// When the callback asked for this buffer. The time it takes to render
    /// varies, so the end of the buffer would make the position look uneven.
    pub at: Instant,
    /// Absent for a deck the engine does not have.
    pub decks: [Option<DeckShot>; DECKS],
    /// Counts the files that went onto a deck.
    pub revision: u64,
    /// The deck that leads the mix, once one has played.
    pub master: Option<u8>,
    pub sync: SyncMode,
    pub quantize: Quantize,
    pub crossfader: f64,
    pub crossfader_on: bool,
    pub master_cue: bool,
    pub cue_mix: f64,
    pub auto_gain_on: bool,
    /// How far the limiter turned the main output down, as a gain.
    pub limiting: f64,
    pub color_fx: ColorFx,
    pub color_fx_on: bool,
    pub fx: FxState,
}

#[derive(Debug, Clone, Copy)]
pub struct DeckShot {
    /// The catalogue's track on this deck.
    pub track: Option<i64>,
    /// How often this deck was given a track.
    pub installs: u64,
    /// Whether the auto gain comes from the track, not from a guess.
    pub measured: bool,
    /// Absent until a file is on the deck. Its first decoded chunk is enough,
    /// while the duration can stay 0 until the decode finishes.
    pub sample_rate: Option<u32>,
    pub position: f64,
    pub duration: f64,
    /// Source frames per second, 0 while the deck is paused.
    pub speed: f64,
    pub playing: bool,
    /// The deck waits on its main cue, or CUE is held there and plays.
    pub at_main_cue: bool,
    /// The deck waits to start on the master's next cue.
    pub armed: bool,
    pub headphone_cue: bool,
    pub tempo: f64,
    pub tempo_moves: u64,
    pub gliding: bool,
    pub key_lock: bool,
    pub gain: f64,
    pub trim: f64,
    pub auto_gain: f64,
    pub level: f64,
    /// Low, mid, high.
    pub eq: [f64; 3],
    pub filter: f64,
    /// The grid under the playhead.
    pub grid: Option<BeatGrid>,
    /// The tempo of the track changes, and `grid` with it.
    pub flexible: bool,
    /// Length of the active loop in beats. Absent without a loop or a grid.
    pub loop_beats: Option<f64>,
    pub loop_region: Option<(f64, f64)>,
    pub loop_in: Option<f64>,
    pub slip: Option<f64>,
    pub firing_cue: Option<f64>,
    pub cues: DeckCues,
}

/// Main cue, the eight hot cues, the memory-cue list, and the latched loop.
///
/// The loop is the one to keep: during a roll it is the loop that was on
/// before the hold, and a roll that started clear has none.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct DeckCues {
    pub main: Option<f64>,
    pub hot: [Option<Pad>; HOT_CUES],
    pub memory: [Option<f64>; MEMORY_CUES],
    /// Inclusive start and exclusive end, in source frames.
    pub loop_region: Option<(f64, f64)>,
}

impl Snapshot {
    /// The engine as it is now. No allocation.
    pub fn of(engine: &Engine) -> Self {
        let target = engine.fx_target();
        Self {
            rendered: true,
            at: Instant::now(),
            decks: std::array::from_fn(|index| DeckShot::of(engine, index)),
            revision: 0,
            master: engine.master().and_then(|deck| u8::try_from(deck).ok()),
            sync: engine.sync_mode(),
            quantize: engine.deck(0).map(Deck::quantize).unwrap_or_default(),
            crossfader: engine.crossfader().into(),
            crossfader_on: engine.crossfader_on(),
            master_cue: engine.master_cue(),
            cue_mix: engine.cue_mix().into(),
            auto_gain_on: engine.auto_gain_on(),
            limiting: engine.limiting().into(),
            color_fx: engine.color_fx(),
            color_fx_on: engine.color_fx_on(),
            fx: FxState {
                on: engine.fx(),
                depth: engine.fx_depth().into(),
                beats: engine.fx_beats(),
                deck: match target {
                    FxTarget::Deck(deck) => Some(deck),
                    FxTarget::Master => None,
                },
            },
        }
    }

    /// The engine before its first buffer.
    pub fn before(engine: &Engine) -> Self {
        Self {
            rendered: false,
            ..Self::of(engine)
        }
    }

    pub fn deck(&self, index: usize) -> Option<&DeckShot> {
        self.decks.get(index)?.as_ref()
    }

    /// The cues of `deck` to write back, once a buffer has been rendered.
    pub fn cues(&self, deck: usize) -> Option<DeckCues> {
        self.deck(deck).filter(|_| self.rendered).map(|deck| deck.cues)
    }
}

impl DeckShot {
    fn of(engine: &Engine, index: usize) -> Option<Self> {
        let deck = engine.deck(index)?;
        let playing = deck.is_playing();
        let sample_rate = deck.sample_rate();
        Some(Self {
            track: None,
            installs: 0,
            measured: false,
            sample_rate,
            position: deck.position_frames(),
            duration: deck.duration_frames(),
            speed: match sample_rate {
                Some(rate) if playing => deck.playback_tempo() * f64::from(rate),
                _ => 0.0,
            },
            playing,
            at_main_cue: deck.is_previewing_cue() || (!playing && deck.at_main_cue()),
            armed: engine.armed_deck() == Some(index),
            headphone_cue: engine.headphone_cue(index),
            tempo: deck.tempo(),
            tempo_moves: deck.tempo_moves(),
            gliding: deck.is_gliding(),
            key_lock: deck.key_lock(),
            gain: engine.gain(index).into(),
            trim: engine.trim(index).into(),
            auto_gain: engine.auto_gain(index).into(),
            level: engine.channel_level(index).into(),
            eq: [EqBand::Low, EqBand::Mid, EqBand::High].map(|band| deck.eq(band).into()),
            filter: deck.filter().into(),
            grid: deck.grid(),
            flexible: deck.is_flexible(),
            loop_beats: deck.loop_beats(),
            loop_region: deck.loop_region(),
            loop_in: deck.pending_loop_in(),
            slip: deck.slip_position(),
            firing_cue: engine
                .firing_cue()
                .filter(|(leader, _)| *leader == index)
                .map(|(_, frame)| frame),
            cues: DeckCues::of(deck),
        })
    }

    /// The deck has reached the end of its file and stopped there.
    pub fn at_end(&self) -> bool {
        self.duration > 0.0 && self.position >= self.duration && !self.playing
    }
}

impl DeckCues {
    pub fn of(deck: &Deck) -> Self {
        Self {
            main: deck.cue(CueSlot::Main),
            hot: std::array::from_fn(|slot| deck.pad(slot as u8)),
            memory: std::array::from_fn(|slot| deck.cue(CueSlot::Memory(slot as u8))),
            loop_region: deck.stored_loop(),
        }
    }
}
