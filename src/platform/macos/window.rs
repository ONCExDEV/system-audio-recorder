//! The window, menu bar icon and event handling: passes events to `App` and
//! carries out the effects it asks for.

use std::cell::RefCell;
use std::ffi::c_void;
use std::path::PathBuf;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{AnyObject, ProtocolObject, Sel};
use objc2::{define_class, msg_send, sel, MainThreadMarker, MainThreadOnly};
use objc2_app_kit::*;
use objc2_foundation::*;

use super::canvas::{color, symbol, Fonts, Painter};
use super::{keys, shell};
use crate::app::{App, Effect, FooterKind, Hit, Key};
use crate::platform::unix::{listen, single_instance};
use crate::settings::{Hotkey, ALT, CTRL, SHIFT, SUPER};
use crate::ui::canvas::{rgb, Rect};
use crate::ui::{fmt_clock, BG, MIN_H, MIN_W};
use crate::Start;

struct State {
    app: App,
    fonts: Fonts,
    window: Retained<NSWindow>,
    view: Retained<View>,
    status: Retained<NSStatusItem>,
    controller: Retained<Controller>,
    timer: Option<Retained<NSTimer>>,
    period: Option<u32>,
    hotkey: Option<keys::Claimed>,
    /// Recording and paused, as last shown in the menu bar.
    shown: Option<(bool, bool)>,
    cursor: usize,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs `f` on the app and then does what it asked for. Effects run after
/// the borrow ends, because dialogs and window calls cause new events.
fn with<R: Default>(f: impl FnOnce(&mut State) -> R) -> R {
    let mtm = MainThreadMarker::new().expect("events arrive on the main thread");
    let (r, effects) = STATE.with(|s| {
        let Ok(mut s) = s.try_borrow_mut() else { return Default::default() };
        let Some(s) = s.as_mut() else { return Default::default() };
        let r = f(s);
        if let Some(part) = s.app.damage() {
            s.view.setNeedsDisplayInRect(super::canvas::rect(part));
        }
        let want = s.app.tick_ms();
        if want != s.period {
            s.period = want;
            if let Some(t) = s.timer.take() {
                t.invalidate();
            }
            s.timer = want.map(|ms| unsafe {
                let b = RcBlock::new(|_| tick());
                let t = NSTimer::timerWithTimeInterval_repeats_block(ms as f64 / 1000.0, true, &b);
                // Lets the system combine wake-ups, which saves battery.
                t.setTolerance(ms as f64 / 10_000.0);
                // Also while a menu is open or the window is being resized.
                NSRunLoop::mainRunLoop().addTimer_forMode(&t, NSRunLoopCommonModes);
                t
            });
        }
        let c = match s.app.hover {
            Some(Hit::RenameField) => 2,
            Some(Hit::Row(_)) | None => 0,
            _ => 1,
        };
        if c != s.cursor {
            s.cursor = c;
            set_cursor(c);
        }
        (r, std::mem::take(&mut s.app.effects))
    });
    for e in effects {
        carry_out(mtm, e);
    }
    r
}

/// Apart from `with`, which would otherwise contain a version of itself.
fn tick() {
    with(|s| s.app.tick());
}

fn set_cursor(c: usize) {
    match c {
        1 => NSCursor::pointingHandCursor(),
        2 => NSCursor::IBeamCursor(),
        _ => NSCursor::arrowCursor(),
    }
    .set();
}

fn window() -> Option<Retained<NSWindow>> {
    STATE.with(|s| s.try_borrow().ok()?.as_ref().map(|s| s.window.clone()))
}

fn carry_out(mtm: MainThreadMarker, e: Effect) {
    let ns = NSApplication::sharedApplication(mtm);
    match e {
        Effect::Show => {
            let Some(w) = window() else { return };
            ns.setActivationPolicy(NSApplicationActivationPolicy::Regular);
            if w.isMiniaturized() {
                w.deminiaturize(None);
            }
            w.makeKeyAndOrderFront(None);
            #[allow(deprecated)]
            ns.activateIgnoringOtherApps(true);
            with(|s| {
                s.app.visible = true;
                s.app.dirty = true;
            });
        }
        Effect::Hide => {
            let Some(w) = window() else { return };
            w.orderOut(None);
            // Leaves the Dock; the menu bar icon stays.
            ns.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
            with(|s| {
                s.app.visible = false;
                s.app.remember_window(false);
            });
        }
        Effect::Quit => ns.terminate(None),
        Effect::BindHotkey(h) => with(|s| {
            s.hotkey = None;
            if let Some(h) = h {
                s.hotkey = keys::Claimed::new(h);
                let ok = s.hotkey.is_some();
                s.app.hotkey_bound(ok);
            }
        }),
        Effect::PickFolder(from) => {
            if let Some(p) = shell::pick(mtm, &from, true) {
                with(|s| s.app.folder_picked(p));
            }
        }
        Effect::PickFile(from) => {
            if let Some(p) = shell::pick(mtm, &from, false) {
                with(|s| s.app.open_file(p));
            }
        }
        Effect::OpenFolder(p) => shell::open_folder(&p),
        Effect::Reveal(p) => shell::reveal(&p),
        Effect::Trash(p) => {
            let r = shell::trash(&p);
            with(|s| s.app.trashed(&p, r));
        }
        Effect::Tray => with(|s| s.update_status(mtm)),
        Effect::Notify(title, body) => shell::notify(&title, &body),
        Effect::SetStartup(on) => {
            let r = shell::set_startup(on);
            with(|s| {
                if let Err(e) = r {
                    s.app.say(FooterKind::Error, e);
                }
                s.app.startup_changed(shell::startup_enabled());
            });
        }
        // Not offered on a Mac.
        Effect::CreateShortcut => with(|s| s.app.shortcut_created(Err("Move the app to the Applications folder instead.".into()))),
    }
}

impl State {
    fn update_status(&mut self, mtm: MainThreadMarker) {
        let r = self.app.recorder.as_ref();
        let now = (r.is_some(), r.is_some_and(|r| r.is_paused()));
        let Some(button) = self.status.button(mtm) else { return };
        let tip = match r {
            Some(r) if now.1 => format!("Paused at {}", fmt_clock(r.seconds())),
            Some(r) => format!("Recording {}", fmt_clock(r.seconds())),
            None => format!("Ready ({})", self.app.settings.hotkey.label()),
        };
        button.setToolTip(Some(&NSString::from_str(&format!("System Audio Recorder - {tip}"))));
        if self.shown == Some(now) {
            return;
        }
        self.shown = Some(now);
        let (name, tint) = match now {
            (true, false) => ("record.circle.fill", Some(0xEF4444)),
            (true, true) => ("pause.circle.fill", Some(0xFBBF24)),
            _ => ("waveform", None),
        };
        match symbol(name) {
            Some(i) => button.setImage(Some(&i)),
            None => button.setTitle(&NSString::from_str(if now.0 { "REC" } else { "SAR" })),
        }
        button.setContentTintColor(tint.map(|c| color(rgb(c))).as_deref());

        let menu = NSMenu::new(mtm);
        let add = |title: &str, action: Sel| item(mtm, &menu, title, action, "", Some(&self.controller));
        add(if now.0 { "Stop Recording" } else { "Start Recording" }, sel!(toggleRecording:));
        if now.0 {
            add(if now.1 { "Resume" } else { "Pause" }, sel!(togglePause:));
        }
        add("Open App", sel!(openApp:));
        add("Open Recordings Folder", sel!(openFolder:));
        menu.addItem(&NSMenuItem::separatorItem(mtm));
        add("Quit SAR", sel!(quitApp:));
        self.status.setMenu(Some(&menu));
    }
}

fn item(mtm: MainThreadMarker, menu: &NSMenu, title: &str, action: Sel, key: &str, target: Option<&Controller>) {
    unsafe {
        let i = NSMenuItem::initWithTitle_action_keyEquivalent(NSMenuItem::alloc(mtm), &NSString::from_str(title), Some(action), &NSString::from_str(key));
        i.setTarget(target.map(|t| t as &AnyObject));
        menu.addItem(&i);
    }
}

// ---------------------------------------------------------- controller ----

define_class!(
    /// Hears from the application, the window and the menus.
    #[unsafe(super(NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "SARController"]
    struct Controller;

    unsafe impl NSObjectProtocol for Controller {}

    unsafe impl NSApplicationDelegate for Controller {
        #[unsafe(method(applicationShouldHandleReopen:hasVisibleWindows:))]
        fn reopen(&self, _app: &NSApplication, _visible: bool) -> bool {
            with(|s| s.app.effects.push(Effect::Show));
            true
        }
        #[unsafe(method(application:openURLs:))]
        fn open_urls(&self, _app: &NSApplication, urls: &NSArray<NSURL>) {
            if let Some(p) = urls.firstObject().and_then(|u| u.path()) {
                with(|s| {
                    s.app.effects.push(Effect::Show);
                    s.app.open_file(PathBuf::from(p.to_string()));
                });
            }
        }
        // Also when logging out: complete the recording first.
        #[unsafe(method(applicationWillTerminate:))]
        fn will_terminate(&self, _n: &NSNotification) {
            with(|s| {
                if s.app.visible {
                    s.app.remember_window(false);
                }
                s.app.shut_down();
                s.app.effects.clear();
            });
            let _ = std::fs::remove_file(socket());
        }
    }

    unsafe impl NSWindowDelegate for Controller {
        #[unsafe(method(windowShouldClose:))]
        fn should_close(&self, _w: &NSWindow) -> bool {
            with(|s| s.app.close());
            false
        }
        #[unsafe(method(windowDidMiniaturize:))]
        fn miniaturized(&self, _n: &NSNotification) {
            with(|s| s.app.visible = false);
        }
        #[unsafe(method(windowDidDeminiaturize:))]
        fn deminiaturized(&self, _n: &NSNotification) {
            with(|s| {
                s.app.visible = true;
                s.app.dirty = true;
            });
        }
        #[unsafe(method(windowDidResignKey:))]
        fn resigned(&self, _n: &NSNotification) {
            with(|s| s.app.cancel_capture());
        }
    }

    impl Controller {
        #[unsafe(method(toggleRecording:))]
        fn toggle_recording(&self, _: Option<&AnyObject>) {
            with(|s| s.app.toggle_recording());
        }
        #[unsafe(method(togglePause:))]
        fn toggle_pause(&self, _: Option<&AnyObject>) {
            with(|s| s.app.toggle_pause());
        }
        #[unsafe(method(openApp:))]
        fn open_app(&self, _: Option<&AnyObject>) {
            with(|s| s.app.effects.push(Effect::Show));
        }
        #[unsafe(method(openFolder:))]
        fn open_folder(&self, _: Option<&AnyObject>) {
            with(|s| {
                let _ = std::fs::create_dir_all(&s.app.settings.folder);
                s.app.effects.push(Effect::OpenFolder(s.app.settings.folder.clone()));
            });
        }
        #[unsafe(method(quitApp:))]
        fn quit_app(&self, _: Option<&AnyObject>) {
            with(|s| s.app.effects.push(Effect::Quit));
        }
    }
);

// ---------------------------------------------------------------- view ----

define_class!(
    /// The content of the window.
    #[unsafe(super(NSView))]
    #[thread_kind = MainThreadOnly]
    #[name = "SARView"]
    struct View;

    unsafe impl NSObjectProtocol for View {}

    impl View {
        #[unsafe(method(isFlipped))]
        fn is_flipped(&self) -> bool {
            true
        }
        #[unsafe(method(isOpaque))]
        fn is_opaque(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstResponder))]
        fn accepts_first_responder(&self) -> bool {
            true
        }
        #[unsafe(method(acceptsFirstMouse:))]
        fn accepts_first_mouse(&self, _e: Option<&NSEvent>) -> bool {
            true
        }
        #[unsafe(method(setFrameSize:))]
        fn set_frame_size(&self, size: NSSize) {
            let _: () = unsafe { msg_send![super(self), setFrameSize: size] };
            with(|s| s.app.resized(size.width as f32, size.height as f32));
        }
        #[unsafe(method(drawRect:))]
        fn draw_rect(&self, dirty: NSRect) {
            let (o, z) = (dirty.origin, dirty.size);
            let part = Rect { l: o.x as f32, t: o.y as f32, r: (o.x + z.width) as f32, b: (o.y + z.height) as f32 };
            STATE.with(|s| {
                if let Ok(mut s) = s.try_borrow_mut() {
                    if let Some(State { app, fonts, .. }) = s.as_mut() {
                        app.paint(&mut Painter::new(fonts, part));
                    }
                }
            });
        }

