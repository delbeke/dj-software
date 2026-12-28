//! Whether the sound reaches the card.
//!
//! A stream can take every buffer on time while nothing arrives at the card,
//! and report no error. That was measured once on the FLX4: the level at the
//! card stayed at zero under a playing deck. The app opens the card again then.
//!
//! This does not notice a card that sleeps. The level is fine then, and the
//! card is silent all the same. See [`crate::wake`].

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

#[cfg(windows)]
use windows::Win32::System::Com::CLSCTX_ALL;

/// Sound under this level, -40 dBFS, does not count as sent.
const SENT: f32 = 0.01;
/// A card at or under this level, -120 dBFS, plays nothing. Some report a trace
/// of 2e-10 instead of zero.
const HEARD: f32 = 1e-6;
/// How much sound has to go missing before the stream is given up.
const MISSING: Duration = Duration::from_secs(2);
/// The longest time one look stands for. The thread that looks can be held up.
const STRIDE: Duration = Duration::from_millis(100);
/// Opening the card is a gap in the music. When this many do not help, opening
/// it is not the cure.
const TRIES: u8 = 3;

/// The loudest sample the callback wrote since the last look.
#[derive(Default)]
pub(crate) struct Sent(AtomicU32);

impl Sent {
    /// On the callback: one pass over the buffer and one atomic. Bits of
    /// positive floats sort as the floats do.
    pub(crate) fn note(&self, data: &[f32]) {
        let peak = data.iter().fold(0.0f32, |peak, sample| peak.max(sample.abs()));
        self.0.fetch_max(peak.to_bits(), Ordering::Relaxed);
    }

    pub(crate) fn take(&self) -> f32 {
        f32::from_bits(self.0.swap(0, Ordering::Relaxed))
    }
}

/// What to do after a look.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Verdict {
    Fine,
    /// The sound goes nowhere. Open the card again.
    Reopen,
    /// It still goes nowhere after the last try. Said once.
    GiveUp,
}

/// Compares what is sent with what the card hears.
#[derive(Default)]
pub(crate) struct Watch {
    last: Option<Instant>,
    missing: Duration,
    tries: u8,
    given_up: bool,
}

impl Watch {
    /// `heard` is `None` where the card cannot be measured. Nothing is
    /// concluded then.
    pub(crate) fn look(&mut self, now: Instant, sent: f32, heard: Option<f32>) -> Verdict {
        let passed = self
            .last
            .replace(now)
            .map_or(Duration::ZERO, |last| now.duration_since(last).min(STRIDE));
        let Some(heard) = heard else {
            self.missing = Duration::ZERO;
            return Verdict::Fine;
        };
        if heard > HEARD {
            self.missing = Duration::ZERO;
            self.tries = 0;
            self.given_up = false;
            return Verdict::Fine;
        }
        // A quiet passage proves nothing, so it does not count either way.
        if sent < SENT || self.given_up {
            return Verdict::Fine;
        }
        self.missing += passed;
        if self.missing < MISSING {
            return Verdict::Fine;
        }
        self.missing = Duration::ZERO;
        if self.tries == TRIES {
            self.given_up = true;
            return Verdict::GiveUp;
        }
        self.tries += 1;
        Verdict::Reopen
    }
}

/// The active output called `name`. None when there is no such output, or two.
#[cfg(windows)]
pub(crate) fn output_called(name: &str) -> Option<windows::Win32::Media::Audio::IMMDevice> {
    use windows::Win32::Devices::FunctionDiscovery::PKEY_Device_FriendlyName;
    use windows::Win32::Media::Audio::{
        eRender, IMMDeviceEnumerator, MMDeviceEnumerator, DEVICE_STATE_ACTIVE,
    };
    use windows::Win32::System::Com::{CoCreateInstance, STGM_READ};

    // SAFETY: plain COM calls. Every interface is owned here and released
    // when it goes out of scope.
    unsafe {
        let devices: IMMDeviceEnumerator =
            CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL).ok()?;
        let outputs = devices.EnumAudioEndpoints(eRender, DEVICE_STATE_ACTIVE).ok()?;
        let mut found = None;
        for index in 0..outputs.GetCount().ok()? {
            let device = outputs.Item(index).ok()?;
            let called = device
                .OpenPropertyStore(STGM_READ)
                .and_then(|store| store.GetValue(&PKEY_Device_FriendlyName))
                .map(|value| value.to_string());
            if called.is_ok_and(|called| called == name) && found.replace(device).is_some() {
                return None;
            }
        }
        found
    }
}

