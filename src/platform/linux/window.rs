//! The window and event loop: passes events to `App` and carries out the
//! effects it asks for.

use std::io::Write;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicI32, Ordering::Relaxed};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use ksni::blocking::Handle;
use x11rb::connection::{Connection, RequestConnection};
use x11rb::protocol::xproto::*;
use x11rb::protocol::Event;
use x11rb::rust_connection::RustConnection;
use x11rb::wrapper::ConnectionExt as _;

use super::canvas::Gfx;
use super::keys::{self, Layout};
use super::shell::{self, Picked, State, Tray};
use crate::app::{App, Effect, FooterKind, Hit, Key};
use crate::platform::unix::{listen, single_instance};
use crate::settings::{Hotkey, SHIFT};
use crate::ui::canvas::Rect;
use crate::ui::{fmt_clock, BG, MIN_H, MIN_W};
use crate::Start;

type Error = Box<dyn std::error::Error>;
type Job = Box<dyn FnOnce(&mut Win) + Send>;

x11rb::atom_manager! {
    Atoms: AtomsCookie {
        UTF8_STRING,
        WM_CHANGE_STATE,
        WM_DELETE_WINDOW,
        WM_PROTOCOLS,
        _GTK_THEME_VARIANT,
        _NET_ACTIVE_WINDOW,
        _NET_WM_ICON,
        _NET_WM_NAME,
        _NET_WM_PID,
        _NET_WM_STATE,
        _NET_WM_STATE_MAXIMIZED_HORZ,
        _NET_WM_STATE_MAXIMIZED_VERT,
        TEXT_URI_LIST: b"text/uri-list",
        XdndActionCopy,
        XdndAware,
        XdndDrop,
        XdndFinished,
        XdndPosition,
        XdndSelection,
        XdndStatus,
    }
}

/// Lets other threads do something in the window's thread.
#[derive(Clone)]
pub struct Remote {
    jobs: Sender<Job>,
    wake: Arc<UnixStream>,
}

impl Remote {
    pub fn run(&self, f: impl FnOnce(&mut Win) + Send + 'static) {
        let _ = self.jobs.send(Box::new(f));
        let _ = (&*self.wake).write(&[1]);
    }
}

static WAKE: AtomicI32 = AtomicI32::new(-1);
static STOP: AtomicBool = AtomicBool::new(false);

/// Logging off or Ctrl+C: complete the recording before leaving.
extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Relaxed);
    unsafe { libc::write(WAKE.load(Relaxed), [1u8].as_ptr() as _, 1) };
}

pub struct Win {
    pub app: App,
    /// A panel is showing the tray icon.
    pub tray_shown: bool,
    /// The window is put away and only the tray icon leads back to it.
    hidden: bool,
    /// Launched in the background; the panel may still be starting too.
    waiting: bool,
    conn: RustConnection,
    root: Window,
    id: Window,
    gc: Gcontext,
    depth: u8,
    atoms: Atoms,
    cursors: [Cursor; 3],
    cursor: usize,
    gfx: Gfx,
    layout: Layout,
    tray: Option<Handle<Tray>>,
    remote: Remote,
    hotkey: Option<Hotkey>,
    grabbed: Option<u8>,
    /// When the hotkey was last let go, to recognise key repeat.
    released: Option<u32>,
    held: bool,
    dragged_from: Window,
    quit: bool,
}

pub fn run(start: Start) {
    let dir = super::config_dir();
    let _ = std::fs::create_dir_all(&dir);
    let socket = std::env::var_os("XDG_RUNTIME_DIR").map_or(dir, PathBuf::from).join("system-audio-recorder.sock");
    let Some(listener) = single_instance(&socket, &start) else { return };
    let result = Win::open(&start).and_then(|(mut w, jobs, wake)| {
        let r = w.remote.clone();
        listen(listener, move |s| r.run(|w| w.act(s, true)));
        w.act(start, false);
        w.event_loop(&jobs, &wake)
    });
    let _ = std::fs::remove_file(&socket);
    if let Err(e) = result {
        eprintln!("System Audio Recorder: {e}");
        std::process::exit(1);
    }
}