        #[unsafe(method(mouseMoved:))]
        fn mouse_moved(&self, e: &NSEvent) {
            let (x, y) = self.at(e);
            with(|s| s.app.mouse_move(x, y));
        }
        #[unsafe(method(mouseDragged:))]
        fn mouse_dragged(&self, e: &NSEvent) {
            let (x, y) = self.at(e);
            with(|s| s.app.mouse_move(x, y));
        }
        #[unsafe(method(mouseExited:))]
        fn mouse_exited(&self, _e: &NSEvent) {
            with(|s| s.app.mouse_leave());
        }
        #[unsafe(method(mouseDown:))]
        fn mouse_down(&self, e: &NSEvent) {
            let (x, y) = self.at(e);
            with(|s| s.app.mouse_down(x, y));
        }
        #[unsafe(method(mouseUp:))]
        fn mouse_up(&self, e: &NSEvent) {
            let (x, y) = self.at(e);
            with(|s| s.app.mouse_up(x, y, mods(e)));
        }
        #[unsafe(method(scrollWheel:))]
        fn scroll_wheel(&self, e: &NSEvent) {
            let (x, _) = self.at(e);
            // A trackpad counts points, a wheel counts lines.
            let unit = if e.hasPreciseScrollingDeltas() { 40.0 } else { 1.0 };
            let (dx, dy) = (-e.scrollingDeltaX() / unit, e.scrollingDeltaY() / unit);
            if dx != 0.0 || dy != 0.0 {
                with(|s| s.app.wheel(x, dx, dy, mods(e) & SHIFT != 0));
            }
        }

