//! macOS 11 and later; recording needs 14.2.

mod canvas;
mod codecs;
mod keys;
mod shell;
mod sound;
mod window;

use std::path::{Path, PathBuf};

use crate::audio::{Output, Source};
use crate::formats::{Decoder, Encoder, Format};
use crate::settings::{Hotkey, ALT, CTRL};

pub use super::unix::local_time;
use super::unix::{home, mp3::Mp3Writer};
pub use keys::key_name;
pub use window::run;

pub const RECORD_FORMATS: &[Format] = &Format::ALL;
/// 15 is the R key.
pub const DEFAULT_HOTKEY: Hotkey = Hotkey { mods: CTRL | ALT, code: 15 };
pub const TRAY: &str = "menu bar";
pub const TRASH: &str = "Trash";
pub const STARTUP: &str = "Start at login";
/// Apps live in the Applications folder; nothing to add.
pub const SHORTCUT: Option<(&str, &str, &str)> = None;

pub fn hotkey_supported() -> bool {
    true
}

pub fn system_audio() -> Result<Box<dyn Source>, String> {
    Ok(Box::new(sound::Tap::open()?))
}

pub fn output(rate: u32, channels: usize) -> Result<Box<dyn Output>, String> {
    Ok(Box::new(sound::Speaker::open(rate, channels)?))
}

pub fn encoder(path: &Path, format: Format, kbps: u32) -> Result<Box<dyn Encoder>, String> {
    match format {
        Format::Mp3 => Ok(Box::new(Mp3Writer::create(path, kbps)?)),
        _ => Ok(Box::new(codecs::AacWriter::create(path, kbps)?)),
    }
}

pub fn decoder(path: &Path) -> Result<Box<dyn Decoder>, String> {
    Ok(Box::new(codecs::FileDecoder::open(path)?))
}

/// Core Audio delivers on a real-time thread of its own.
pub fn audio_thread() {}

pub fn config_dir() -> PathBuf {
    home().join("Library/Application Support/SystemAudioRecorder")
}

pub fn music_dir() -> PathBuf {
    home().join("Music")
}

#[test]
fn m4a_records_plays_and_trims() {
    use crate::formats::{self, test_util::{decode_all, music, TempDir}};
    let d = TempDir::new();
    let (p, cut) = (d.file("a.m4a"), d.file("b.m4a"));
    let mut e = formats::create(&p, Format::M4a, 192).unwrap();
    for c in music(240_000).chunks(1920) {
        e.write(c).unwrap();
    }
    e.finish().unwrap();
    formats::finalize(&p).unwrap();
    assert!(!d.file("a.aac").exists());
    assert!((formats::seconds(&p).unwrap() - 5.0).abs() < 0.15);
    let pcm = decode_all(&p);
    assert!((pcm.len() as f64 / 96_000.0 - 5.0).abs() < 0.15, "{}", pcm.len());
    assert!(pcm.iter().any(|s| s.unsigned_abs() > 5000));
    formats::trim(&p, &cut, 1.0, 3.0).unwrap();
    assert!((decode_all(&cut).len() as f64 / 96_000.0 - 2.0).abs() < 0.1);
    std::fs::write(d.file("bad.m4a"), "not audio").unwrap();
    assert!(formats::open(&d.file("bad.m4a")).is_err());
}
