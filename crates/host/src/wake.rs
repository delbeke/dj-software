//! Waking the controller's sound card.
//!
//! The FLX4 falls asleep when nothing has played on it for about a minute. A
//! shared stream, the only kind cpal opens, does not wake it: Windows mixes
//! the sound and hands it over, and the card stays silent until the stream is
//! gone. A stream that has the card for itself does wake it, and a shared one
//! opened after that is heard. Tried on the unit in December 2026.

/// Play a moment of silence on the output called `name`, with the card to
/// ourselves. Call this on the thread that opens the card, before it does.
#[cfg(windows)]
pub(crate) fn wake(name: &str) -> Result<(), String> {
    use std::time::Duration;

    use windows::Win32::Media::Audio::{
        IAudioClient, IAudioRenderClient, AUDCLNT_BUFFERFLAGS_SILENT, AUDCLNT_SHAREMODE_EXCLUSIVE,
        WAVEFORMATEX, WAVEFORMATEXTENSIBLE, WAVEFORMATEXTENSIBLE_0,
    };
    use windows::Win32::Media::KernelStreaming::{KSDATAFORMAT_SUBTYPE_PCM, WAVE_FORMAT_EXTENSIBLE};
    use windows::Win32::System::Com::{CoTaskMemFree, CLSCTX_ALL};

    /// Length of the buffer, in units of 100 ns.
    const BUFFER: i64 = 1_000_000;
    const AWAKE: Duration = Duration::from_millis(300);

    let device = crate::heard::output_called(name).ok_or("the card was not found")?;
    let text = |err: windows::core::Error| err.to_string();
    // SAFETY: plain COM calls on interfaces owned here. `mixed` is read before
    // it is freed, and `format` outlives the calls that point at it.
    unsafe {
        // A client that refused a format cannot be used again.
        let client = || device.Activate::<IAudioClient>(CLSCTX_ALL, None).map_err(text);
        let mixed = client()?.GetMixFormat().map_err(text)?;
        let (channels, rate) = ((*mixed).nChannels, (*mixed).nSamplesPerSec);
        CoTaskMemFree(Some(mixed as *const _));

        for bits in [24u16, 16] {
            let frame = channels * bits / 8;
            let format = WAVEFORMATEXTENSIBLE {
                Format: WAVEFORMATEX {
                    wFormatTag: WAVE_FORMAT_EXTENSIBLE as u16,
                    nChannels: channels,
                    nSamplesPerSec: rate,
                    nAvgBytesPerSec: rate * u32::from(frame),
                    nBlockAlign: frame,
                    wBitsPerSample: bits,
                    cbSize: 22,
                },
                Samples: WAVEFORMATEXTENSIBLE_0 {
                    wValidBitsPerSample: bits,
                },
                // The FLX4 takes no other mask: its channels have no places.
                dwChannelMask: 0,
                SubFormat: KSDATAFORMAT_SUBTYPE_PCM,
            };
            let format = std::ptr::addr_of!(format).cast::<WAVEFORMATEX>();
            let client = client()?;
            if client
                .IsFormatSupported(AUDCLNT_SHAREMODE_EXCLUSIVE, format, None)
                .is_err()
            {
                continue;
            }
            client
                .Initialize(AUDCLNT_SHAREMODE_EXCLUSIVE, 0, BUFFER, 0, format, None)
                .map_err(text)?;
            let frames = client.GetBufferSize().map_err(text)?;
            let render: IAudioRenderClient = client.GetService().map_err(text)?;
            render.GetBuffer(frames).map_err(text)?;
            render
                .ReleaseBuffer(frames, AUDCLNT_BUFFERFLAGS_SILENT.0 as u32)
                .map_err(text)?;
            client.Start().map_err(text)?;
            // Once the buffer has run out the card goes on with silence.
            std::thread::sleep(AWAKE);
            return client.Stop().map_err(text);
        }
    }
    Err("it takes no format we know".into())
}

/// Only Windows is known to need this.
#[cfg(not(windows))]
pub(crate) fn wake(_name: &str) -> Result<(), String> {
    Ok(())
}