        #[unsafe(method(keyDown:))]
        fn key_down(&self, e: &NSEvent) {
            press(e);
        }
        // Combinations with Cmd come by here before the menu sees them.
        #[unsafe(method(performKeyEquivalent:))]
        fn key_equivalent(&self, e: &NSEvent) -> bool {
            if with(|s| s.app.capturing) {
                press(e);
                true
            } else if e.keyCode() == 51 && mods(e) == SUPER && !with(|s| s.app.typing()) {
                // Cmd+Delete moves to the trash, as in the Finder.
                with(|s| s.app.key(Key::Delete, 0));
                true
            } else {
                unsafe { msg_send![super(self), performKeyEquivalent: e] }
            }
        }
    }

    unsafe impl NSDraggingDestination for View {
        #[unsafe(method(draggingEntered:))]
        fn dragging_entered(&self, _d: &ProtocolObject<dyn NSDraggingInfo>) -> NSDragOperation {
            NSDragOperation::Copy
        }
        #[unsafe(method(performDragOperation:))]
        fn perform_drag(&self, d: &ProtocolObject<dyn NSDraggingInfo>) -> bool {
            let file = d.draggingPasteboard().stringForType(unsafe { NSPasteboardTypeFileURL }).and_then(|u| NSURL::URLWithString(&u)).and_then(|u| u.path());
            if let Some(p) = &file {
                with(|s| s.app.open_file(PathBuf::from(p.to_string())));
            }
            file.is_some()
        }
    }
);

