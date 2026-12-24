//! The list of recordings in the save folder.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::SystemTime;

use crate::formats::{self, Format};

#[derive(Clone, Debug, PartialEq)]
pub struct Item {
    pub path: PathBuf,
    pub name: String,
    pub format: Format,
    pub size: u64,
    pub modified: SystemTime,
    /// Known a moment after the list appears.
    pub secs: Option<f64>,
}

fn item(path: PathBuf) -> Option<Item> {
    let format = Format::of(&path)?;
    let meta = std::fs::metadata(&path).ok().filter(|m| m.is_file())?;
    Some(Item {
        name: path.file_stem()?.to_string_lossy().into_owned(),
        format,
        size: meta.len(),
        modified: meta.modified().unwrap_or(SystemTime::UNIX_EPOCH),
        secs: None,
        path,
    })
}

/// All recordings in a folder, newest first.
pub fn scan(folder: &Path) -> Vec<Item> {
    let Ok(dir) = std::fs::read_dir(folder) else { return Vec::new() };
    let mut items: Vec<Item> = dir.flatten().filter_map(|e| item(e.path())).collect();
    items.sort_by(|a, b| b.modified.cmp(&a.modified).then_with(|| b.name.cmp(&a.name)));
    items
}

/// Reads the folder in the background, so a full folder or a slow drive
/// never holds up the window.
#[derive(Default)]
pub struct Loader(Option<Arc<Mutex<State>>>);

#[derive(Default)]
struct State {
    items: Option<Vec<Item>>,
    lengths: Vec<(PathBuf, f64)>,
    done: bool,
}

impl Loader {
    pub fn start(folder: PathBuf) -> Loader {
        let state = Arc::new(Mutex::new(State::default()));
        let s = Arc::downgrade(&state);
        std::thread::spawn(move || {
            let items = scan(&folder);
            let paths: Vec<PathBuf> = items.iter().map(|i| i.path.clone()).collect();
            match s.upgrade() {
                Some(s) => s.lock().unwrap().items = Some(items),
                None => return,
            }
            for p in paths {
                let secs = formats::seconds(&p);
                // The list was closed or reloaded: stop early.
                let Some(s) = s.upgrade() else { return };
                if let Some(v) = secs {
                    s.lock().unwrap().lengths.push((p, v));
                }
            }
            if let Some(s) = s.upgrade() {
                s.lock().unwrap().done = true;
            }
        });
        Loader(Some(state))
    }

    pub fn busy(&self) -> bool {
        self.0.is_some()
    }

    /// Moves what is ready into `items`; true if anything changed.
    pub fn poll(&mut self, items: &mut Vec<Item>) -> bool {
        let Some(state) = &self.0 else { return false };
        let mut s = state.lock().unwrap();
        let mut changed = false;
        if let Some(new) = s.items.take() {
            *items = new;
            changed = true;
        }
        for (p, v) in s.lengths.drain(..) {
            if let Some(i) = items.iter_mut().find(|i| i.path == p) {
                i.secs = Some(v);
                changed = true;
            }
        }
        let done = s.done;
        drop(s);
        if done {
            self.0 = None;
        }
        changed
    }
}

/// A free file name: "name.ext", "name (2).ext", ...
pub fn free_path(dir: &Path, stem: &str, ext: &str) -> PathBuf {
    let mut p = dir.join(format!("{stem}.{ext}"));
    let mut n = 2;
    while p.exists() || formats::working_path(&p).exists() {
        p = dir.join(format!("{stem} ({n}).{ext}"));
        n += 1;
    }
    p
}

/// Renames a recording; the extension stays the same.
pub fn rename(path: &Path, new: &str) -> Result<PathBuf, String> {
    let new = new.trim().trim_end_matches('.').trim_end();
    if new.is_empty() {
        return Err("Type a name first.".into());
    }
    if let Some(c) = new.chars().find(|c| c.is_control() || "\\/:*?\"<>|".contains(*c)) {
        return Err(format!("A name can't contain {c}"));
    }
    let base = new.split('.').next().unwrap_or("").trim_end().to_ascii_uppercase();
    let device = matches!(base.as_str(), "CON" | "PRN" | "AUX" | "NUL") || base.len() == 4 && (base.starts_with("COM") || base.starts_with("LPT")) && base.ends_with(|c: char| c.is_ascii_digit());
    if device || new.starts_with('.') || new.len() > 200 {
        return Err("That name can't be used for a file.".into());
    }
    let ext = path.extension().and_then(|e| e.to_str()).unwrap_or("");
    let to = path.with_file_name(format!("{new}.{ext}"));
    if to == path {
        return Ok(to);
    }
    // Only changing capitals is fine, even where that is "the same file".
    let same = to.to_string_lossy().to_lowercase() == path.to_string_lossy().to_lowercase();
    if to.exists() && !same {
        return Err("There is already a recording with that name.".into());
    }
    std::fs::rename(path, &to).map_err(|e| format!("Could not rename: {e}"))?;
    Ok(to)
}