/// The level at one output, as Windows measures it after mixing.
#[cfg(windows)]
pub(crate) struct Meter(windows::Win32::Media::Audio::Endpoints::IAudioMeterInformation);

#[cfg(windows)]
impl Meter {
    /// The meter of the output called `name`. None when there is no such
    /// output, or two: the wrong one would be silent for a good reason.
    ///
    /// Call this on the thread that opened the sound card, because cpal has
    /// started COM there.
    pub(crate) fn of(name: &str) -> Option<Self> {
        let device = output_called(name)?;
        // SAFETY: a plain COM call on an interface owned here.
        unsafe { device.Activate(CLSCTX_ALL, None).ok().map(Self) }
    }

    pub(crate) fn peak(&self) -> Option<f32> {
        // SAFETY: the interface is alive for as long as `self`.
        unsafe { self.0.GetPeakValue().ok() }
    }
}

/// Elsewhere the card is not measured.
#[cfg(not(windows))]
pub(crate) struct Meter;

#[cfg(not(windows))]
impl Meter {
    pub(crate) fn of(_name: &str) -> Option<Self> {
        None
    }

    pub(crate) fn peak(&self) -> Option<f32> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Look every 20 ms for `seconds`, and list what was not fine and when.
    fn run(
        watch: &mut Watch,
        from: Instant,
        seconds: u64,
        sent: f32,
        heard: Option<f32>,
    ) -> Vec<(u128, Verdict)> {
        (0..seconds * 50)
            .filter_map(|step| {
                let after = Duration::from_millis(step * 20);
                let verdict = watch.look(from + after, sent, heard);
                (verdict != Verdict::Fine).then_some((after.as_millis(), verdict))
            })
            .collect()
    }

    #[test]
    fn sound_that_never_arrives_opens_the_card_again_three_times() {
        let mut watch = Watch::default();
        let start = Instant::now();
        let seen = run(&mut watch, start, 60, 0.5, Some(0.0));
        assert_eq!(seen[0], (2_000, Verdict::Reopen));
        let what: Vec<_> = seen.iter().map(|(_, verdict)| *verdict).collect();
        use Verdict::{GiveUp, Reopen};
        assert_eq!(what, [Reopen, Reopen, Reopen, GiveUp]);

        // The trace an idle card reports is not sound.
        let idle = run(&mut Watch::default(), start, 3, 0.5, Some(2.4e-10));
        assert_eq!(idle, [(2_000, Reopen)]);

        // Once it is heard, a later fault gets the same treatment.
        let later = start + Duration::from_secs(60);
        assert!(run(&mut watch, later, 5, 0.5, Some(0.3)).is_empty());
        let again = run(&mut watch, later + Duration::from_secs(5), 3, 0.5, Some(0.0));
        assert_eq!(again.len(), 1);
        assert_eq!(again[0].1, Reopen);
    }

    #[test]
    fn a_card_that_plays_or_has_nothing_to_play_is_left_alone() {
        for (sent, heard) in [
            (0.5, Some(0.4)),
            (0.5, Some(1e-5)),
            (0.0, Some(0.0)),
            (0.005, Some(0.0)),
            (0.5, None),
        ] {
            let seen = run(&mut Watch::default(), Instant::now(), 30, sent, heard);
            assert!(seen.is_empty(), "{sent} sent, {heard:?} heard: {seen:?}");
        }
    }

    #[test]
    fn a_thread_that_was_held_up_does_not_count_the_whole_gap() {
        let mut watch = Watch::default();
        let start = Instant::now();
        for step in 0..5 {
            let at = start + Duration::from_secs(step * 10);
            assert_eq!(watch.look(at, 0.5, Some(0.0)), Verdict::Fine);
        }
    }

    #[test]
    fn the_callback_leaves_the_loudest_sample_until_it_is_taken() {
        let sent = Sent::default();
        sent.note(&[0.1, -0.7, 0.2]);
        sent.note(&[0.3]);
        assert_eq!(sent.take(), 0.7);
        assert_eq!(sent.take(), 0.0);
    }
}