impl View {
    fn at(&self, e: &NSEvent) -> (f32, f32) {
        let p = self.convertPoint_fromView(e.locationInWindow(), None);
        (p.x as f32, p.y as f32)
    }
}

fn mods(e: &NSEvent) -> u8 {
    let f = e.modifierFlags();
    [(NSEventModifierFlags::Shift, SHIFT), (NSEventModifierFlags::Control, CTRL), (NSEventModifierFlags::Option, ALT), (NSEventModifierFlags::Command, SUPER)].into_iter().filter(|m| f.contains(m.0)).map(|m| m.1).sum()
}

fn press(e: &NSEvent) {
    let (code, mods) = (e.keyCode(), mods(e));
    let typed = e.characters().map(|c| c.to_string()).unwrap_or_default();
    with(|s| {
        if s.app.capturing {
            match code {
                53 => s.app.cancel_capture(),
                _ => s.app.capture(Hotkey { mods, code: code as u32 }, keys::is_special(code as u32)),
            }
            return;
        }
        // While typing, these are characters.
        let k = keys::key(code, &typed).filter(|k| !(s.app.typing() && matches!(k, Key::Space | Key::Plus | Key::Minus | Key::Zero)));
        if let Some(k) = k {
            s.app.key(k, mods);
        } else if mods & (CTRL | SUPER) == 0 {
            // Function keys arrive as characters from a private range.
            let text: String = typed.chars().filter(|c| !c.is_control() && !('\u{F700}'..='\u{F8FF}').contains(c)).collect();
            if !text.is_empty() {
                s.app.text(&text);
            }
        }
    });
}

