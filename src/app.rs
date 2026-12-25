//! Everything the app knows and does, without a single call to a window
//! system. The platform feeds it events and carries out its `Effect`s.

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use crate::audio::player::Player;
use crate::audio::recorder::{CrashNote, Recorder};
use crate::editor::{Editor, Handle, Save};
use crate::formats::{self, Format};
use crate::library::{self, Item, Loader};
use crate::platform;
use crate::settings::{Hotkey, Settings, ALT, CTRL, SHIFT, SUPER};
use crate::ui::{self, canvas::{Canvas, Rect}};

/// Everything that can be clicked.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hit {
    // Main screen
    Record,
    Pause,
    Hotkey,
    FolderChange,
    FolderOpen,
    Format(Format),
    Bitrate(u32),
    Tray,
    Startup,
    OpenLibrary,
    AddShortcut,
    Quit,
    Footer,
    FooterTrim,
    // Library
    OpenFile,
    Row(usize),
    RowPlay(usize),
    RowTrim(usize),
    RowRename(usize),
    RowDelete(usize),
    RenameField,
    // Editor
    Back,
    Wave,
    Overview,
    /// Direction: -1 or 1.
    Nudge(Handle, i8),
    Preview(Handle),
    PlayPause,
    SaveCopy,
    Replace,
    // First start
    WelcomeShortcut,
    WelcomeTray,
    WelcomeStartup,
    GetStarted,
    // Questions
    PromptYes,
    PromptNo,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Key {
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    Enter,
    Escape,
    Tab,
    Space,
    Backspace,
    Delete,
    Plus,
    Minus,
    Zero,
    F2,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FooterKind {
    None,
    Success,
    Error,
    Info,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Screen {
    /// Only until the first choices are made.
    Welcome,
    Home,
    Library,
    Editor,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Prompt {
    Replace,
}

/// Work only the platform can do. Dialogs and the like answer by calling
/// back into `App`.
#[derive(Clone, PartialEq, Debug)]
pub enum Effect {
    Show,
    Hide,
    Quit,
    /// Bind (or release) the global hotkey; answer with `hotkey_bound`.
    BindHotkey(Option<Hotkey>),
    /// Answer with `folder_picked`.
    PickFolder(PathBuf),
    /// Answer with `open_file`.
    PickFile(PathBuf),
    OpenFolder(PathBuf),
    /// Open the folder with this file selected.
    Reveal(PathBuf),
    /// Answer with `trashed`.
    Trash(PathBuf),
    /// The recording state or hotkey changed.
    Tray,
    Notify(String, String),
    /// Answer with `startup_changed`.
    SetStartup(bool),
    /// Answer with `shortcut_created`.
    CreateShortcut,
}

/// The choices on the welcome screen.
pub struct Welcome {
    pub shortcut: bool,
    pub tray: bool,
    pub startup: bool,
}

enum Drag {
    Handle(Handle),
    Overview,
}

/// Name being typed.
pub struct TextField {
    pub chars: Vec<char>,
    pub caret: usize,
}

#[derive(Default)]
pub struct Library {
    pub items: Vec<Item>,
    pub loader: Loader,
    pub selected: Option<usize>,
    pub scroll: f32,
    pub rename: Option<TextField>,
    player: Option<(PathBuf, Player)>,
}

impl Library {
    /// Position in seconds if this file is playing.
    pub fn playing(&self, path: &Path) -> Option<f64> {
        self.player.as_ref().filter(|p| p.0 == path).map(|p| p.1.position())
    }
}

pub struct App {
    pub settings: Settings,
    pub screen: Screen,
    pub prompt: Option<Prompt>,
    pub welcome: Welcome,
    pub recorder: Option<Recorder>,
    pub waves: VecDeque<f32>,
    pub library: Library,
    pub editor: Option<Editor>,
    pub saving: Option<Save>,
    pub startup: bool,
    /// A shortcut leads to this very program.
    pub has_shortcut: bool,
    pub hotkey_ok: bool,
    /// Waiting for a new hotkey to be pressed.
    pub capturing: bool,
    pub footer: String,
    pub footer_kind: FooterKind,
    pub hover: Option<Hit>,
    pub size: (f32, f32),
    pub visible: bool,
    /// The window needs painting.
    pub dirty: bool,
    /// Only the live waveform (`Some(false)`) or also the timer changed.
    pub live: Option<bool>,
    pub effects: Vec<Effect>,
    pressed: Option<Hit>,
    drag: Option<Drag>,
    regions: Vec<(Rect, Hit)>,
    trying: Option<Hotkey>,
    last_saved: Option<PathBuf>,
    came_from: Screen,
    shown_secs: u64,
    settings_file: PathBuf,
    note: CrashNote,
}

impl App {
    /// `config` is the folder for settings.
    pub fn new(config: &Path, startup: bool, has_shortcut: bool) -> App {
        let settings_file = config.join("settings.ini");
        let settings = Settings::load(&settings_file);
        let first = if settings.welcomed { Screen::Home } else { Screen::Welcome };
        let mut app = App {
            screen: first,
            prompt: None,
            welcome: Welcome { shortcut: platform::SHORTCUT.is_some(), tray: settings.close_to_tray, startup },
            settings,
            recorder: None,
            waves: VecDeque::new(),
            library: Library::default(),
            editor: None,
            saving: None,
            startup,
            has_shortcut,
            hotkey_ok: false,
            capturing: false,
            footer: String::new(),
            footer_kind: FooterKind::None,
            hover: None,
            size: (ui::MIN_W, ui::MIN_H),
            visible: false,
            dirty: true,
            live: None,
            effects: Vec::new(),
            pressed: None,
            drag: None,
            regions: Vec::new(),
            trying: None,
            last_saved: None,
            came_from: first,
            shown_secs: 0,
            settings_file,
            note: CrashNote(config.join("recording.txt")),
        };
        app.effects.push(Effect::BindHotkey(Some(app.settings.hotkey)));
        match app.note.recover() {
            Some(Ok(p)) => {
                app.say(FooterKind::Success, format!("Rescued {}", file_name(&p)));
                app.last_saved = Some(p);
            }
            Some(Err(e)) => app.say(FooterKind::Error, format!("An interrupted recording could not be repaired. {e}")),
            None => {}
        }
        app
    }

    pub fn paint(&mut self, c: &mut dyn Canvas) {
        self.regions = ui::paint(self, c);
        self.dirty = false;
        self.live = None;
    }

    /// The part to repaint: `None` when nothing changed.
    pub fn damage(&self) -> Option<Rect> {
        if self.dirty {
            Some(ui::whole(self.size))
        } else {
            self.live.map(|timer| ui::live_area(self.size, timer))
        }
    }

    /// How often `tick` should be called right now (ms), or not at all.
    pub fn tick_ms(&self) -> Option<u32> {
        let moving = self.library.player.is_some() || self.library.loader.busy() || self.saving.is_some() || self.editor.as_ref().is_some_and(|e| e.busy());
        match (&self.recorder, self.visible) {
            (_, true) if moving => Some(33),
            (Some(r), true) if !r.is_paused() => Some(40),
            (Some(_), _) => Some(500),
            _ if moving => Some(100),
            _ => None,
        }
    }

    pub fn tick(&mut self) {
        if let Some(r) = &self.recorder {
            if r.failed() {
                self.stop_recording();
            } else {
                for l in r.take_levels() {
                    if self.waves.len() == ui::MAX_WAVE_BARS {
                        self.waves.pop_front();
                    }
                    self.waves.push_back(l);
                    if self.screen == Screen::Home {
                        self.live.get_or_insert(false);
                    }
                }
                let secs = r.seconds() as u64;
                if secs != self.shown_secs {
                    self.shown_secs = secs;
                    if self.screen == Screen::Home {
                        self.live = Some(true);
                    }
                    self.effects.push(Effect::Tray);
                }
            }
        }
        if let Some((_, p)) = &self.library.player {
            self.dirty = true;
            if p.finished() {
                self.library.player = None;
            }
        }
        if self.library.loader.busy() {
            let keep = self.library.selected.and_then(|i| self.library.items.get(i)).map(|i| i.path.clone());
            if self.library.loader.poll(&mut self.library.items) {
                // The file being written is not a recording yet.
                if let Some(r) = &self.recorder {
                    self.library.items.retain(|i| i.path != r.path);
                }
                self.library.selected = keep.and_then(|p| self.library.items.iter().position(|i| i.path == p));
                if self.library.selected.is_none() {
                    self.library.rename = None;
                }
                self.scroll(0.0);
                self.dirty = true;
            }
        }
        if let Some(e) = &mut self.editor {
            if e.busy() {
                self.dirty = true;
                e.update();
                if let Some(err) = e.load_error() {
                    self.say(FooterKind::Error, err);
                }
            }
        }
        if self.saving.as_ref().is_some_and(|s| s.finished()) {
            self.finish_saving();
        }
    }

    // ---------------------------------------------------- recording ----

    pub fn toggle_recording(&mut self) {
        if self.recorder.is_some() {
            self.stop_recording();
        } else {
            self.start_recording();
        }
    }

    fn start_recording(&mut self) {
        let folder = self.settings.folder.clone();
        // Our own playback would end up in the recording.
        self.library.player = None;
        if let Some(e) = &mut self.editor {
            e.stop();
        }
        let started = std::fs::create_dir_all(&folder).map_err(|e| format!("Can't use the save folder: {e}")).and_then(|_| {
            let t = platform::local_time(SystemTime::now());
            let name = format!("Recording {:04}-{:02}-{:02} {:02}-{:02}-{:02}", t[0], t[1], t[2], t[3], t[4], t[5]);
            let path = library::free_path(&folder, &name, self.settings.format.ext());
            self.note.write(&path);
            Recorder::start(path, self.settings.format, self.settings.bitrate)
        });
        match started {
            Ok(r) => {
                self.recorder = Some(r);
                self.waves.clear();
                self.shown_secs = 0;
                self.clear_footer();
            }
            Err(e) => {
                self.note.clear();
                self.say(FooterKind::Error, e);
                self.effects.push(Effect::Show);
            }
        }
        self.effects.push(Effect::Tray);
    }

    fn stop_recording(&mut self) {
        let Some(r) = self.recorder.take() else { return };
        let secs = r.seconds();
        match r.stop() {
            Ok(path) => {
                let name = file_name(&path);
                self.say(FooterKind::Success, format!("\u{2713}  Saved {name}  \u{00B7}  {}", ui::fmt_clock(secs)));
                if !self.visible {
                    self.effects.push(Effect::Notify("Recording saved".into(), format!("{name}\n{}", ui::fmt_clock(secs))));
                }
                self.last_saved = Some(path);
            }
            Err(e) => {
                self.say(FooterKind::Error, format!("Recording stopped: {e}"));
                self.effects.push(Effect::Show);
            }
        }
        self.note.clear();
        self.waves.clear();
        self.effects.push(Effect::Tray);
        if self.screen == Screen::Library {
            self.reload();
        }
    }

    pub fn toggle_pause(&mut self) {
        if let Some(r) = &self.recorder {
            r.set_paused(!r.is_paused());
            self.dirty = true;
            self.effects.push(Effect::Tray);
        }
    }

    /// Completes the running recording and any save. Call before exiting.
    pub fn shut_down(&mut self) {
        self.library.player = None;
        self.stop_recording();
        self.finish_saving();
        self.save_settings();
    }

    // ------------------------------------------------------- hotkey ----

    /// Answer to `Effect::BindHotkey`.
    pub fn hotkey_bound(&mut self, ok: bool) {
        self.dirty = true;
        if let Some(new) = self.trying.take() {
            if ok {
                self.settings.hotkey = new;
                self.save_settings();
                self.capturing = false;
                self.hotkey_ok = true;
                self.say(FooterKind::Info, format!("Hotkey set to {}", new.label()));
                self.effects.push(Effect::Tray);
            } else {
                self.say(FooterKind::Error, format!("{} is already in use. Try another.", new.label()));
            }
            return;
        }
        self.hotkey_ok = ok;
        if !ok && platform::hotkey_supported() {
            self.say(FooterKind::Error, format!("{} is already used by another program. Pick another hotkey.", self.settings.hotkey.label()));
        }
    }

    /// A key was pressed while waiting for a new hotkey. `special` keys
    /// (F1, Pause, ...) may be used without Ctrl or Alt.
    pub fn capture(&mut self, new: Hotkey, special: bool) {
        if !self.capturing {
            return;
        }
        if !special && new.mods & (CTRL | ALT | SUPER) == 0 {
            self.say(FooterKind::Error, "Include Ctrl or Alt, or use a key like F9, so normal typing isn't blocked.".into());
            return;
        }
        self.trying = Some(new);
        self.effects.push(Effect::BindHotkey(Some(new)));
    }

    pub fn cancel_capture(&mut self) {
        if std::mem::take(&mut self.capturing) {
            self.trying = None;
            self.clear_footer();
            self.effects.push(Effect::BindHotkey(Some(self.settings.hotkey)));
        }
    }

    // ------------------------------------------ answers to effects ----

    pub fn folder_picked(&mut self, p: PathBuf) {
        self.settings.folder = p;
        self.save_settings();
        self.dirty = true;
    }

    pub fn startup_changed(&mut self, on: bool) {
        self.startup = on;
        self.dirty = true;
    }

    pub fn shortcut_created(&mut self, r: Result<(), String>) {
        match r {
            Ok(()) => {
                self.has_shortcut = true;
                self.say(FooterKind::Info, "Shortcut added".into());
            }
            Err(e) => self.say(FooterKind::Error, e),
        }
    }

    pub fn trashed(&mut self, path: &Path, r: Result<(), String>) {
        match r {
            Ok(()) => {
                self.library.items.retain(|i| i.path != path);
                let n = self.library.items.len();
                self.library.selected = self.library.selected.filter(|_| n > 0).map(|i| i.min(n - 1));
                self.scroll(0.0);
                self.say(FooterKind::Info, format!("Moved {} to the {}", file_name(path), platform::TRASH));
            }
            Err(e) => self.say(FooterKind::Error, e),
        }
    }

    // ------------------------------------------------------ screens ----

    pub fn open_file(&mut self, path: PathBuf) {
        self.effects.push(Effect::Show);
        self.prompt = None;
        if self.recorder.as_ref().is_some_and(|r| r.path == path) {
            return self.say(FooterKind::Error, "This recording is still running. Stop it first.".into());
        }
        if self.saving.is_some() {
            return self.say(FooterKind::Error, "Still saving. One moment.".into());
        }
        self.library.player = None;
        match Editor::open(path) {
            Ok(e) => {
                if self.screen != Screen::Editor {
                    self.came_from = self.screen;
                }
                self.editor = Some(e);
                self.go(Screen::Editor);
            }
            Err(e) => self.say(FooterKind::Error, e),
        }
    }

    fn go(&mut self, s: Screen) {
        self.screen = s;
        self.hover = None;
        self.pressed = None;
        self.drag = None;
        self.clear_footer();
        if s != Screen::Editor && self.saving.is_none() {
            self.editor = None;
        }
        if s != Screen::Library {
            self.library = Library::default();
        }
        if s == Screen::Library {
            self.reload();
        }
    }

    fn reload(&mut self) {
        self.library.loader = Loader::start(self.settings.folder.clone());
    }

    fn back(&mut self) {
        match self.screen {
            Screen::Editor if self.saving.is_some() => self.say(FooterKind::Info, "Still saving. One moment.".into()),
            Screen::Editor => self.go(self.came_from),
            _ => self.go(Screen::Home),
        }
    }

    pub fn can_trim_last(&self) -> bool {
        self.footer_kind == FooterKind::Success && self.last_saved.is_some()
    }

    pub fn say(&mut self, kind: FooterKind, text: String) {
        self.footer = text;
        self.footer_kind = kind;
        self.dirty = true;
    }

    fn clear_footer(&mut self) {
        self.say(FooterKind::None, String::new());
    }

    pub fn save_settings(&self) {
        self.settings.save(&self.settings_file);
    }

    // ------------------------------------------------------- window ----

    pub fn resized(&mut self, w: f32, h: f32) {
        self.size = (w, h);
        self.scroll(0.0);
        self.dirty = true;
    }

    /// Remembers the size for next time.
    pub fn remember_window(&mut self, maximized: bool) {
        if !maximized {
            self.settings.window_w = self.size.0.round() as u32;
            self.settings.window_h = self.size.1.round() as u32;
        }
        self.settings.maximized = maximized;
        self.save_settings();
    }

    /// The close button.
    pub fn close(&mut self) {
        self.cancel_capture();
        if self.settings.close_to_tray {
            self.library.player = None;
            if let Some(e) = &mut self.editor {
                e.stop();
            }
            self.effects.push(Effect::Hide);
        } else {
            self.effects.push(Effect::Quit);
        }
    }

    // -------------------------------------------------------- mouse ----

    fn hit(&self, x: f32, y: f32) -> Option<Hit> {
        self.regions.iter().rev().find(|(r, _)| r.contains(x, y)).map(|r| r.1)
    }

    pub fn mouse_move(&mut self, x: f32, y: f32) {
        let w = self.size.0;
        if let (Some(d), Some(e)) = (&self.drag, &mut self.editor) {
            match d {
                Drag::Handle(h) => {
                    e.set_handle(*h, ui::time_at(x, e.view(), w));
                    e.playhead = if *h == Handle::Start { e.start } else { e.end };
                }
                Drag::Overview => e.center_on(ui::time_at(x, (0.0, e.duration()), w)),
            }
            self.dirty = true;
            return;
        }
        let h = self.hit(x, y);
        if h != self.hover {
            self.hover = h;
            self.dirty = true;
        }
    }

    pub fn mouse_leave(&mut self) {
        self.dirty |= self.hover.take().is_some();
    }

    pub fn mouse_down(&mut self, x: f32, y: f32) {
        let w = self.size.0;
        self.pressed = self.hit(x, y);
        if self.capturing && self.pressed != Some(Hit::Hotkey) {
            self.cancel_capture();
        }
        if self.library.rename.is_some() && self.pressed != Some(Hit::RenameField) {
            self.finish_rename();
        }
        let Some(e) = &mut self.editor else { return };
        match self.pressed {
            Some(Hit::Wave) => {
                // Grab a handle if one is close, else move the playhead.
                let (ds, de) = ((x - ui::x_of(e.start, e.view(), w)).abs(), (x - ui::x_of(e.end, e.view(), w)).abs());
                if ds.min(de) <= 10.0 {
                    let h = if ds <= de { Handle::Start } else { Handle::End };
                    e.stop();
                    e.active = h;
                    self.drag = Some(Drag::Handle(h));
                } else {
                    e.jump(ui::time_at(x, e.view(), w));
                }
            }
            Some(Hit::Overview) => {
                let t = ui::time_at(x, (0.0, e.duration()), w);
                if e.is_zoomed() {
                    e.center_on(t);
                    self.drag = Some(Drag::Overview);
                } else {
                    e.jump(t);
                }
            }
            _ => return,
        }
        self.dirty = true;
    }

    /// `mods` matter for the step size of the − and + buttons.
    pub fn mouse_up(&mut self, x: f32, y: f32, mods: u8) {
        if self.drag.take().is_some() {
            self.pressed = None;
            return;
        }
        let pressed = self.pressed.take();
        if let Some(h) = self.hit(x, y).filter(|h| Some(*h) == pressed) {
            self.click(h, mods);
        }
    }

    /// `dy` > 0 scrolls up or zooms in; `dx` > 0 moves right. In wheel notches.
    pub fn wheel(&mut self, x: f32, dx: f64, dy: f64, shift: bool) {
        if self.prompt.is_some() {
            return;
        }
        match (self.screen, &mut self.editor) {
            (Screen::Library, _) => self.scroll(-dy as f32 * 84.0),
            (Screen::Editor, Some(e)) => {
                let view = e.view();
                let sideways = if shift { dx - dy } else { dx };
                if sideways != 0.0 {
                    e.pan(sideways * (view.1 - view.0) * 0.15);
                } else {
                    e.zoom(1.25f64.powf(dy), ui::time_at(x, view, self.size.0));
                }
            }
            _ => return,
        }
        self.dirty = true;
    }

    fn scroll(&mut self, by: f32) {
        let max = ui::max_scroll(self.library.items.len(), self.size.0, self.size.1);
        self.library.scroll = (self.library.scroll + by).clamp(0.0, max);
    }

    pub fn click(&mut self, h: Hit, mods: u8) {
        self.dirty = true;
        match h {
            Hit::Record => self.toggle_recording(),
            Hit::Pause => self.toggle_pause(),
            Hit::Hotkey if self.capturing => self.cancel_capture(),
            Hit::Hotkey => {
                self.clear_footer();
                if platform::hotkey_supported() {
                    self.capturing = true;
                    self.effects.push(Effect::BindHotkey(None));
                } else {
                    self.say(FooterKind::Info, "Make a shortcut in your system settings for: SystemAudioRecorder --toggle".into());
                }
            }
            Hit::FolderChange => self.effects.push(Effect::PickFolder(self.settings.folder.clone())),
            Hit::FolderOpen => {
                let _ = std::fs::create_dir_all(&self.settings.folder);
                self.effects.push(Effect::OpenFolder(self.settings.folder.clone()));
            }
            Hit::Format(f) => {
                self.settings.format = f;
                self.save_settings();
            }
            Hit::Bitrate(b) => {
                self.settings.bitrate = b;
                self.save_settings();
            }
            Hit::Tray => {
                self.settings.close_to_tray = !self.settings.close_to_tray;
                self.save_settings();
            }
            Hit::Startup => self.effects.push(Effect::SetStartup(!self.startup)),
            Hit::OpenLibrary => self.go(Screen::Library),
            Hit::AddShortcut => self.effects.push(Effect::CreateShortcut),
            Hit::Quit => self.effects.push(Effect::Quit),
            Hit::WelcomeShortcut => self.welcome.shortcut = !self.welcome.shortcut,
            Hit::WelcomeTray => self.welcome.tray = !self.welcome.tray,
            Hit::WelcomeStartup => self.welcome.startup = !self.welcome.startup,
            Hit::GetStarted => self.get_started(),
            Hit::Footer => {
                if let Some(p) = self.last_saved.clone().filter(|p| p.exists()) {
                    self.effects.push(Effect::Reveal(p));
                }
            }
            Hit::FooterTrim => {
                if let Some(p) = self.last_saved.clone() {
                    self.open_file(p);
                }
            }
            Hit::OpenFile => self.effects.push(Effect::PickFile(self.settings.folder.clone())),
            Hit::Row(i) => self.library.selected = Some(i),
            Hit::RowPlay(i) => self.play_row(i),
            Hit::RowTrim(i) => {
                if let Some(p) = self.row(i) {
                    self.open_file(p);
                }
            }
            Hit::RowRename(i) => self.begin_rename(i),
            Hit::RowDelete(i) => self.delete_row(i),
            Hit::RenameField | Hit::Wave | Hit::Overview => {}
            Hit::Back => self.back(),
            Hit::Nudge(h, dir) => self.nudge(h, dir, mods),
            Hit::Preview(h) => {
                if let Some(e) = &mut self.editor {
                    let from = if h == Handle::Start { e.start } else { (e.end - 3.0).max(e.start) };
                    e.play(from, e.end);
                }
            }
            Hit::PlayPause => {
                if let Some(e) = &mut self.editor {
                    e.toggle_play();
                }
            }
            Hit::SaveCopy => self.save(false),
            Hit::Replace => self.prompt = Some(Prompt::Replace),
            Hit::PromptYes | Hit::PromptNo => self.answer(h == Hit::PromptYes),
        }
    }

    fn get_started(&mut self) {
        self.settings.close_to_tray = self.welcome.tray;
        self.settings.welcomed = true;
        self.save_settings();
        self.go(Screen::Home);
        if self.welcome.shortcut {
            self.effects.push(Effect::CreateShortcut);
        }
        if self.welcome.startup != self.startup {
            self.effects.push(Effect::SetStartup(self.welcome.startup));
        }
    }

    fn answer(&mut self, yes: bool) {
        self.hover = None;
        match self.prompt.take() {
            Some(Prompt::Replace) if yes => self.save(true),
            _ => {}
        }
        self.dirty = true;
    }

    // ----------------------------------------------------- keyboard ----

    pub fn key(&mut self, k: Key, mods: u8) {
        self.dirty = true;
        if self.prompt.is_some() {
            match k {
                Key::Enter => self.answer(true),
                Key::Escape => self.answer(false),
                _ => {}
            }
        } else if self.library.rename.is_some() {
            self.rename_key(k);
        } else {
            match self.screen {
                Screen::Welcome if k == Key::Enter => self.get_started(),
                Screen::Welcome | Screen::Home => {}
                Screen::Library => self.library_key(k),
                Screen::Editor => self.editor_key(k, mods),
            }
        }
    }

    /// Typed text; only used while renaming.
    pub fn text(&mut self, s: &str) {
        let Some(f) = &mut self.library.rename else { return };
        for c in s.chars().filter(|c| !c.is_control()) {
            f.chars.insert(f.caret, c);
            f.caret += 1;
        }
        self.dirty = true;
    }

    /// Whether typed keys should arrive through `text`.
    pub fn typing(&self) -> bool {
        self.library.rename.is_some()
    }

    fn library_key(&mut self, k: Key) {
        let n = self.library.items.len();
        let sel = self.library.selected;
        let go = |i: usize| (n > 0).then(|| i.min(n - 1));
        match (k, sel) {
            (Key::Escape, _) => self.back(),
            (Key::Down, s) => self.library.selected = go(s.map_or(0, |i| i + 1)),
            (Key::Up, s) => self.library.selected = go(s.map_or(0, |i| i.saturating_sub(1))),
            (Key::Home, _) => self.library.selected = go(0),
            (Key::End, _) => self.library.selected = go(n),
            (Key::Space, Some(i)) => self.play_row(i),
            (Key::Enter, Some(i)) => self.click(Hit::RowTrim(i), 0),
            (Key::F2, Some(i)) => self.begin_rename(i),
            (Key::Delete, Some(i)) => self.delete_row(i),
            _ => {}
        }
        // Keep the selection in view.
        if let (Key::Up | Key::Down | Key::Home | Key::End, Some(i)) = (k, self.library.selected) {
            let row = 56.0;
            let page = n as f32 * row + 12.0 - ui::max_scroll(n, self.size.0, self.size.1);
            let y = i as f32 * row;
            self.library.scroll = self.library.scroll.clamp((y + row + 12.0 - page).max(0.0), y.max(0.0));
            self.scroll(0.0);
        }
    }

    fn editor_key(&mut self, k: Key, mods: u8) {
        let Some(e) = &mut self.editor else { return };
        let (a, b) = e.view();
        match k {
            Key::Plus => {
                let at = if (a..=b).contains(&e.playhead) { e.playhead } else { (a + b) / 2.0 };
                e.zoom(1.5, at);
            }
            Key::Minus => e.zoom(1.0 / 1.5, (a + b) / 2.0),
            Key::Zero => e.fit(),
            Key::Space => e.toggle_play(),
            Key::Left => {
                let h = e.active;
                self.nudge(h, -1, mods);
            }
            Key::Right => {
                let h = e.active;
                self.nudge(h, 1, mods);
            }
            Key::Tab => e.active = if e.active == Handle::Start { Handle::End } else { Handle::Start },
            Key::Escape => self.back(),
            _ => {}
        }
    }

    /// 0.1 s per step; Shift = 1 s, Ctrl = 0.01 s.
    fn nudge(&mut self, h: Handle, dir: i8, mods: u8) {
        let Some(e) = &mut self.editor else { return };
        let step = match mods {
            m if m & (CTRL | SUPER) != 0 => 0.01,
            m if m & SHIFT != 0 => 1.0,
            _ => 0.1,
        };
        e.stop();
        e.nudge(h, step * dir as f64);
        e.playhead = if h == Handle::Start { e.start } else { e.end };
    }

    // ------------------------------------------------ library rows ----

    fn row(&self, i: usize) -> Option<PathBuf> {
        self.library.items.get(i).map(|i| i.path.clone())
    }

    fn play_row(&mut self, i: usize) {
        let Some(p) = self.row(i) else { return };
        self.library.selected = Some(i);
        let same = self.library.playing(&p).is_some();
        self.library.player = None;
        if !same {
            let player = Player::start(&p, 0.0, f64::MAX);
            self.library.player = Some((p, player));
        }
    }

    fn delete_row(&mut self, i: usize) {
        let Some(p) = self.row(i) else { return };
        self.library.selected = Some(i);
        self.library.player = None;
        self.effects.push(Effect::Trash(p));
    }

    fn begin_rename(&mut self, i: usize) {
        let Some(item) = self.library.items.get(i) else { return };
        let chars: Vec<char> = item.name.chars().collect();
        self.library.selected = Some(i);
        self.library.rename = Some(TextField { caret: chars.len(), chars });
    }

    fn rename_key(&mut self, k: Key) {
        let Some(f) = &mut self.library.rename else { return };
        match k {
            Key::Enter => self.finish_rename(),
            Key::Escape => self.library.rename = None,
            Key::Left => f.caret = f.caret.saturating_sub(1),
            Key::Right => f.caret = (f.caret + 1).min(f.chars.len()),
            Key::Home | Key::Up => f.caret = 0,
            Key::End | Key::Down => f.caret = f.chars.len(),
            Key::Backspace if f.caret > 0 => {
                f.caret -= 1;
                f.chars.remove(f.caret);
            }
            Key::Delete if f.caret < f.chars.len() => {
                f.chars.remove(f.caret);
            }
            _ => {}
        }
    }

    fn finish_rename(&mut self) {
        let Some(f) = self.library.rename.take() else { return };
        let Some(i) = self.library.selected else { return };
        let Some(old) = self.row(i) else { return };
        self.library.player = None;
        self.dirty = true;
        match library::rename(&old, &f.chars.iter().collect::<String>()) {
            Ok(new) => {
                if self.last_saved.as_ref() == Some(&old) {
                    self.last_saved = Some(new.clone());
                }
                let item = &mut self.library.items[i];
                item.name = new.file_stem().unwrap_or_default().to_string_lossy().into_owned();
                item.path = new;
                self.clear_footer();
            }
            Err(e) => {
                // Keep what was typed so it can be corrected.
                self.library.rename = Some(f);
                self.say(FooterKind::Error, e);
            }
        }
    }

    // ------------------------------------------------------- saving ----

    fn save(&mut self, replace: bool) {
        if self.saving.is_some() {
            return;
        }
        if let Some(e) = &mut self.editor {
            e.stop();
            self.saving = Some(Save::start(e, replace));
            self.clear_footer();
        }
    }

    fn finish_saving(&mut self) {
        let Some(s) = self.saving.take() else { return };
        let replaced = s.replaces.clone();
        if replaced.is_some() {
            self.editor = None; // closes the file so it can be swapped
        }
        let r = s.complete();
        if let Some(p) = replaced.filter(|_| self.screen == Screen::Editor) {
            // Show the new version, or the untouched one if it failed.
            match Editor::open(p) {
                Ok(e) => self.editor = Some(e),
                Err(_) => self.go(self.came_from),
            }
        }
        match r {
            Ok(p) => {
                self.say(FooterKind::Success, format!("\u{2713}  Saved {}", file_name(&p)));
                self.last_saved = Some(p);
            }
            Err(e) => self.say(FooterKind::Error, e),
        }
    }
}

fn file_name(p: &Path) -> String {
    p.file_name().unwrap_or_default().to_string_lossy().into_owned()
}

/// `sar --record <seconds> [file]`: records without a window.
pub fn record_once(secs: f64, file: Option<PathBuf>) -> Result<PathBuf, String> {
    let s = Settings::load(&platform::config_dir().join("settings.ini"));
    let path = file.unwrap_or_else(|| library::free_path(&s.folder, "Recording", s.format.ext()));
    let format = Format::of(&path).filter(|f| platform::RECORD_FORMATS.contains(f)).ok_or("Unknown file type.")?;
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(|e| e.to_string())?;
    }
    let r = Recorder::start(path, format, s.bitrate)?;
    while r.seconds() < secs && !r.failed() {
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    let p = r.stop()?;
    formats::seconds(&p).ok_or("The recording can't be read back.")?;
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::{decode_all, music, TempDir};
    use crate::ui::canvas::{Align, Color, Font};

    /// Draws nothing, but remembers the text on screen.
    #[derive(Default)]
    struct Paper(Vec<String>);
    impl Canvas for Paper {
        fn fill(&mut self, r: Rect, _: f32, _: Color) {
            assert!(r.l.is_finite() && r.r.is_finite() && r.t.is_finite() && r.b.is_finite());
        }
        fn stroke(&mut self, _: Rect, _: f32, _: f32, _: Color) {}
        fn line(&mut self, _: (f32, f32), _: (f32, f32), _: f32, _: Color) {}
        fn polygon(&mut self, _: &[(f32, f32)], _: Color) {}
        fn text(&mut self, s: &str, _: Font, r: Rect, _: Color, _: Align) {
            assert!(r.r > r.l && r.b > r.t, "no room for {s:?}");
            self.0.push(s.into());
        }
        fn text_width(&mut self, s: &str, _: Font) -> f32 {
            s.chars().count() as f32 * 7.0
        }
        fn clip(&mut self, _: Option<Rect>) {}
    }

    struct Rig {
        app: App,
        d: TempDir,
    }

    impl Rig {
        fn new() -> Rig {
            let d = TempDir::new();
            let mut app = App::new(&d.file("cfg"), false, true);
            app.settings.welcomed = true;
            app.screen = Screen::Home;
            app.settings.folder = d.file("rec");
            app.visible = true;
            app.effects.clear();
            std::fs::create_dir_all(d.file("rec")).unwrap();
            Rig { app, d }
        }
        fn screen(&mut self) -> String {
            let mut p = Paper::default();
            self.app.paint(&mut p);
            p.0.join("|")
        }
        /// Clicks with the mouse, exactly where the thing is on screen.
        fn click(&mut self, h: Hit) {
            self.screen();
            let r = self.app.regions.iter().find(|r| r.1 == h).unwrap_or_else(|| panic!("{h:?} is not on screen")).0;
            // Rows are covered by their buttons in places; use a free spot.
            let (x, y) = if matches!(h, Hit::Row(_)) { (r.l + 2.0, r.t + 3.0) } else { (r.cx(), r.cy()) };
            self.app.mouse_move(x, y);
            self.app.mouse_down(x, y);
            self.app.mouse_up(x, y, 0);
        }
        fn settle(&mut self) {
            for _ in 0..2000 {
                self.app.tick();
                let a = &self.app;
                if !a.library.loader.busy() && a.saving.is_none() && a.editor.as_ref().is_none_or(|e| !e.busy()) {
                    return;
                }
                std::thread::sleep(std::time::Duration::from_millis(1));
            }
            panic!("never settled");
        }
        fn recording(&self, name: &str) -> PathBuf {
            let p = self.d.file("rec").join(name);
            let mut e = formats::create(&p, Format::of(&p).unwrap(), 0).unwrap();
            e.write(&music(96_000)).unwrap();
            e.finish().unwrap();
            p
        }
    }

    #[test]
    fn settings_can_be_clicked_and_are_kept() {
        let mut r = Rig::new();
        r.click(Hit::Format(Format::Mp3));
        r.click(Hit::Bitrate(320));
        r.click(Hit::Tray);
        r.click(Hit::Startup);
        r.click(Hit::FolderChange);
        assert_eq!(r.app.effects, [Effect::SetStartup(true), Effect::PickFolder(r.d.file("rec"))]);
        let again = App::new(&r.d.file("cfg"), false, true).settings;
        assert_eq!((again.format, again.bitrate, again.close_to_tray), (Format::Mp3, 320, true));
        r.click(Hit::Format(Format::Wav));
        r.screen();
        assert!(!r.app.regions.iter().any(|r| matches!(r.1, Hit::Bitrate(_))), "bitrate means nothing for WAV");
    }

    #[test]
    fn the_first_start_asks_once() {
        let mut r = Rig::new();
        r.app = App::new(&r.d.file("new"), false, true);
        r.app.effects.clear();
        assert!(r.screen().contains("Welcome"));
        let w = &r.app.welcome;
        assert_eq!((w.shortcut, w.tray, w.startup), (platform::SHORTCUT.is_some(), false, false));
        // Closed without an answer: ask again next time.
        r.app.save_settings();
        assert_eq!(App::new(&r.d.file("new"), false, true).screen, Screen::Welcome);
        r.click(Hit::WelcomeTray);
        r.click(Hit::WelcomeStartup);
        r.click(Hit::GetStarted);
        let mut want = vec![Effect::SetStartup(true)];
        if platform::SHORTCUT.is_some() {
            want.insert(0, Effect::CreateShortcut);
        }
        assert_eq!((r.app.screen, &r.app.effects), (Screen::Home, &want));
        let again = App::new(&r.d.file("new"), true, true);
        assert_eq!((again.screen, again.settings.close_to_tray), (Screen::Home, true));
    }

    #[test]
    fn the_first_start_without_extras_changes_nothing() {
        let mut r = Rig::new();
        r.app = App::new(&r.d.file("new"), false, true);
        r.app.effects.clear();
        if platform::SHORTCUT.is_some() {
            r.click(Hit::WelcomeShortcut);
        }
        r.app.key(Key::Enter, 0);
        assert!(r.app.screen == Screen::Home && r.app.effects.is_empty());
        r.app.close();
        assert_eq!(r.app.effects, [Effect::Quit]);
    }

    #[test]
    fn a_shortcut_can_still_be_added_later() {
        let mut r = Rig::new();
        r.screen();
        assert!(!r.app.regions.iter().any(|r| r.1 == Hit::AddShortcut), "there already is one");
        r.app.has_shortcut = false;
        r.screen();
        if platform::SHORTCUT.is_none() {
            assert!(!r.app.regions.iter().any(|r| r.1 == Hit::AddShortcut));
            return;
        }
        r.click(Hit::AddShortcut);
        assert_eq!(r.app.effects, [Effect::CreateShortcut]);
        r.app.shortcut_created(Err("No desktop".into()));
        assert!(r.screen().contains("ADD SHORTCUT"));
        r.app.shortcut_created(Ok(()));
        assert!(!r.screen().contains("ADD SHORTCUT"));
    }

    #[test]
    fn quit_is_not_the_tray() {
        let mut r = Rig::new();
        r.app.settings.close_to_tray = true;
        r.app.close();
        r.click(Hit::Quit);
        assert_eq!(r.app.effects, [Effect::Hide, Effect::Quit]);
    }

    #[test]
    fn choosing_a_hotkey() {
        if !platform::hotkey_supported() {
            return;
        }
        let mut r = Rig::new();
        let old = r.app.settings.hotkey;
        r.click(Hit::Hotkey);
        assert_eq!(r.app.effects.pop(), Some(Effect::BindHotkey(None)));
        r.app.capture(Hotkey { mods: SHIFT, code: 65 }, false);
        assert!(r.app.effects.is_empty() && r.app.footer_kind == FooterKind::Error);
        let new = Hotkey { mods: CTRL, code: 66 };
        r.app.capture(new, false);
        r.app.hotkey_bound(false);
        assert!(r.app.capturing && r.app.settings.hotkey == old);
        r.app.capture(new, false);
        r.app.hotkey_bound(true);
        assert!(!r.app.capturing && r.app.hotkey_ok && r.app.settings.hotkey == new);
        r.click(Hit::Hotkey);
        r.click(Hit::Hotkey);
        assert_eq!(r.app.effects.last(), Some(&Effect::BindHotkey(Some(new))));
    }

    #[test]
    fn library_plays_renames_and_deletes() {
        let mut r = Rig::new();
        r.recording("one.wav");
        r.recording("two.flac");
        r.click(Hit::OpenLibrary);
        r.settle();
        let s = r.screen();
        assert!(s.contains("one") && s.contains("two") && s.contains("0:02"), "{s}");

        let i = r.app.library.items.iter().position(|i| i.name == "one").unwrap();
        r.click(Hit::RowRename(i));
        for _ in 0..3 {
            r.app.key(Key::Backspace, 0);
        }
        r.app.text("two");
        r.app.key(Key::Enter, 0);
        assert!(r.d.file("rec/two.wav").exists(), "same name, other type is fine");
        r.click(Hit::RowRename(i));
        r.app.text("/");
        r.app.key(Key::Enter, 0);
        assert!(r.app.typing() && r.app.footer_kind == FooterKind::Error);
        r.app.key(Key::Escape, 0);
        assert!(!r.app.typing());

        r.click(Hit::RowDelete(i));
        let gone = r.d.file("rec/two.wav");
        assert_eq!(r.app.effects.last(), Some(&Effect::Trash(gone.clone())));
        r.app.trashed(&gone, Ok(()));
        assert_eq!(r.app.library.items.len(), 1);
        r.app.key(Key::Escape, 0);
        assert_eq!(r.app.screen, Screen::Home);
    }

    #[test]
    fn long_lists_scroll_and_follow_the_keyboard() {
        let mut r = Rig::new();
        for i in 0..40 {
            std::fs::write(r.d.file(&format!("rec/{i:02}.wav")), "x").unwrap();
        }
        r.click(Hit::OpenLibrary);
        r.settle();
        r.app.key(Key::End, 0);
        r.screen();
        assert!(r.app.regions.iter().any(|r| r.1 == Hit::Row(39)));
        assert!(!r.app.regions.iter().any(|r| r.1 == Hit::Row(0)));
        r.app.wheel(100.0, 0.0, 1000.0, false);
        assert_eq!(r.app.library.scroll, 0.0);
        r.app.key(Key::Home, 0);
        r.app.key(Key::Down, 0);
        assert_eq!((r.app.library.selected, r.app.library.scroll), (Some(1), 0.0));
    }

    #[test]
    fn trimming_with_the_mouse() {
        let mut r = Rig::new();
        let p = r.recording("a.flac");
        r.click(Hit::OpenLibrary);
        r.settle();
        r.click(Hit::RowTrim(0));
        r.settle();
        r.screen();
        let w = r.app.size.0;
        let x = |t: f64| ui::x_of(t, (0.0, 2.0), w);
        r.app.mouse_down(x(0.0), 200.0);
        r.app.mouse_move(x(0.5), 200.0);
        r.app.mouse_up(x(0.5), 200.0, 0);
        let e = r.app.editor.as_ref().unwrap();
        assert!((e.start - 0.5).abs() < 0.01);
        r.click(Hit::Nudge(Handle::End, -1));
        r.click(Hit::SaveCopy);
        assert!(r.screen().contains("Saving"));
        r.settle();
        let copy = decode_all(&r.d.file("rec/a (trimmed).flac")).len() as f64 / 96_000.0;
        assert!((copy - 1.4).abs() < 0.01, "{copy}");

        r.click(Hit::Replace);
        r.click(Hit::PromptNo);
        assert_eq!(formats::seconds(&p), Some(2.0));
        r.click(Hit::Replace);
        r.click(Hit::PromptYes);
        r.settle();
        assert!((formats::seconds(&p).unwrap() - 1.4).abs() < 0.01);
        assert!((r.app.editor.as_ref().unwrap().duration() - 1.4).abs() < 0.01);
        r.click(Hit::Back);
        assert_eq!(r.app.screen, Screen::Library);
    }

    #[test]
    fn quitting_while_saving_completes_the_file() {
        let mut r = Rig::new();
        let p = r.recording("a.wav");
        r.app.open_file(p);
        r.settle();
        r.click(Hit::SaveCopy);
        r.app.shut_down();
        assert_eq!(formats::seconds(&r.d.file("rec/a (trimmed).wav")), Some(2.0));
    }

    #[test]
    fn a_crashed_recording_shows_up_at_the_next_start() {
        let d = TempDir::new();
        let p = d.file("a.wav");
        let mut e = formats::create(&p, Format::Wav, 0).unwrap();
        e.write(&music(480_000)).unwrap();
        drop(e);
        CrashNote(d.file("cfg/recording.txt")).write(&p);
        let app = App::new(&d.file("cfg"), false, true);
        assert_eq!((app.footer.as_str(), app.can_trim_last()), ("Rescued a.wav", true));
        assert!(formats::seconds(&p).unwrap() > 9.0);
    }

    #[test]
    fn an_idle_app_does_nothing() {
        let mut r = Rig::new();
        r.screen();
        assert!(r.app.tick_ms().is_none() && !r.app.dirty);
    }
}
