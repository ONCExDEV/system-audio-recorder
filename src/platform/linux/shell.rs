//! Tray icon, dialogs, notifications, trash and starting at login.

use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::SystemTime;

use ksni::blocking::{Handle, TrayMethods};
use ksni::menu::{MenuItem, StandardItem};

use super::canvas::Gfx;
use super::window::{Remote, Win};
use crate::app::Effect;
use crate::platform::unix::{home, local_time};
use crate::ui::canvas::{rc, rgb};

const ID: &str = "SystemAudioRecorder";

// ---------------------------------------------------------------- tray ----

#[derive(Clone, Copy, PartialEq)]
pub enum State {
    Ready,
    Recording,
    Paused,
}

pub struct Tray {
    remote: Remote,
    /// For ready, recording and paused.
    icons: [Vec<ksni::Icon>; 3],
    pub state: State,
    pub tip: String,
}

impl Tray {
    /// `None` on a desktop without the message bus.
    pub fn start(remote: Remote, g: &Gfx) -> Option<Handle<Tray>> {
        let make = |dot: Option<u32>| {
            [22, 32, 48].map(|n| ksni::Icon {
                width: n,
                height: n,
                data: g.icon(n as usize, |c| {
                    let n = n as f32;
                    match dot {
                        None => crate::ui::draw_logo(c, rc(0.0, 0.0, n, n)),
                        Some(color) => {
                            c.stroke(rc(1.0, 1.0, n - 1.0, n - 1.0), n, n * 0.09, rgb(color));
                            c.fill(rc(n * 0.25, n * 0.25, n * 0.75, n * 0.75), n, rgb(color));
                        }
                    }
                }),
            })
        };
        let icons = [make(None), make(Some(0xEF4444)), make(Some(0xFBBF24))].map(Vec::from);
        // The panel may start after us when logging in, so no panel yet is
        // not an error; `watcher_offline` reports it.
        Tray { remote, icons, state: State::Ready, tip: String::new() }.assume_sni_available(true).spawn().ok()
    }
}

impl ksni::Tray for Tray {
    fn id(&self) -> String {
        ID.into()
    }
    fn title(&self) -> String {
        "System Audio Recorder".into()
    }
    fn icon_pixmap(&self) -> Vec<ksni::Icon> {
        self.icons[self.state as usize].clone()
    }
    fn tool_tip(&self) -> ksni::ToolTip {
        ksni::ToolTip { title: "System Audio Recorder".into(), description: self.tip.clone(), ..Default::default() }
    }
    fn activate(&mut self, _: i32, _: i32) {
        self.remote.run(|w| w.app.effects.push(Effect::Show));
    }
    fn watcher_online(&self) {
        self.remote.run(|w| w.tray_shown = true);
    }
    fn watcher_offline(&self, _: ksni::OfflineReason) -> bool {
        self.remote.run(|w| w.tray_lost());
        true
    }
    fn menu(&self) -> Vec<MenuItem<Self>> {
        fn item(label: &str, f: fn(&mut Win)) -> MenuItem<Tray> {
            StandardItem { label: label.into(), activate: Box::new(move |t: &mut Tray| t.remote.run(f)), ..Default::default() }.into()
        }
        let mut m = vec![item(if self.state == State::Ready { "Start Recording" } else { "Stop Recording" }, |w| w.app.toggle_recording())];
        match self.state {
            State::Ready => {}
            State::Recording => m.push(item("Pause", |w| w.app.toggle_pause())),
            State::Paused => m.push(item("Resume", |w| w.app.toggle_pause())),
        }
        m.push(item("Open App", |w| w.app.effects.push(Effect::Show)));
        m.push(item("Open Recordings Folder", |w| {
            let _ = std::fs::create_dir_all(&w.app.settings.folder);
            w.app.effects.push(Effect::OpenFolder(w.app.settings.folder.clone()));
        }));
        m.push(MenuItem::Separator);
        m.push(item("Quit SAR", |w| w.app.effects.push(Effect::Quit)));
        m
    }
}

// ------------------------------------------------------------- dialogs ----

pub enum Picked {
    Path(PathBuf),
    Cancelled,
    /// Neither zenity nor kdialog is installed.
    NoDialog,
}