pub fn fmt_size(bytes: u64) -> String {
    let mb = bytes as f64 / 1e6;
    match mb {
        m if m >= 1000.0 => format!("{:.1} GB", m / 1000.0),
        m if m >= 10.0 => format!("{m:.0} MB"),
        m if m >= 0.1 => format!("{m:.1} MB"),
        _ => format!("{} KB", bytes.div_ceil(1000)),
    }
}

/// "Today 21:04", "Yesterday 09:12" or "4 Oct 2026".
pub fn fmt_date(t: [u32; 6], now: [u32; 6], yesterday: [u32; 6]) -> String {
    const MONTHS: [&str; 12] = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
    if t[..3] == now[..3] {
        format!("Today {:02}:{:02}", t[3], t[4])
    } else if t[..3] == yesterday[..3] {
        format!("Yesterday {:02}:{:02}", t[3], t[4])
    } else {
        format!("{} {} {}", t[2], MONTHS[(t[1].clamp(1, 12) - 1) as usize], t[0])
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::{music, TempDir};

    #[test]
    fn lists_only_recordings_with_their_length() {
        let d = TempDir::new();
        for n in ["a.wav", "b.flac"] {
            let p = d.file(n);
            let mut e = formats::create(&p, Format::of(&p).unwrap(), 0).unwrap();
            e.write(&music(24_000)).unwrap();
            e.finish().unwrap();
        }
        std::fs::write(d.file("notes.txt"), "x").unwrap();
        std::fs::create_dir(d.file("folder.wav")).unwrap();
        let (mut l, mut items) = (Loader::start(d.path().into()), Vec::new());
        while l.busy() {
            l.poll(&mut items);
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        let mut names: Vec<_> = items.iter().map(|i| (i.name.as_str(), i.secs)).collect();
        names.sort_by_key(|n| n.0);
        assert_eq!(names, [("a", Some(0.5)), ("b", Some(0.5))]);
        assert!(scan(&d.file("missing")).is_empty());
    }

    #[test]
    fn renaming_is_careful() {
        let d = TempDir::new();
        let (a, b) = (d.file("a.wav"), d.file("b.wav"));
        std::fs::write(&a, "1").unwrap();
        std::fs::write(&b, "2").unwrap();
        for bad in ["", "  ", "x/y", "x:y", "CON", "com1", ".hidden", "b", "..", "nul.txt"] {
            assert!(rename(&a, bad).is_err(), "{bad:?}");
        }
        assert_eq!(std::fs::read(&b).unwrap(), b"2");
        assert_eq!(rename(&a, "a").unwrap(), a);
        let new = rename(&a, " Déjà vu 日本. ").unwrap();
        assert_eq!(new, d.file("Déjà vu 日本.wav"));
        assert!(new.exists() && !a.exists());
        assert!(rename(&new, "déjà vu 日本").unwrap().exists());
    }

    #[test]
    fn names_never_collide() {
        let d = TempDir::new();
        std::fs::write(d.file("x.m4a"), "").unwrap();
        std::fs::write(d.file("x (2).aac"), "").unwrap();
        assert_eq!(free_path(d.path(), "x", "m4a"), d.file("x (3).m4a"));
    }

    #[test]
    fn friendly_texts() {
        assert_eq!([fmt_size(900), fmt_size(2_340_000), fmt_size(86_000_000), fmt_size(1_250_000_000)], ["1 KB", "2.3 MB", "86 MB", "1.2 GB"]);
        let (now, y) = ([2026, 1, 1, 8, 0, 0], [2025, 12, 31, 8, 0, 0]);
        assert_eq!(fmt_date([2026, 1, 1, 7, 5, 0], now, y), "Today 07:05");
        assert_eq!(fmt_date([2025, 12, 31, 23, 59, 0], now, y), "Yesterday 23:59");
        assert_eq!(fmt_date([2025, 10, 4, 1, 1, 1], now, y), "4 Oct 2025");
    }
}
