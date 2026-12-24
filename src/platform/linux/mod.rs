//! Linux with X11, or Wayland through XWayland.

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

/// There is no free AAC encoder small enough to include. M4A files can
/// still be played and trimmed.
pub const RECORD_FORMATS: &[Format] = &[Format::Wav, Format::Flac, Format::Mp3];
pub const DEFAULT_HOTKEY: Hotkey = Hotkey { mods: CTRL | ALT, code: b'r' as u32 };
pub const TRAY: &str = "tray";
pub const TRASH: &str = "trash";
pub const STARTUP: &str = "Start at login";
pub const SHORTCUT: Option<(&str, &str, &str)> = Some(("Add SAR to your app menu?", "Find the recorder like any other app.", "Nothing else is installed."));

/// Wayland doesn't let programs listen for keys while another window is
/// active. There the user binds `--toggle` in the system settings.
pub fn hotkey_supported() -> bool {
    std::env::var_os("WAYLAND_DISPLAY").is_none()
}

pub fn system_audio() -> Result<Box<dyn Source>, String> {
    Ok(Box::new(sound::Monitor::open()?))
}

pub fn output(rate: u32, channels: usize) -> Result<Box<dyn Output>, String> {
    Ok(Box::new(sound::Speaker::open(rate, channels)?))
}

pub fn encoder(path: &Path, format: Format, kbps: u32) -> Result<Box<dyn Encoder>, String> {
    match format {
        Format::Mp3 => Ok(Box::new(Mp3Writer::create(path, kbps)?)),
        _ => Err("Recording as M4A is not available on Linux.".into()),
    }
}

pub fn decoder(path: &Path) -> Result<Box<dyn Decoder>, String> {
    Ok(Box::new(codecs::FileDecoder::open(path)?))
}

/// The sound server buffers enough; nothing special needed.
pub fn audio_thread() {}

fn config_home() -> PathBuf {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(".config"))
}

pub fn config_dir() -> PathBuf {
    config_home().join("system-audio-recorder")
}

/// The Music folder under the name it has in the user's language.
pub fn music_dir() -> PathBuf {
    let dirs = std::fs::read_to_string(config_home().join("user-dirs.dirs")).unwrap_or_default();
    music_from(&dirs, &home())
}

fn music_from(dirs: &str, home: &Path) -> PathBuf {
    let set = dirs.lines().find_map(|l| l.trim().strip_prefix("XDG_MUSIC_DIR=")).map(|v| v.trim_matches('"'));
    match set {
        Some(v) if v.starts_with('/') => v.into(),
        Some(v) if v.starts_with("$HOME/") && v.len() > 6 => home.join(&v[6..]),
        _ => home.join("Music"),
    }
}

#[test]
fn music_folder_in_any_language() {
    let h = Path::new("/home/me");
    assert_eq!(music_from("# x\nXDG_MUSIC_DIR=\"$HOME/Muziek\"\n", h), h.join("Muziek"));
    assert_eq!(music_from("XDG_MUSIC_DIR=\"/data/music\"", h), Path::new("/data/music"));
    // Set to the home folder itself means "none".
    assert_eq!(music_from("XDG_MUSIC_DIR=\"$HOME/\"", h), h.join("Music"));
    assert_eq!(music_from("", h), h.join("Music"));
}
