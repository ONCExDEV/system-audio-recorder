//! Settings in a tiny key=value file.

use std::path::{Path, PathBuf};

use crate::formats::Format;
use crate::platform;

/// A global shortcut. `code` is the platform's own key code.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Hotkey {
    pub mods: u8,
    pub code: u32,
}

pub const SHIFT: u8 = 1;
pub const CTRL: u8 = 2;
pub const ALT: u8 = 4;
/// Command on a Mac.
pub const SUPER: u8 = 8;

impl Hotkey {
    pub fn label(self) -> String {
        let alt = if cfg!(target_os = "macos") { "Option" } else { "Alt" };
        let sup = if cfg!(target_os = "macos") { "Cmd" } else { "Super" };
        let mut s = String::new();
        for (bit, name) in [(CTRL, "Ctrl"), (ALT, alt), (SHIFT, "Shift"), (SUPER, sup)] {
            if self.mods & bit != 0 {
                s += name;
                s += " + ";
            }
        }
        s + &platform::key_name(self.code)
    }

    /// Version 1 stored one number (modifiers * 256 + key); keep reading it,
    /// and keep writing it where it fits so going back is painless.
    fn parse(s: &str) -> Option<Hotkey> {
        if let Some((m, c)) = s.split_once(':') {
            return Some(Hotkey { mods: m.parse().ok()?, code: c.parse().ok()? });
        }
        let v: u16 = s.parse().ok()?;
        (v & 0xFF != 0).then_some(Hotkey { mods: (v >> 8) as u8, code: (v & 0xFF) as u32 })
    }

    fn store(self) -> String {
        if (1..256).contains(&self.code) {
            (self.mods as u32 * 256 + self.code).to_string()
        } else {
            format!("{}:{}", self.mods, self.code)
        }
    }
}

/// Bitrates offered for MP3 and M4A (kbps).
pub const BITRATES: [u32; 5] = [96, 128, 192, 256, 320];

#[derive(Clone, PartialEq, Debug)]
pub struct Settings {
    pub hotkey: Hotkey,
    pub folder: PathBuf,
    pub format: Format,
    pub bitrate: u32,
    pub close_to_tray: bool,
    /// The welcome screen was answered.
    pub welcomed: bool,
    /// Last window size in layout units (0 = default) and maximized state.
    pub window_w: u32,
    pub window_h: u32,
    pub maximized: bool,
}

impl Settings {
    pub fn defaults(music: PathBuf) -> Settings {
        Settings {
            hotkey: platform::DEFAULT_HOTKEY,
            folder: music.join("Recordings"),
            format: Format::Wav,
            bitrate: 192,
            close_to_tray: false,
            welcomed: false,
            window_w: 0,
            window_h: 0,
            maximized: false,
        }
    }

    pub fn parse(text: &str, defaults: Settings) -> Settings {
        let mut s = defaults;
        for line in text.lines() {
            let Some((k, v)) = line.split_once('=') else { continue };
            let v = v.trim();
            match k.trim() {
                "hotkey" => s.hotkey = Hotkey::parse(v).unwrap_or(s.hotkey),
                "folder" if !v.is_empty() => s.folder = PathBuf::from(v),
                "format" => s.format = Format::from_ext(v).filter(|f| platform::RECORD_FORMATS.contains(f)).unwrap_or(s.format),
                "bitrate" => s.bitrate = v.parse().ok().filter(|b| BITRATES.contains(b)).unwrap_or(s.bitrate),
                "close_to_tray" => s.close_to_tray = v != "0",
                // Version 1 only asked about a shortcut, under this name.
                "shortcut_asked" => s.welcomed = v == "1",
                "window_w" => s.window_w = v.parse().unwrap_or(0),
                "window_h" => s.window_h = v.parse().unwrap_or(0),
                "maximized" => s.maximized = v == "1",
                _ => {}
            }
        }
        s
    }

    fn text(&self) -> String {
        format!(
            "hotkey={}\nfolder={}\nformat={}\nbitrate={}\nclose_to_tray={}\nshortcut_asked={}\nwindow_w={}\nwindow_h={}\nmaximized={}\n",
            self.hotkey.store(),
            self.folder.display(),
            self.format.ext(),
            self.bitrate,
            self.close_to_tray as u8,
            self.welcomed as u8,
            self.window_w,
            self.window_h,
            self.maximized as u8
        )
    }

    pub fn load(file: &Path) -> Settings {
        let text = std::fs::read_to_string(file).unwrap_or_default();
        Settings::parse(&text, Settings::defaults(platform::music_dir()))
    }

    pub fn save(&self, file: &Path) {
        if let Some(dir) = file.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(file, self.text());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn defaults() -> Settings {
        Settings::defaults(PathBuf::from("music"))
    }

    #[test]
    fn reads_a_version_1_file() {
        let s = Settings::parse("hotkey=1658\nfolder=D:\\Audio\nformat=mp3\nbitrate=256\nclose_to_tray=0\nshortcut_asked=1\nwindow_w=800\nwindow_h=700\nmaximized=1\n", defaults());
        assert_eq!(s.hotkey, Hotkey { mods: CTRL | ALT, code: 0x7A });
        assert_eq!((s.folder.to_str(), s.format, s.bitrate), (Some("D:\\Audio"), Format::Mp3, 256));
        assert_eq!((s.close_to_tray, s.welcomed, s.window_w, s.window_h, s.maximized), (false, true, 800, 700, true));
    }

    #[test]
    fn nonsense_falls_back_and_saving_round_trips() {
        assert_eq!(Settings::parse("hotkey=x\nformat=ogg\nbitrate=7\nfolder=\n???", defaults()), defaults());
        let mut s = defaults();
        s.hotkey = Hotkey { mods: SHIFT, code: 0xFFC6 };
        s.format = Format::Flac;
        assert_eq!(Settings::parse(&s.text(), defaults()), s);
    }
}
