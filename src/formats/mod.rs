//! Audio files: one interface over WAV, FLAC, MP3 and M4A.

pub mod flac;
pub mod mp3;
pub mod mp4;
pub mod wav;

use std::path::{Path, PathBuf};

use crate::platform;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Format {
    Wav,
    Flac,
    Mp3,
    M4a,
}

impl Format {
    pub const ALL: [Format; 4] = [Format::Wav, Format::Flac, Format::Mp3, Format::M4a];

    pub fn ext(self) -> &'static str {
        match self {
            Format::Wav => "wav",
            Format::Flac => "flac",
            Format::Mp3 => "mp3",
            Format::M4a => "m4a",
        }
    }
    pub fn label(self) -> &'static str {
        match self {
            Format::Wav => "WAV",
            Format::Flac => "FLAC",
            Format::Mp3 => "MP3",
            Format::M4a => "M4A",
        }
    }
    pub fn from_ext(ext: &str) -> Option<Format> {
        Format::ALL.into_iter().find(|f| f.ext().eq_ignore_ascii_case(ext))
    }
    pub fn of(path: &Path) -> Option<Format> {
        Format::from_ext(path.extension()?.to_str()?)
    }
    /// Whether the bitrate setting applies.
    pub fn is_lossy(self) -> bool {
        matches!(self, Format::Mp3 | Format::M4a)
    }
}

pub(crate) fn read_err(e: std::io::Error) -> String {
    format!("Could not read the file: {e}")
}
pub(crate) fn write_err(e: std::io::Error) -> String {
    format!("Could not write to disk: {e}")
}

// ------------------------------------------------------------- writing ----

/// Takes interleaved 16-bit stereo at 48 kHz and streams it to disk, so
/// memory use stays flat no matter how long a recording runs.
pub trait Encoder {
    fn write(&mut self, samples: &[i16]) -> Result<(), String>;
    fn finish(self: Box<Self>) -> Result<(), String>;
}

/// The file a recording is written to while it runs. M4A is recorded as a
/// raw AAC stream, which stays playable after a crash, and wrapped at the end.
pub fn working_path(dest: &Path) -> PathBuf {
    if Format::of(dest) == Some(Format::M4a) {
        dest.with_extension("aac")
    } else {
        dest.to_path_buf()
    }
}

pub fn create(dest: &Path, format: Format, kbps: u32) -> Result<Box<dyn Encoder>, String> {
    match format {
        Format::Wav => Ok(Box::new(wav::WavWriter::create(dest)?)),
        Format::Flac => Ok(Box::new(flac::FlacWriter::create(dest)?)),
        Format::Mp3 | Format::M4a => platform::encoder(&working_path(dest), format, kbps),
    }
}

/// Last step after the encoder is done.
pub fn finalize(dest: &Path) -> Result<(), String> {
    let work = working_path(dest);
    if work == dest {
        return Ok(());
    }
    match mp4::adts_to_m4a(&work, dest) {
        Ok(()) => {
            let _ = std::fs::remove_file(&work);
            Ok(())
        }
        Err(e) => {
            // Keep the playable .aac so nothing is lost.
            let _ = std::fs::remove_file(dest);
            Err(format!("{e} The recording was kept as {}", work.display()))
        }
    }
}

/// Makes a recording that was cut off by a crash or power cut whole again.
pub fn recover(dest: &Path) -> Result<(), String> {
    match Format::of(dest) {
        Some(Format::Wav) => wav::repair(dest),
        Some(Format::Flac) => flac::repair(dest),
        Some(Format::Mp3) => mp3::seconds(dest).map(|_| ()).ok_or("The recording contains no audio.".into()),
        Some(Format::M4a) => finalize(dest),
        None => Err("Unknown file type.".into()),
    }
}

// ------------------------------------------------------------- reading ----

/// Decodes a file to interleaved 16-bit samples.
pub trait Decoder {
    fn rate(&self) -> u32;
    fn channels(&self) -> usize;
    /// Seconds; may be an estimate for MP3.
    fn duration(&self) -> f64;
    fn seek(&mut self, secs: f64) -> Result<(), String>;
    /// Replaces `out` with the next block and returns its start time.
    /// `None` at the end of the file.
    fn read(&mut self, out: &mut Vec<i16>) -> Result<Option<f64>, String>;
}

pub fn open(path: &Path) -> Result<Box<dyn Decoder>, String> {
    match Format::of(path) {
        Some(Format::Wav) => Ok(Box::new(wav::WavDecoder::open(path)?)),
        Some(Format::Flac) => Ok(Box::new(flac::FlacDecoder::open(path)?)),
        Some(_) => platform::decoder(path),
        None => Err("Only WAV, FLAC, MP3 and M4A files can be opened.".into()),
    }
}

/// Length in seconds without decoding the audio.
pub fn seconds(path: &Path) -> Option<f64> {
    match Format::of(path)? {
        Format::Wav => Some(wav::read_info(&mut std::fs::File::open(path).ok()?).ok()?.seconds()),
        Format::Flac => Some(flac::FlacDecoder::open(path).ok()?.duration()),
        Format::Mp3 => mp3::seconds(path),
        Format::M4a => mp4::seconds(path),
    }
}

/// Saves `start..end` (seconds) of `src` as `dst`, without quality loss.
pub fn trim(src: &Path, dst: &Path, start: f64, end: f64) -> Result<(), String> {
    match Format::of(src) {
        Some(Format::Wav) => wav::trim(src, dst, start, end),
        Some(Format::Flac) => flac::trim(src, dst, start, end),
        Some(Format::Mp3) => mp3::trim(src, dst, start, end),
        Some(Format::M4a) => mp4::trim(src, dst, start, end),
        None => Err("Only WAV, FLAC, MP3 and M4A files can be trimmed.".into()),
    }
}

#[cfg(test)]
pub mod test_util {
    use std::path::{Path, PathBuf};
    use std::sync::atomic::{AtomicU32, Ordering};

    /// A folder of its own for one test, removed afterwards.
    pub struct TempDir(PathBuf);
    impl TempDir {
        pub fn new() -> TempDir {
            static N: AtomicU32 = AtomicU32::new(0);
            let p = std::env::temp_dir().join(format!("sar-test-{}-{}", std::process::id(), N.fetch_add(1, Ordering::Relaxed)));
            std::fs::create_dir_all(&p).unwrap();
            TempDir(p)
        }
        pub fn file(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
        pub fn path(&self) -> &Path {
            &self.0
        }
    }
    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    pub fn decode_all(path: &Path) -> Vec<i16> {
        let mut d = super::open(path).unwrap();
        let (mut all, mut b) = (Vec::new(), Vec::new());
        while d.read(&mut b).unwrap().is_some() {
            all.extend_from_slice(&b);
        }
        all
    }

    pub fn noise(samples: usize) -> Vec<i16> {
        let mut x = 12345u32;
        (0..samples)
            .map(|_| {
                x = x.wrapping_mul(1664525).wrapping_add(1013904223);
                (x >> 16) as i16
            })
            .collect()
    }

    /// `frames` stereo frames of a few slowly changing tones.
    pub fn music(frames: usize) -> Vec<i16> {
        (0..frames)
            .flat_map(|i| {
                let t = i as f64 / 48_000.0;
                let s = |f: f64| (t * f * std::f64::consts::TAU).sin();
                let env = 0.5 + 0.5 * s(0.7);
                let l = 9000.0 * s(220.0) * env + 4000.0 * s(1330.0);
                let r = 9000.0 * s(220.0) * env + 3000.0 * s(2110.0);
                [l as i16, r as i16]
            })
            .collect()
    }
}