extern "C" fn hotkey_pressed(_: *mut c_void, _: *mut c_void, _: *mut c_void) -> i32 {
    with(|s| s.app.toggle_recording());
    0
}

// --------------------------------------------------------------- start ----

fn socket() -> PathBuf {
    super::config_dir().join("instance.sock")
}

fn act(app: &mut App, s: Start) {
    if s.toggle {
        app.toggle_recording();
    }
    if let Some(f) = s.file {
        app.open_file(f);
    }
}

pub fn run(start: Start) {
    let mtm = MainThreadMarker::new().expect("started on the main thread");
    let _ = std::fs::create_dir_all(super::config_dir());
    let Some(listener) = single_instance(&socket(), &start) else { return };
    let ns = NSApplication::sharedApplication(mtm);
    let controller: Retained<Controller> = unsafe { msg_send![super(Controller::alloc(mtm).set_ivars(())), init] };
    ns.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    ns.setAppearance(NSAppearance::appearanceNamed(unsafe { NSAppearanceNameDarkAqua }).as_deref());
    ns.setMainMenu(Some(&main_menu(mtm, &controller)));

    let app = App::new(&super::config_dir(), shell::startup_enabled(), true);
    let size = NSSize::new((app.settings.window_w as f64).max(MIN_W as f64), (app.settings.window_h as f64).max(MIN_H as f64));
    let frame = NSRect::new(NSPoint::new(0.0, 0.0), size);
    let style = NSWindowStyleMask::Titled | NSWindowStyleMask::Closable | NSWindowStyleMask::Miniaturizable | NSWindowStyleMask::Resizable;
    let w = unsafe { NSWindow::initWithContentRect_styleMask_backing_defer(NSWindow::alloc(mtm), frame, style, NSBackingStoreType::Buffered, false) };
    unsafe { w.setReleasedWhenClosed(false) };
    w.setTitle(&NSString::from_str("System Audio Recorder"));
    w.setTitlebarAppearsTransparent(true);
    w.setBackgroundColor(Some(&color(rgb(BG))));
    w.setContentMinSize(NSSize::new(MIN_W as f64, MIN_H as f64));
    w.setDelegate(Some(ProtocolObject::from_ref(&*controller)));
    let view: Retained<View> = unsafe { msg_send![super(View::alloc(mtm).set_ivars(())), initWithFrame: frame] };
    unsafe {
        let options = NSTrackingAreaOptions::MouseMoved | NSTrackingAreaOptions::MouseEnteredAndExited | NSTrackingAreaOptions::ActiveInKeyWindow | NSTrackingAreaOptions::InVisibleRect;
        let area = NSTrackingArea::initWithRect_options_owner_userInfo(<NSTrackingArea as objc2::AnyThread>::alloc(), frame, options, Some(&view), None);
        view.addTrackingArea(&area);
        view.registerForDraggedTypes(&NSArray::from_slice(&[NSPasteboardTypeFileURL]));
    }
    w.setContentView(Some(&view));
    w.makeFirstResponder(Some(&view));
    w.center();

    // -1: as wide as the picture.
    let status = NSStatusBar::systemStatusBar().statusItemWithLength(-1.0);
    keys::on_hotkey(hotkey_pressed);
    STATE.set(Some(State { app, fonts: Fonts::new(), window: w, view, status, controller, timer: None, period: None, hotkey: None, shown: None, cursor: 0 }));
    ns.setActivationPolicy(NSApplicationActivationPolicy::Accessory);
    let hidden = start.hidden && start.file.is_none();
    with(|s| {
        s.app.resized(size.width as f32, size.height as f32);
        s.app.effects.push(Effect::Tray);
        if !hidden {
            s.app.effects.push(Effect::Show);
        }
    });
    // After the event loop started, so dialogs and windows behave.
    DispatchQueue::main().exec_async(move || with(|s| act(&mut s.app, start)));
    listen(listener, |s| {
        DispatchQueue::main().exec_async(move || {
            with(|st| {
                if !s.toggle {
                    st.app.effects.push(Effect::Show);
                }
                act(&mut st.app, s);
            })
        })
    });
    stop_on_signals();
    ns.run();
}