impl Win {
    fn open(start: &Start) -> Result<(Win, Receiver<Job>, UnixStream), Error> {
        let (conn, screen) = x11rb::connect(None).map_err(|e| format!("Could not open a window: {e}. On Wayland, XWayland is needed."))?;
        let atoms = Atoms::new(&conn)?.reply()?;
        let s = &conn.setup().roots[screen];
        let (root, depth, visual) = (s.root, s.root_depth, s.root_visual);
        let db = x11rb::resource_manager::new_from_default(&conn)?;
        let dpi = db.get_value::<f32>("Xft.dpi", "").ok().flatten().unwrap_or(96.0);
        let scale = (dpi / 96.0).clamp(1.0, 4.0);
        let mut gfx = Gfx::new(scale)?;

        let app = App::new(&super::config_dir(), shell::startup_enabled(), shell::shortcut_exists());
        let units = |v: u32, min: f32| ((v as f32).max(min) * scale).round();
        let (w, h) = (units(app.settings.window_w, MIN_W), units(app.settings.window_h, MIN_H));
        // Never larger than the screen.
        let (w, h) = (w.min(s.width_in_pixels as f32) as u16, h.min(s.height_in_pixels as f32) as u16);
        gfx.resize(w as usize, h as usize);

        let id = conn.generate_id()?;
        let events = EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::KEY_PRESS | EventMask::BUTTON_PRESS | EventMask::BUTTON_RELEASE | EventMask::POINTER_MOTION | EventMask::LEAVE_WINDOW | EventMask::FOCUS_CHANGE;
        let aux = CreateWindowAux::new().background_pixel(BG).bit_gravity(Gravity::NORTH_WEST).event_mask(events);
        conn.create_window(depth, id, root, 0, 0, w, h, 0, WindowClass::INPUT_OUTPUT, visual, &aux)?.check()?;
        let gc = conn.generate_id()?;
        conn.create_gc(gc, id, &CreateGCAux::new().graphics_exposures(0))?;

        let title = b"System Audio Recorder";
        conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_NAME, AtomEnum::STRING, title)?;
        conn.change_property8(PropMode::REPLACE, id, atoms._NET_WM_NAME, atoms.UTF8_STRING, title)?;
        conn.change_property8(PropMode::REPLACE, id, AtomEnum::WM_CLASS, AtomEnum::STRING, b"SystemAudioRecorder\0SystemAudioRecorder\0")?;
        conn.change_property8(PropMode::REPLACE, id, atoms._GTK_THEME_VARIANT, atoms.UTF8_STRING, b"dark")?;
        conn.change_property32(PropMode::REPLACE, id, atoms.WM_PROTOCOLS, AtomEnum::ATOM, &[atoms.WM_DELETE_WINDOW])?;
        conn.change_property32(PropMode::REPLACE, id, atoms._NET_WM_PID, AtomEnum::CARDINAL, &[std::process::id()])?;
        conn.change_property32(PropMode::REPLACE, id, atoms.XdndAware, AtomEnum::ATOM, &[5])?;
        let mut hints = x11rb::properties::WmSizeHints::new();
        hints.min_size = Some(((MIN_W * scale) as i32, (MIN_H * scale) as i32));
        hints.set_normal_hints(&conn, id)?;
        const ICON: usize = 64;
        let mut icon = vec![ICON as u32; 2];
        let picture = gfx.icon(ICON, |c| crate::ui::draw_logo(c, Rect { l: 0.0, t: 0.0, r: ICON as f32, b: ICON as f32 }));
        icon.extend(picture.chunks(4).map(|p| u32::from_be_bytes([p[0], p[1], p[2], p[3]])));
        conn.change_property32(PropMode::REPLACE, id, atoms._NET_WM_ICON, AtomEnum::CARDINAL, &icon)?;
        if app.settings.maximized {
            let max = [atoms._NET_WM_STATE_MAXIMIZED_HORZ, atoms._NET_WM_STATE_MAXIMIZED_VERT];
            conn.change_property32(PropMode::REPLACE, id, atoms._NET_WM_STATE, AtomEnum::ATOM, &max)?;
        }
        let pointers = x11rb::cursor::Handle::new(&conn, screen, &db)?.reply()?;
        let mut cursors = [x11rb::NONE; 3];
        for (c, name) in cursors.iter_mut().zip(["left_ptr", "hand2", "xterm"]) {
            *c = pointers.load_cursor(&conn, name).unwrap_or(x11rb::NONE);
        }
        let layout = Layout::load(&conn)?;

