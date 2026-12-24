//! Windows 10 and 11.

mod canvas;
mod codecs;
mod shell;
mod sound;
mod window;

use std::path::{Path, PathBuf};
use std::time::SystemTime;

use windows::Win32::Foundation::{FILETIME, SYSTEMTIME};
use windows::Win32::System::Threading::{GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_TIME_CRITICAL};
use windows::Win32::System::Time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use windows::Win32::UI::Input::KeyboardAndMouse::{GetKeyNameTextW, MapVirtualKeyW, MAPVK_VK_TO_VSC};
use windows::Win32::UI::Shell::FOLDERID_Music;

use crate::audio::{Output, Source};
use crate::formats::{Decoder, Encoder, Format};
use crate::settings::{Hotkey, ALT, CTRL};

pub use window::run;

pub const RECORD_FORMATS: &[Format] = &Format::ALL;
pub const DEFAULT_HOTKEY: Hotkey = Hotkey { mods: CTRL | ALT, code: b'R' as u32 };
pub const TRAY: &str = "tray";
pub const TRASH: &str = "Recycle Bin";
pub const STARTUP: &str = "Start with Windows";
/// First-run question: title and two lines.
pub const SHORTCUT: Option<(&str, &str, &str)> = Some(("Add SAR to your desktop?", "One click to open the recorder.", "Also adds it to the Start menu."));

pub fn hotkey_supported() -> bool {
    true
}

pub fn system_audio() -> Result<Box<dyn Source>, String> {
    Ok(Box::new(sound::Loopback::open()?))
}

pub fn output(rate: u32, channels: usize) -> Result<Box<dyn Output>, String> {
    Ok(Box::new(sound::Speaker::open(rate, channels)?))
}

pub fn encoder(path: &Path, format: Format, kbps: u32) -> Result<Box<dyn Encoder>, String> {
    Ok(Box::new(codecs::MfEncoder::create(path, format, kbps)?))
}

pub fn decoder(path: &Path) -> Result<Box<dyn Decoder>, String> {
    Ok(Box::new(codecs::MfDecoder::open(path)?))
}

/// Called at the start of the recording thread.
pub fn audio_thread() {
    unsafe {
        let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_TIME_CRITICAL);
    }
}

pub fn config_dir() -> PathBuf {
    std::env::var_os("APPDATA").map_or_else(|| PathBuf::from("."), PathBuf::from).join("SystemAudioRecorder")
}

/// The real Music folder, also when it lives in OneDrive.
pub fn music_dir() -> PathBuf {
    shell::known_folder(&FOLDERID_Music).unwrap_or_else(|| std::env::var_os("USERPROFILE").map_or_else(|| PathBuf::from("."), PathBuf::from).join("Music"))
}

/// Year, month, day, hour, minute and second on the user's clock.
pub fn local_time(t: SystemTime) -> [u32; 6] {
    let since = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default();
    // Windows counts 100 ns steps from 1601.
    let ticks = since.as_nanos() as u64 / 100 + 116_444_736_000_000_000;
    let ft = FILETIME { dwLowDateTime: ticks as u32, dwHighDateTime: (ticks >> 32) as u32 };
    let (mut utc, mut l) = (SYSTEMTIME::default(), SYSTEMTIME::default());
    unsafe {
        let _ = FileTimeToSystemTime(&ft, &mut utc);
        let _ = SystemTimeToTzSpecificLocalTime(None, &utc, &mut l);
    }
    [l.wYear, l.wMonth, l.wDay, l.wHour, l.wMinute, l.wSecond].map(|v| v as u32)
}

pub fn key_name(vk: u32) -> String {
    match vk {
        0x30..=0x39 | 0x41..=0x5A => (vk as u8 as char).to_string(),
        0x70..=0x87 => format!("F{}", vk - 0x6F),
        _ => unsafe {
            let mut sc = MapVirtualKeyW(vk, MAPVK_VK_TO_VSC);
            // Keys on the extended part of the keyboard.
            if matches!(vk, 0x21..=0x2E | 0x6F | 0x90) {
                sc |= 0x100;
            }
            let mut buf = [0u16; 64];
            match GetKeyNameTextW((sc << 16) as i32, &mut buf) {
                n if n > 0 => String::from_utf16_lossy(&buf[..n as usize]),
                _ => format!("Key {vk}"),
            }
        },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::{self, test_util::{decode_all, music, TempDir}};

    #[test]
    fn mp3_and_m4a_record_play_and_trim() {
        let d = TempDir::new();
        for (f, name) in [(Format::Mp3, "a.mp3"), (Format::M4a, "a.m4a")] {
            let (p, cut) = (d.file(name), d.file(&format!("cut-{name}")));
            let mut e = formats::create(&p, f, 192).unwrap();
            for c in music(240_000).chunks(1920) {
                e.write(c).unwrap();
            }
            e.finish().unwrap();
            formats::finalize(&p).unwrap();
            assert!((formats::seconds(&p).unwrap() - 5.0).abs() < 0.1, "{name}");
            let pcm = decode_all(&p);
            assert!((pcm.len() as f64 / 96_000.0 - 5.0).abs() < 0.15, "{name}: {}", pcm.len());
            assert!(pcm.iter().any(|s| s.abs() > 5000));
            formats::trim(&p, &cut, 1.0, 3.0).unwrap();
            assert!((decode_all(&cut).len() as f64 / 96_000.0 - 2.0).abs() < 0.1, "{name}");
        }
        assert!(!d.file("a.aac").exists());
        std::fs::write(d.file("bad.mp3"), "not audio").unwrap();
        assert!(formats::open(&d.file("bad.mp3")).is_err());
    }

    #[test]
    fn local_time_is_plausible() {
        let t = local_time(SystemTime::now());
        assert!(t[0] >= 2026 && (1..=12).contains(&t[1]) && t[3] < 24);
    }
}