/// Blocks until the user chose; call it on a thread of its own.
pub fn pick(start: &Path, folder: bool) -> Picked {
    let title = if folder { "Choose where recordings are saved" } else { "Choose a recording to trim" };
    let mut dir = start.as_os_str().to_owned();
    dir.push("/");
    let mut zenity = Command::new("zenity");
    zenity.args(["--file-selection", "--title", title]).arg("--filename").arg(&dir);
    let mut kdialog = Command::new("kdialog");
    kdialog.args(["--title", title]);
    if folder {
        zenity.arg("--directory");
        kdialog.arg("--getexistingdirectory").arg(start);
    } else {
        zenity.arg("--file-filter=Recordings | *.wav *.flac *.mp3 *.m4a");
        kdialog.arg("--getopenfilename").arg(start).arg("*.wav *.flac *.mp3 *.m4a");
    }
    let kde = std::env::var("XDG_CURRENT_DESKTOP").is_ok_and(|d| d.contains("KDE"));
    let order = if kde { [&mut kdialog, &mut zenity] } else { [&mut zenity, &mut kdialog] };
    for c in order {
        if let Ok(out) = c.stderr(Stdio::null()).output() {
            let name = out.stdout.strip_suffix(b"\n").unwrap_or(&out.stdout);
            return if out.status.success() && !name.is_empty() { Picked::Path(std::ffi::OsStr::from_bytes(name).into()) } else { Picked::Cancelled };
        }
    }
    Picked::NoDialog
}

/// Runs a helper program without waiting for it here.
fn launch(mut c: Command, fallback: Option<Command>) {
    std::thread::spawn(move || {
        let quiet = |c: &mut Command| c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success());
        if !quiet(&mut c) {
            if let Some(mut f) = fallback {
                quiet(&mut f);
            }
        }
    });
}

fn xdg_open(p: &Path) -> Command {
    let mut c = Command::new("xdg-open");
    c.arg(p);
    c
}

pub fn open_folder(p: &Path) {
    launch(xdg_open(p), None);
}

/// Opens the folder with the file selected, if the file manager can.
pub fn reveal(p: &Path) {
    let mut c = Command::new("dbus-send");
    c.args(["--session", "--print-reply", "--dest=org.freedesktop.FileManager1", "/org/freedesktop/FileManager1", "org.freedesktop.FileManager1.ShowItems"]);
    c.arg(format!("array:string:file://{}", escape(p))).arg("string:");
    launch(c, p.parent().map(xdg_open));
}

pub fn notify(title: &str, body: &str) {
    let mut c = Command::new("notify-send");
    c.args(["--app-name=System Audio Recorder", "--icon=SystemAudioRecorder", "--", title, body]);
    launch(c, None);
}