        let (wake, waker) = UnixStream::pair()?;
        wake.set_nonblocking(true)?;
        waker.set_nonblocking(true)?;
        WAKE.store(waker.as_raw_fd(), Relaxed);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            unsafe { libc::signal(s, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t) };
        }
        let (tx, jobs) = channel();
        let remote = Remote { jobs: tx, wake: Arc::new(waker) };
        let tray = Tray::start(remote.clone(), &gfx);
        let tray_shown = tray.is_some();

        let mut win = Win { app, tray_shown, hidden: true, waiting: false, conn, root, id, gc, depth, atoms, cursors, cursor: usize::MAX, gfx, layout, tray, remote, hotkey: None, grabbed: None, released: None, held: false, dragged_from: 0, quit: false };
        win.app.resized(w as f32 / scale, h as f32 / scale);
        win.update_tray();
        if !start.hidden || start.file.is_some() {
            win.show()?;
        } else {
            // Give the panel a moment to appear before deciding there is none.
            win.waiting = true;
            let r = win.remote.clone();
            std::thread::spawn(move || {
                std::thread::sleep(Duration::from_secs(20));
                r.run(|w| {
                    w.waiting = false;
                    if !w.tray_shown {
                        w.tray_lost();
                    }
                });
            });
        }
        Ok((win, jobs, wake))
    }

    /// What a launch, or a later one, asks for.
    fn act(&mut self, s: Start, again: bool) {
        if again && !s.toggle {
            self.app.effects.push(Effect::Show);
        }
        if s.toggle {
            self.app.toggle_recording();
        }
        if let Some(f) = s.file {
            self.app.open_file(f);
        }
    }

    fn event_loop(&mut self, jobs: &Receiver<Job>, wake: &UnixStream) -> Result<(), Error> {
        let mut last_tick = Instant::now();
        let result = loop {
            if let Err(e) = self.step(jobs, wake, &mut last_tick) {
                break Err(e);
            }
            if self.quit || STOP.load(Relaxed) {
                break Ok(());
            }
        };
        // Also when the connection broke: never lose a recording.
        if result.is_ok() {
            let max = self.maximized();
            self.app.remember_window(max);
        }
        self.app.shut_down();
        if let Some(t) = self.tray.take() {
            t.shutdown().wait();
        }
        result
    }

    fn step(&mut self, jobs: &Receiver<Job>, mut wake: &UnixStream, last_tick: &mut Instant) -> Result<(), Error> {
        while let Some(e) = self.conn.poll_for_event()? {
            self.handle(e)?;
        }
        let _ = std::io::Read::read(&mut wake, &mut [0; 64]);
        while let Ok(job) = jobs.try_recv() {
            job(self);
        }
        let period = self.app.tick_ms().map(|ms| Duration::from_millis(ms as u64));
        if period.is_some_and(|p| last_tick.elapsed() >= p) {
            *last_tick = Instant::now();
            self.app.tick();
        }
        while !self.app.effects.is_empty() {
            for e in std::mem::take(&mut self.app.effects) {
                self.carry_out(e)?;
            }
        }
        if self.quit {
            return Ok(());
        }
        if self.app.visible {
            if let Some(part) = self.app.damage() {
                self.app.paint(&mut self.gfx.painter(part));
                self.send_picture(part)?;
            }
            let c = match self.app.hover {
                Some(Hit::RenameField) => 2,
                Some(Hit::Row(_)) | None => 0,
                _ => 1,
            };
            if c != self.cursor {
                self.cursor = c;
                self.conn.change_window_attributes(self.id, &ChangeWindowAttributesAux::new().cursor(self.cursors[c]))?;
            }
        }
        self.conn.flush()?;
        // Requests above may have read events along with their answers.
        if let Some(e) = self.conn.poll_for_event()? {
            return self.handle(e);
        }
        let timeout = match self.app.tick_ms() {
            Some(ms) => Duration::from_millis(ms as u64).saturating_sub(last_tick.elapsed()).as_millis() as i32 + 1,
            None => -1,
        };
        let mut fds = [self.conn.stream().as_raw_fd(), wake.as_raw_fd()].map(|fd| libc::pollfd { fd, events: libc::POLLIN, revents: 0 });
        unsafe { libc::poll(fds.as_mut_ptr(), 2, timeout) };
        Ok(())
    }

    /// Copies part of the picture to the window.
    fn send_picture(&self, part: Rect) -> Result<(), Error> {
        let a = self.gfx.area(part);
        let (w, stride) = (a.r.saturating_sub(a.l), self.gfx.w * 4);
        if w == 0 {
            return Ok(());
        }
        let rows = ((self.conn.maximum_request_bytes().min(1 << 20) - 64) / (w * 4)).max(1);
        let mut y = a.t;
        while y < a.b {
            let n = rows.min(a.b - y);
            let data: Vec<u8> = (y..y + n).flat_map(|y| &self.gfx.px[y * stride + a.l * 4..y * stride + a.r * 4]).copied().collect();
            self.conn.put_image(ImageFormat::Z_PIXMAP, self.id, self.gc, w as u16, n as u16, a.l as i16, y as i16, 0, self.depth, &data)?;
            y += n;
        }
        Ok(())
    }

    // -------------------------------------------------------- events ----

    fn handle(&mut self, e: Event) -> Result<(), Error> {
        let scale = self.gfx.scale;
        let at = |x: i16, y: i16| (x as f32 / scale, y as f32 / scale);
        match e {
            Event::Expose(e) => {
                let u = |v: u16| v as f32 / scale;
                self.send_picture(Rect { l: u(e.x), t: u(e.y), r: u(e.x + e.width), b: u(e.y + e.height) })?;
            }
            Event::ConfigureNotify(e) if (e.width as usize, e.height as usize) != (self.gfx.w, self.gfx.h) => {
                self.gfx.resize(e.width as usize, e.height as usize);
                self.app.resized(e.width as f32 / scale, e.height as f32 / scale);
            }
            Event::MapNotify(_) => {
                self.app.visible = true;
                self.app.dirty = true;
            }
            Event::UnmapNotify(_) => self.app.visible = false,
            Event::MotionNotify(e) => {
                let (x, y) = at(e.event_x, e.event_y);
                self.app.mouse_move(x, y);
            }
            Event::LeaveNotify(e) if e.mode == NotifyMode::NORMAL => self.app.mouse_leave(),
            Event::ButtonPress(e) => {
                let (x, y) = at(e.event_x, e.event_y);
                let shift = keys::mods(e.state.into()) & SHIFT != 0;
                match e.detail {
                    1 => self.app.mouse_down(x, y),
                    4 => self.app.wheel(x, 0.0, 1.0, shift),
                    5 => self.app.wheel(x, 0.0, -1.0, shift),
                    6 => self.app.wheel(x, -1.0, 0.0, shift),
                    7 => self.app.wheel(x, 1.0, 0.0, shift),
                    _ => {}
                }
            }
            Event::ButtonRelease(e) if e.detail == 1 => {
                let (x, y) = at(e.event_x, e.event_y);
                self.app.mouse_up(x, y, keys::mods(e.state.into()));
            }
            Event::KeyPress(e) if Some(e.detail) == self.grabbed && e.event == self.root => {
                // Holding a key sends release and press pairs with one time.
                let repeat = self.held && self.released.is_none_or(|t| t == e.time);
                self.held = true;
                self.released = None;
                if !repeat {
                    self.app.toggle_recording();
                }
            }
            Event::KeyRelease(e) if Some(e.detail) == self.grabbed => self.released = Some(e.time),
            Event::KeyPress(e) => self.key(e.detail, e.state.into()),
            Event::FocusOut(e) if e.mode == NotifyMode::NORMAL => self.app.cancel_capture(),
            Event::MappingNotify(e) if e.request != Mapping::POINTER => {
                self.layout = Layout::load(&self.conn)?;
                if let Some(h) = self.hotkey {
                    let ok = self.grab(Some(h))?;
                    self.app.hotkey_ok = ok;
                    self.app.dirty = true;
                }
            }
            Event::ClientMessage(e) => self.message(e)?,
            Event::SelectionNotify(e) if e.property != x11rb::NONE => {
                let r = self.conn.get_property(true, self.id, e.property, AtomEnum::ANY, 0, 1 << 16)?.reply()?;
                let file = shell::dropped_file(&r.value);
                self.reply_to_drag(self.atoms.XdndFinished, [self.id, file.is_some() as u32, self.atoms.XdndActionCopy, 0, 0])?;
                if let Some(f) = file {
                    self.app.open_file(f);
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn key(&mut self, code: u8, state: u16) {
        let mods = keys::mods(state);
        if self.app.capturing {
            let sym = self.layout.plain(code);
            match sym {
                0xFF1B => self.app.cancel_capture(),
                s if keys::is_modifier(s) => {}
                s => self.app.capture(Hotkey { mods, code: s }, keys::is_special(s)),
            }
            return;
        }
        // While typing, these are characters.
        let k = keys::key(self.layout.sym(code, state)).filter(|k| !(self.app.typing() && matches!(k, Key::Space | Key::Plus | Key::Minus | Key::Zero)));
        if let Some(k) = k {
            self.app.key(k, mods);
        } else if let Some(c) = self.layout.text(code, state) {
            self.app.text(&c.to_string());
        }
    }

    fn message(&mut self, e: ClientMessageEvent) -> Result<(), Error> {
        let d = e.data.as_data32();
        let a = self.atoms;
        if e.type_ == a.WM_PROTOCOLS && d[0] == a.WM_DELETE_WINDOW {
            self.app.close();
        } else if e.type_ == a.XdndPosition {
            self.dragged_from = d[0];
            self.reply_to_drag(a.XdndStatus, [self.id, 1, 0, 0, a.XdndActionCopy])?;
        } else if e.type_ == a.XdndDrop {
            self.dragged_from = d[0];
            self.conn.convert_selection(self.id, a.XdndSelection, a.TEXT_URI_LIST, a.XdndSelection, d[2])?;
        }
        Ok(())
    }

    fn reply_to_drag(&self, what: Atom, data: [u32; 5]) -> Result<(), Error> {
        let to = self.dragged_from;
        self.conn.send_event(false, to, EventMask::NO_EVENT, ClientMessageEvent::new(32, to, what, data))?;
        Ok(())
    }

    // ------------------------------------------------------- effects ----

    fn carry_out(&mut self, e: Effect) -> Result<(), Error> {
        match e {
            Effect::Show => self.show()?,
            Effect::Hide => {
                let max = self.maximized();
                self.app.remember_window(max);
                if self.tray_shown {
                    self.hidden = true;
                    self.conn.unmap_window(self.id)?;
                } else {
                    // Without a tray icon there would be no way back.
                    self.minimize()?;
                }
            }
            Effect::Quit => self.quit = true,
            Effect::BindHotkey(h) => {
                let ok = self.grab(h)?;
                if h.is_some() {
                    self.app.hotkey_bound(ok);
                }
            }
            Effect::PickFolder(from) => self.pick(from, true, |w, p| w.app.folder_picked(p)),
            Effect::PickFile(from) => self.pick(from, false, |w, p| w.app.open_file(p)),
            Effect::OpenFolder(p) => shell::open_folder(&p),
            Effect::Reveal(p) => shell::reveal(&p),
            Effect::Trash(p) => {
                let r = shell::trash(&p);
                self.app.trashed(&p, r);
            }
            Effect::Tray => self.update_tray(),
            Effect::Notify(title, body) => shell::notify(&title, &body),
            Effect::SetStartup(on) => {
                if let Err(e) = shell::set_startup(on) {
                    self.app.say(FooterKind::Error, e);
                }
                self.app.startup_changed(shell::startup_enabled());
            }
            Effect::CreateShortcut => self.app.shortcut_created(shell::create_shortcut()),
        }
        Ok(())
    }

    fn pick(&self, from: PathBuf, folder: bool, then: fn(&mut Win, PathBuf)) {
        let r = self.remote.clone();
        std::thread::spawn(move || match shell::pick(&from, folder) {
            Picked::Path(p) => r.run(move |w| then(w, p)),
            Picked::Cancelled => {}
            Picked::NoDialog => r.run(|w| w.app.say(FooterKind::Error, "Install zenity or kdialog to choose files here.".into())),
        });
    }

    fn show(&mut self) -> Result<(), Error> {
        self.hidden = false;
        self.conn.map_window(self.id)?;
        self.to_window_manager(self.atoms._NET_ACTIVE_WINDOW, [2, x11rb::CURRENT_TIME, 0, 0, 0])
    }

    fn minimize(&mut self) -> Result<(), Error> {
        self.to_window_manager(self.atoms.WM_CHANGE_STATE, [3, 0, 0, 0, 0])
    }

    /// The panel went away: keep a hidden window reachable.
    pub fn tray_lost(&mut self) {
        self.tray_shown = false;
        if self.hidden && !self.waiting {
            self.hidden = false;
            let _ = self.conn.map_window(self.id);
            let _ = self.minimize();
        }
    }

    fn to_window_manager(&self, what: Atom, data: [u32; 5]) -> Result<(), Error> {
        let e = ClientMessageEvent::new(32, self.id, what, data);
        self.conn.send_event(false, self.root, EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY, e)?;
        Ok(())
    }

    fn maximized(&self) -> bool {
        let read = || -> Result<Vec<u32>, Error> { Ok(self.conn.get_property(false, self.id, self.atoms._NET_WM_STATE, AtomEnum::ATOM, 0, 64)?.reply()?.value32().into_iter().flatten().collect()) };
        read().is_ok_and(|s| s.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_VERT) && s.contains(&self.atoms._NET_WM_STATE_MAXIMIZED_HORZ))
    }

    /// Claims the hotkey, letting go of the previous one. False if another
    /// program has it or the keyboard lacks the key.
    fn grab(&mut self, h: Option<Hotkey>) -> Result<bool, Error> {
        if let Some(code) = self.grabbed.take() {
            self.conn.ungrab_key(code, self.root, ModMask::ANY)?;
        }
        self.hotkey = h;
        self.held = false;
        self.released = None;
        let (Some(h), true) = (h, super::hotkey_supported()) else { return Ok(false) };
        let Some(code) = self.layout.code_of(h.code) else { return Ok(false) };
        for lock in keys::LOCKS {
            let mask = keys::mask(h.mods) | ModMask::from(lock);
            if self.conn.grab_key(false, self.root, mask, code, GrabMode::ASYNC, GrabMode::ASYNC)?.check().is_err() {
                self.conn.ungrab_key(code, self.root, ModMask::ANY)?;
                return Ok(false);
            }
        }
        self.grabbed = Some(code);
        Ok(true)
    }

    fn update_tray(&self) {
        let Some(t) = &self.tray else { return };
        let (state, tip) = match &self.app.recorder {
            Some(r) if r.is_paused() => (State::Paused, format!("Paused at {}", fmt_clock(r.seconds()))),
            Some(r) => (State::Recording, format!("Recording {}", fmt_clock(r.seconds()))),
            None if super::hotkey_supported() => (State::Ready, format!("Ready ({})", self.app.settings.hotkey.label())),
            None => (State::Ready, "Ready".into()),
        };
        t.update(|t| {
            t.state = state;
            t.tip = tip;
        });
    }
}
