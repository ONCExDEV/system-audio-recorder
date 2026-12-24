//! Sound going in and out. The platform supplies a `Source` (system audio)
//! and an `Output` (speakers); everything else is shared.

#[cfg_attr(target_os = "linux", allow(dead_code))]
pub mod convert;
pub mod meter;
pub mod player;
pub mod recorder;

/// Every recording uses one fixed format, so switching between headphones
/// and speakers halfway is seamless.
pub const SAMPLE_RATE: u32 = 48_000;
pub const CHANNELS: usize = 2;

/// System audio as 48 kHz stereo 16-bit. Never a microphone.
pub trait Source {
    /// Appends everything captured since the last call, without waiting.
    /// An error means the device is gone; the recorder then opens a new one.
    fn drain(&mut self, out: &mut Vec<i16>) -> Result<(), String>;
    /// True when the user switched to another output device.
    fn device_changed(&mut self) -> bool;
}

/// Plays interleaved 16-bit samples.
pub trait Output {
    /// Queues samples, waiting while the (short) buffer is full.
    fn write(&mut self, samples: &[i16]) -> Result<(), String>;
    /// Frames queued but not heard yet.
    fn queued(&mut self) -> u64;
}