/// Percent-encodes a path, as in a file:// address.
fn escape(p: &Path) -> String {
    p.as_os_str().as_bytes().iter().map(|&b| if b.is_ascii_alphanumeric() || b"/-_.~".contains(&b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

/// The first file in a dropped list of addresses.
pub fn dropped_file(list: &[u8]) -> Option<PathBuf> {
    let line = list.split(|&b| b == b'\n' || b == b'\r').find(|l| !l.is_empty() && l[0] != b'#')?;
    let rest = line.strip_prefix(b"file://")?;
    // Skip an optional host name.
    let path = &rest[rest.iter().position(|&b| b == b'/')?..];
    let mut out = Vec::with_capacity(path.len());
    let mut i = 0;
    while i < path.len() {
        let hex = path.get(i + 1..i + 3).and_then(|h| std::str::from_utf8(h).ok()).and_then(|h| u8::from_str_radix(h, 16).ok());
        match (path[i], hex) {
            (b'%', Some(b)) => {
                out.push(b);
                i += 3;
            }
            (b, _) => {
                out.push(b);
                i += 1;
            }
        }
    }
    Some(std::ffi::OsStr::from_bytes(&out).into())
}

// --------------------------------------------------------------- trash ----

fn data_home() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME").map(PathBuf::from).filter(|p| p.is_absolute()).unwrap_or_else(|| home().join(".local/share"))
}

pub fn trash(p: &Path) -> Result<(), String> {
    if trash_to(&data_home().join("Trash"), p).is_ok() {
        return Ok(());
    }
    // Another disk has a trash of its own; leave that to the desktop.
    match Command::new("gio").arg("trash").arg("--").arg(p).stderr(Stdio::null()).status() {
        Ok(s) if s.success() && !p.exists() => Ok(()),
        _ => Err("The recording was not deleted: this disk has no trash.".into()),
    }
}

/// Moves a file into a freedesktop.org trash folder.
fn trash_to(bin: &Path, p: &Path) -> std::io::Result<()> {
    let (files, info) = (bin.join("files"), bin.join("info"));
    std::fs::create_dir_all(&files)?;
    std::fs::create_dir_all(&info)?;
    let name = p.file_name().ok_or(std::io::ErrorKind::InvalidInput)?.to_string_lossy();
    let t = local_time(SystemTime::now());
    let text = format!("[Trash Info]\nPath={}\nDeletionDate={:04}-{:02}-{:02}T{:02}:{:02}:{:02}\n", escape(p), t[0], t[1], t[2], t[3], t[4], t[5]);
    for n in 1..10_000 {
        let unique = if n == 1 { name.to_string() } else { format!("{n} {name}") };
        let note = info.join(format!("{unique}.trashinfo"));
        // Creating the note first claims the name.
        match std::fs::OpenOptions::new().write(true).create_new(true).open(&note) {
            Ok(mut f) => {
                let to = files.join(&unique);
                let r = if to.exists() { Err(std::io::ErrorKind::AlreadyExists.into()) } else { std::io::Write::write_all(&mut f, text.as_bytes()).and_then(|_| std::fs::rename(p, to)) };
                if r.is_ok() {
                    return Ok(());
                }
                let _ = std::fs::remove_file(note);
                if r.as_ref().is_err_and(|e| e.kind() != std::io::ErrorKind::AlreadyExists) {
                    return r;
                }
            }
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => return Err(e),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

// ------------------------------------------- app menu and login start ----

fn autostart() -> PathBuf {
    super::config_home().join("autostart/SystemAudioRecorder.desktop")
}

fn entry(exe: &Path, args: &str) -> String {
    // Quoting rules for Exec: backslash, quote, dollar and backtick get a
    // backslash (which itself is doubled in the file), percent is doubled.
    let mut q = String::new();
    for c in exe.display().to_string().chars() {
        match c {
            '\\' => q += "\\\\\\\\",
            '"' | '$' | '`' => {
                q += "\\\\";
                q.push(c);
            }
            '%' => q += "%%",
            _ => q.push(c),
        }
    }
    format!(
        "[Desktop Entry]\nType=Application\nName=System Audio Recorder\nComment=Record what your computer plays\nExec=\"{q}\"{args}\nIcon={ID}\nTerminal=false\nCategories=AudioVideo;Audio;Recorder;\nMimeType=audio/x-wav;audio/flac;audio/mpeg;audio/mp4;\nStartupWMClass={ID}\n"
    )
}

pub fn startup_enabled() -> bool {
    autostart().exists()
}

pub fn set_startup(on: bool) -> Result<(), String> {
    let p = autostart();
    let r = if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::fs::create_dir_all(p.parent().unwrap_or(&p)).and_then(|_| std::fs::write(&p, entry(&exe, " --tray")))
    } else {
        std::fs::remove_file(&p)
    };
    r.map_err(|e| format!("Could not change this setting: {e}"))
}

/// Whether the app menu opens this program, and not one that was moved.
pub fn shortcut_exists() -> bool {
    let ours = std::env::current_exe().map(|exe| entry(&exe, " %f")).unwrap_or_default();
    std::fs::read_to_string(data_home().join("applications/SystemAudioRecorder.desktop")).is_ok_and(|t| t == ours) || Path::new("/usr/share/applications/SystemAudioRecorder.desktop").exists()
}

/// Adds the app to the desktop's app menu.
pub fn create_shortcut() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let (apps, icons) = (data_home().join("applications"), data_home().join("icons/hicolor/256x256/apps"));
    std::fs::create_dir_all(&apps)
        .and_then(|_| std::fs::create_dir_all(&icons))
        .and_then(|_| std::fs::write(icons.join("SystemAudioRecorder.png"), include_bytes!("../../../docs/logo.png")))
        .and_then(|_| std::fs::write(apps.join("SystemAudioRecorder.desktop"), entry(&exe, " %f")))
        .map_err(|e| format!("Could not create the shortcut: {e}"))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::TempDir;

    #[test]
    fn trash_keeps_both_files_with_one_name() {
        let d = TempDir::new();
        let (p, bin) = (d.file("Take 1 ü.wav"), d.file("bin"));
        for text in ["first", "second"] {
            std::fs::write(&p, text).unwrap();
            trash_to(&bin, &p).unwrap();
            assert!(!p.exists());
        }
        assert_eq!(std::fs::read(bin.join("files/Take 1 ü.wav")).unwrap(), b"first");
        assert_eq!(std::fs::read(bin.join("files/2 Take 1 ü.wav")).unwrap(), b"second");
        let note = std::fs::read_to_string(bin.join("info/Take 1 ü.wav.trashinfo")).unwrap();
        assert!(note.starts_with("[Trash Info]\nPath=/") && note.contains("Take%201%20%C3%BC.wav\nDeletionDate=20"));
        assert!(trash_to(&bin, &d.file("missing")).is_err());
        assert!(!bin.join("info/missing.trashinfo").exists());
    }

    #[test]
    fn addresses_and_launchers() {
        assert_eq!(dropped_file(b"# x\r\nfile:///a%20b/%C3%BC.wav\r\nfile:///c\r\n"), Some("/a b/ü.wav".into()));
        assert_eq!(dropped_file(b"file://host/a.mp3"), Some("/a.mp3".into()));
        assert_eq!(dropped_file(b"https://example.com/a.mp3"), None);
        assert!(entry(Path::new("/opt/a b/$x%"), " --tray").contains("Exec=\"/opt/a b/\\\\$x%%\" --tray\n"));
    }
}