/// Ctrl+C and `kill` also complete the recording.
fn stop_on_signals() {
    static PIPE: std::sync::atomic::AtomicI32 = std::sync::atomic::AtomicI32::new(-1);
    extern "C" fn on_signal(_: libc::c_int) {
        unsafe { libc::write(PIPE.load(std::sync::atomic::Ordering::Relaxed), [1u8].as_ptr() as _, 1) };
    }
    let mut ends = [0; 2];
    unsafe {
        if libc::pipe(ends.as_mut_ptr()) != 0 {
            return;
        }
        PIPE.store(ends[1], std::sync::atomic::Ordering::Relaxed);
        for s in [libc::SIGTERM, libc::SIGINT, libc::SIGHUP] {
            libc::signal(s, on_signal as extern "C" fn(libc::c_int) as libc::sighandler_t);
        }
    }
    std::thread::spawn(move || {
        let mut b = [0u8; 1];
        if unsafe { libc::read(ends[0], b.as_mut_ptr() as _, 1) } == 1 {
            DispatchQueue::main().exec_async(|| with(|s| s.app.effects.push(Effect::Quit)));
        }
    });
}

/// The menus every Mac app is expected to have.
fn main_menu(mtm: MainThreadMarker, c: &Controller) -> Retained<NSMenu> {
    let bar = NSMenu::new(mtm);
    let sub = |title: &str| {
        let m = NSMenu::initWithTitle(NSMenu::alloc(mtm), &NSString::from_str(title));
        let i = NSMenuItem::new(mtm);
        i.setSubmenu(Some(&m));
        bar.addItem(&i);
        m
    };
    let app = sub("System Audio Recorder");
    item(mtm, &app, "About System Audio Recorder", sel!(orderFrontStandardAboutPanel:), "", None);
    app.addItem(&NSMenuItem::separatorItem(mtm));
    item(mtm, &app, "Hide System Audio Recorder", sel!(hide:), "h", None);
    item(mtm, &app, "Quit System Audio Recorder", sel!(quitApp:), "q", Some(c));
    let win = sub("Window");
    item(mtm, &win, "Minimize", sel!(performMiniaturize:), "m", None);
    item(mtm, &win, "Close", sel!(performClose:), "w", None);
    bar
}
