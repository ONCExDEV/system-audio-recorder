//! The window and its message loop: passes events to `App` and carries out
//! the effects it asks for.

use std::cell::RefCell;
use std::os::windows::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

use windows::core::{w, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Dwm::{DwmSetWindowAttribute, DWMWINDOWATTRIBUTE};
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
use windows::Win32::System::DataExchange::COPYDATASTRUCT;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::CreateMutexW;
use windows::Win32::UI::Controls::WM_MOUSELEAVE;
use windows::Win32::UI::HiDpi::{AdjustWindowRectExForDpi, GetDpiForWindow};
use windows::Win32::UI::Input::KeyboardAndMouse::*;
use windows::Win32::UI::Shell::{DragAcceptFiles, DragFinish, DragQueryFileW, HDROP};
use windows::Win32::UI::WindowsAndMessaging::*;

use super::canvas::Gfx;
use super::shell::{self, Tray, TrayChoice};
use crate::app::{App, Effect, Hit, Key};
use crate::settings::{Hotkey, ALT, CTRL, SHIFT};
use crate::ui::{canvas::Rect, BG, MIN_H, MIN_W};
use crate::Start;

pub const APP_NAME: PCWSTR = w!("System Audio Recorder");
const CLASS_NAME: PCWSTR = w!("SystemAudioRecorderWnd");

pub const WM_TRAY: u32 = WM_APP + 1;
/// Work handed over by a second launch; see `PENDING`.
const WM_PENDING: u32 = WM_APP + 2;
const HOTKEY_ID: i32 = 1;
const TIMER: usize = 1;

// What a second launch asks for (COPYDATASTRUCT.dwData)
const ASK_SHOW: usize = 0;
const ASK_OPEN: usize = 1;
const ASK_TOGGLE: usize = 2;

struct State {
    app: App,
    gfx: Option<Gfx>,
    tray: Tray,
    timer: Option<u32>,
    taskbar_created: u32,
    pending: Vec<Start>,
}

thread_local! {
    static STATE: RefCell<Option<State>> = const { RefCell::new(None) };
}

/// Runs `f` on the app and then does what it asked for. Effects run after
/// the borrow ends, because dialogs and window calls send new messages.
fn with<R: Default>(hwnd: HWND, f: impl FnOnce(&mut State) -> R) -> R {
    let (r, effects, timer) = STATE.with(|s| {
        let mut s = s.borrow_mut();
        let Some(s) = s.as_mut() else { return Default::default() };
        let r = f(s);
        if let Some(r) = s.app.damage() {
            let k = scale(hwnd);
            let r = RECT { left: (r.l * k) as i32, top: (r.t * k) as i32, right: (r.r * k).ceil() as i32, bottom: (r.b * k).ceil() as i32 };
            unsafe {
                let _ = InvalidateRect(Some(hwnd), if s.app.dirty { None } else { Some(&r) }, false);
            }
        }
        let want = s.app.tick_ms();
        let timer = (want != s.timer).then_some(want);
        s.timer = want;
        (r, std::mem::take(&mut s.app.effects), timer)
    });
    unsafe {
        match timer {
            Some(Some(ms)) => {
                SetTimer(Some(hwnd), TIMER, ms, None);
            }
            Some(None) => {
                let _ = KillTimer(Some(hwnd), TIMER);
            }
            None => {}
        }
        for e in effects {
            carry_out(hwnd, e);
        }
    }
    r
}

unsafe fn carry_out(hwnd: HWND, e: Effect) {
    match e {
        Effect::Show => {
            let _ = ShowWindow(hwnd, SW_SHOW);
            if IsIconic(hwnd).as_bool() {
                let _ = ShowWindow(hwnd, SW_RESTORE);
            }
            let _ = SetForegroundWindow(hwnd);
            with(hwnd, |s| {
                s.app.visible = true;
                s.app.dirty = true;
            });
        }
        Effect::Hide => {
            let max = IsZoomed(hwnd).as_bool();
            let _ = ShowWindow(hwnd, SW_HIDE);
            with(hwnd, |s| {
                s.app.visible = false;
                s.app.remember_window(max);
            });
        }
        Effect::Quit => {
            let _ = DestroyWindow(hwnd);
        }
        Effect::BindHotkey(h) => {
            let _ = UnregisterHotKey(Some(hwnd), HOTKEY_ID);
            if let Some(h) = h {
                let mut m = MOD_NOREPEAT;
                for (bit, flag) in [(SHIFT, MOD_SHIFT), (CTRL, MOD_CONTROL), (ALT, MOD_ALT)] {
                    if h.mods & bit != 0 {
                        m |= flag;
                    }
                }
                let ok = RegisterHotKey(Some(hwnd), HOTKEY_ID, m, h.code).is_ok();
                with(hwnd, |s| s.app.hotkey_bound(ok));
            }
        }
        Effect::PickFolder(from) => {
            if let Some(p) = shell::pick_folder(hwnd, &from) {
                with(hwnd, |s| s.app.folder_picked(p));
            }
        }
        Effect::PickFile(from) => {
            if let Some(p) = shell::pick_file(hwnd, &from) {
                with(hwnd, |s| s.app.open_file(p));
            }
        }
        Effect::OpenFolder(p) => shell::open_folder(&p),
        Effect::Reveal(p) => shell::reveal(&p),
        Effect::Trash(p) => {
            let r = shell::trash(hwnd, &p);
            with(hwnd, |s| s.app.trashed(&p, r));
        }
        Effect::Tray => with(hwnd, |s| s.tray.update(&s.app, false)),
        Effect::Notify(title, body) => with(hwnd, |s| s.tray.notify(&title, &body)),
        Effect::SetStartup(on) => {
            shell::set_startup(on);
            with(hwnd, |s| s.app.startup_changed(shell::startup_enabled()));
        }
        Effect::CreateShortcut => {
            let r = shell::create_shortcut();
            with(hwnd, |s| s.app.shortcut_created(r));
        }
    }
}

/// Passes this launch on to the instance that is already running.
unsafe fn hand_over(start: &Start) {
    // It may still be starting up itself.
    for _ in 0..50 {
        if let Ok(h) = FindWindowW(CLASS_NAME, PCWSTR::null()) {
            let wide: Vec<u16> = start.file.iter().flat_map(|p| p.as_os_str().encode_wide()).collect();
            let what = if start.toggle {
                ASK_TOGGLE
            } else if wide.is_empty() {
                ASK_SHOW
            } else {
                ASK_OPEN
            };
            let mut pid = 0;
            GetWindowThreadProcessId(h, Some(&mut pid));
            let _ = AllowSetForegroundWindow(pid);
            let cds = COPYDATASTRUCT { dwData: what, cbData: (wide.len() * 2) as u32, lpData: wide.as_ptr() as _ };
            SendMessageW(h, WM_COPYDATA, Some(WPARAM(0)), Some(LPARAM(&cds as *const _ as isize)));
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

pub fn run(start: Start) {
    unsafe {
        let _mutex = CreateMutexW(None, true, w!("Local\\SystemAudioRecorder.Instance"));
        // Read the error right away: any later call overwrites it.
        if GetLastError() == ERROR_ALREADY_EXISTS {
            return hand_over(&start);
        }
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let module: HINSTANCE = GetModuleHandleW(None).unwrap_or_default().into();
        let wc = WNDCLASSEXW {
            cbSize: std::mem::size_of::<WNDCLASSEXW>() as u32,
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wndproc),
            hInstance: module,
            hIcon: LoadIconW(Some(module), PCWSTR(1 as _)).unwrap_or_default(),
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            hbrBackground: CreateSolidBrush(colorref(BG)),
            lpszClassName: CLASS_NAME,
            ..Default::default()
        };
        RegisterClassExW(&wc);
        let Ok(hwnd) = CreateWindowExW(WINDOW_EX_STYLE::default(), CLASS_NAME, APP_NAME, WS_OVERLAPPEDWINDOW, CW_USEDEFAULT, CW_USEDEFAULT, 480, 640, None, None, Some(module), None) else { return };

        let app = App::new(&super::config_dir(), shell::startup_enabled(), shell::shortcut_exists());
        let (w, h) = (app.settings.window_w as f32, app.settings.window_h as f32);
        let maximized = app.settings.maximized;
        let tray = Tray::new(hwnd, module);
        tray.update(&app, true);
        STATE.set(Some(State { app, gfx: Gfx::new().ok(), tray, timer: None, taskbar_created: RegisterWindowMessageW(w!("TaskbarCreated")), pending: Vec::new() }));

        dark_frame(hwnd);
        let (ow, oh) = outer_size(hwnd, w.max(MIN_W), h.max(MIN_H), GetDpiForWindow(hwnd));
        let _ = SetWindowPos(hwnd, None, 0, 0, ow, oh, SWP_NOMOVE | SWP_NOZORDER | SWP_NOACTIVATE);
        DragAcceptFiles(hwnd, true);
        if !start.hidden || start.file.is_some() {
            let _ = ShowWindow(hwnd, if maximized { SW_SHOWMAXIMIZED } else { SW_SHOW });
            with(hwnd, |s| s.app.visible = true);
        }
        with(hwnd, |s| act(&mut s.app, start));

        let mut msg = MSG::default();
        while GetMessageW(&mut msg, None, 0, 0).into() {
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        STATE.set(None);
    }
}

fn act(app: &mut App, s: Start) {
    if s.toggle {
        app.toggle_recording();
    }
    if let Some(f) = s.file {
        app.open_file(f);
    }
}

fn colorref(rgb: u32) -> COLORREF {
    COLORREF(((rgb & 0xFF) << 16) | (rgb & 0xFF00) | (rgb >> 16))
}

/// Dark title bar and border to match (Windows 11; ignored on 10).
unsafe fn dark_frame(hwnd: HWND) {
    for (attr, v) in [(20, 1), (35, colorref(BG).0), (34, colorref(0x222228).0), (36, colorref(0xEDEDEF).0)] {
        let _ = DwmSetWindowAttribute(hwnd, DWMWINDOWATTRIBUTE(attr), &v as *const u32 as _, 4);
    }
}

fn scale(hwnd: HWND) -> f32 {
    unsafe { GetDpiForWindow(hwnd) }.max(96) as f32 / 96.0
}

/// Window size in pixels for `w` x `h` layout units of content.
unsafe fn outer_size(hwnd: HWND, w: f32, h: f32, dpi: u32) -> (i32, i32) {
    let s = dpi.max(96) as f32 / 96.0;
    let mut r = RECT { left: 0, top: 0, right: (w * s).round() as i32, bottom: (h * s).round() as i32 };
    let style = WINDOW_STYLE(GetWindowLongW(hwnd, GWL_STYLE) as u32);
    let _ = AdjustWindowRectExForDpi(&mut r, style, false, WINDOW_EX_STYLE::default(), dpi);
    (r.right - r.left, r.bottom - r.top)
}

fn mods() -> u8 {
    let down = |k: VIRTUAL_KEY| unsafe { GetKeyState(k.0 as i32) } < 0;
    down(VK_SHIFT) as u8 * SHIFT | down(VK_CONTROL) as u8 * CTRL | down(VK_MENU) as u8 * ALT
}

fn key(vk: u16) -> Option<Key> {
    Some(match VIRTUAL_KEY(vk) {
        VK_LEFT => Key::Left,
        VK_RIGHT => Key::Right,
        VK_UP => Key::Up,
        VK_DOWN => Key::Down,
        VK_HOME => Key::Home,
        VK_END => Key::End,
        VK_RETURN => Key::Enter,
        VK_ESCAPE => Key::Escape,
        VK_TAB => Key::Tab,
        VK_SPACE => Key::Space,
        VK_BACK => Key::Backspace,
        VK_DELETE => Key::Delete,
        VK_OEM_PLUS | VK_ADD => Key::Plus,
        VK_OEM_MINUS | VK_SUBTRACT => Key::Minus,
        VK_0 | VK_NUMPAD0 => Key::Zero,
        VK_F2 => Key::F2,
        _ => return None,
    })
}

/// A key while the hotkey button waits for a combination.
fn capture_key(app: &mut App, vk: u32) {
    match vk {
        0x1B => app.cancel_capture(),
        // Lone modifiers: wait for the actual key.
        0x10..=0x12 | 0xA0..=0xA5 | 0x5B | 0x5C | 0x14 => {}
        // F1-F24, Pause and Scroll Lock are fine on their own.
        _ => app.capture(Hotkey { mods: mods(), code: vk }, matches!(vk, 0x70..=0x87 | 0x13 | 0x91)),
    }
}

fn lo(v: isize) -> i32 {
    (v & 0xFFFF) as i16 as i32
}
fn hi(v: isize) -> i32 {
    (v >> 16 & 0xFFFF) as i16 as i32
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    let at = || {
        let s = scale(hwnd);
        (lo(lp.0) as f32 / s, hi(lp.0) as f32 / s)
    };
    let done = LRESULT(0);
    match msg {
        WM_PAINT => {
            let mut ps = PAINTSTRUCT::default();
            BeginPaint(hwnd, &mut ps);
            let mut rc = RECT::default();
            let _ = GetClientRect(hwnd, &mut rc);
            // Windows may ask for more than we did, after being covered.
            let (dpi, p) = (scale(hwnd) * 96.0, ps.rcPaint);
            let k = dpi / 96.0;
            let part = Rect { l: p.left as f32 / k, t: p.top as f32 / k, r: p.right as f32 / k, b: p.bottom as f32 / k };
            STATE.with(|s| {
                if let Some(State { app, gfx: Some(g), .. }) = s.borrow_mut().as_mut() {
                    g.draw(hwnd, rc.right as u32, rc.bottom as u32, dpi, part, app);
                }
            });
            let _ = EndPaint(hwnd, &ps);
            done
        }
        WM_ERASEBKGND => LRESULT(1),
        WM_TIMER => {
            with(hwnd, |s| s.app.tick());
            done
        }
        WM_SIZE => {
            let (w, h) = ((lp.0 & 0xFFFF) as u32, (lp.0 >> 16 & 0xFFFF) as u32);
            let s = scale(hwnd);
            with(hwnd, |st| {
                st.app.visible = IsWindowVisible(hwnd).as_bool() && wp.0 as u32 != SIZE_MINIMIZED;
                if w > 0 && h > 0 {
                    st.app.resized(w as f32 / s, h as f32 / s);
                    if let Some(g) = &mut st.gfx {
                        g.resize(w, h, s * 96.0);
                    }
                }
            });
            done
        }
        WM_GETMINMAXINFO => {
            let (x, y) = outer_size(hwnd, MIN_W, MIN_H, GetDpiForWindow(hwnd));
            (*(lp.0 as *mut MINMAXINFO)).ptMinTrackSize = POINT { x, y };
            done
        }
        WM_DPICHANGED => {
            let r = *(lp.0 as *const RECT);
            let _ = SetWindowPos(hwnd, None, r.left, r.top, r.right - r.left, r.bottom - r.top, SWP_NOZORDER | SWP_NOACTIVATE);
            done
        }

        WM_MOUSEMOVE => {
            let (x, y) = at();
            with(hwnd, |s| s.app.mouse_move(x, y));
            let mut t = TRACKMOUSEEVENT { cbSize: std::mem::size_of::<TRACKMOUSEEVENT>() as u32, dwFlags: TME_LEAVE, hwndTrack: hwnd, dwHoverTime: 0 };
            let _ = TrackMouseEvent(&mut t);
            done
        }
        WM_MOUSELEAVE => {
            with(hwnd, |s| s.app.mouse_leave());
            done
        }
        WM_LBUTTONDOWN => {
            let (x, y) = at();
            SetCapture(hwnd);
            with(hwnd, |s| s.app.mouse_down(x, y));
            done
        }
        WM_LBUTTONUP => {
            let (x, y) = at();
            let _ = ReleaseCapture();
            with(hwnd, |s| s.app.mouse_up(x, y, mods()));
            done
        }
        WM_MOUSEWHEEL | WM_MOUSEHWHEEL => {
            let mut pt = POINT { x: lo(lp.0), y: hi(lp.0) };
            let _ = ScreenToClient(hwnd, &mut pt);
            let n = hi(wp.0 as isize) as f64 / 120.0;
            let (dx, dy) = if msg == WM_MOUSEHWHEEL { (n, 0.0) } else { (0.0, n) };
            with(hwnd, |s| s.app.wheel(pt.x as f32 / scale(hwnd), dx, dy, mods() & SHIFT != 0));
            done
        }
        WM_SETCURSOR if lo(lp.0) as u32 == HTCLIENT => {
            let c = with(hwnd, |s| match s.app.hover {
                Some(Hit::RenameField) => 2,
                Some(Hit::Row(_)) | None => 0,
                _ => 1,
            });
            let _ = SetCursor(LoadCursorW(None, [IDC_ARROW, IDC_HAND, IDC_IBEAM][c]).ok());
            LRESULT(1)
        }

        WM_KEYDOWN | WM_SYSKEYDOWN => {
            let vk = wp.0 as u32;
            let used = with(hwnd, |s| {
                if s.app.capturing {
                    capture_key(&mut s.app, vk);
                    return true;
                }
                // While typing, these are characters and arrive as WM_CHAR.
                let k = key(vk as u16).filter(|k| !(s.app.typing() && matches!(k, Key::Space | Key::Plus | Key::Minus | Key::Zero)));
                if let (Some(k), WM_KEYDOWN) = (k, msg) {
                    s.app.key(k, mods());
                    return true;
                }
                false
            });
            if used { done } else { DefWindowProcW(hwnd, msg, wp, lp) }
        }
        WM_CHAR => {
            thread_local!(static HIGH: std::cell::Cell<u16> = const { std::cell::Cell::new(0) });
            let c = wp.0 as u16;
            if (0xD800..0xDC00).contains(&c) {
                HIGH.set(c); // first half of an emoji or rare character
            } else if c >= 32 {
                let low = (0xDC00..0xE000).contains(&c);
                let pair = [HIGH.take(), c];
                let s = String::from_utf16_lossy(if low { &pair } else { &pair[1..] });
                with(hwnd, |st| st.app.text(&s));
            }
            done
        }
        WM_KILLFOCUS => {
            with(hwnd, |s| s.app.cancel_capture());
            done
        }
        WM_HOTKEY => {
            with(hwnd, |s| s.app.toggle_recording());
            done
        }

        WM_DROPFILES => {
            let drop = HDROP(wp.0 as _);
            let mut buf = vec![0u16; DragQueryFileW(drop, 0, None) as usize + 1];
            let n = DragQueryFileW(drop, 0, Some(&mut buf)) as usize;
            DragFinish(drop);
            if n > 0 {
                let p = PathBuf::from(std::ffi::OsString::from_wide(&buf[..n]));
                with(hwnd, |s| s.app.open_file(p));
            }
            done
        }
        WM_COPYDATA => {
            let cds = &*(lp.0 as *const COPYDATASTRUCT);
            let mut start = Start { toggle: cds.dwData == ASK_TOGGLE, ..Default::default() };
            if cds.dwData == ASK_OPEN && !cds.lpData.is_null() {
                let wide = std::slice::from_raw_parts(cds.lpData as *const u16, cds.cbData as usize / 2);
                start.file = Some(PathBuf::from(std::ffi::OsString::from_wide(wide)));
            }
            // Act after returning, so the other process isn't kept waiting.
            with(hwnd, |s| s.pending.push(start));
            let _ = PostMessageW(Some(hwnd), WM_PENDING, WPARAM(0), LPARAM(0));
            LRESULT(1)
        }
        WM_PENDING => {
            with(hwnd, |s| {
                for p in std::mem::take(&mut s.pending) {
                    if !p.toggle {
                        s.app.effects.push(Effect::Show);
                    }
                    act(&mut s.app, p);
                }
            });
            done
        }
        WM_TRAY => {
            match lo(lp.0) as u32 {
                WM_LBUTTONUP => with(hwnd, |s| s.app.effects.push(Effect::Show)),
                WM_RBUTTONUP => tray_menu(hwnd),
                _ => {}
            }
            done
        }

        WM_CLOSE => {
            with(hwnd, |s| s.app.close());
            done
        }
        // Logging off or shutting down: complete the recording first.
        WM_ENDSESSION if wp.0 != 0 => {
            with(hwnd, |s| s.app.shut_down());
            done
        }
        WM_DESTROY => {
            let max = IsZoomed(hwnd).as_bool();
            with(hwnd, |s| {
                s.app.remember_window(max);
                s.tray.remove();
                s.app.shut_down();
                s.app.effects.clear();
            });
            PostQuitMessage(0);
            done
        }
        _ => {
            // Explorer restarted: the tray icon has to be added again.
            if with(hwnd, |s| {
                let again = msg == s.taskbar_created;
                if again {
                    s.tray.update(&s.app, true);
                }
                again
            }) {
                return done;
            }
            DefWindowProcW(hwnd, msg, wp, lp)
        }
    }
}

unsafe fn tray_menu(hwnd: HWND) {
    let shown = STATE.with(|s| s.borrow().as_ref().map(|s| (s.app.recorder.as_ref().map(|r| r.is_paused()), s.app.settings.folder.clone())));
    let Some((paused, folder)) = shown else { return };
    // The menu runs its own message loop, so nothing may be borrowed here.
    let tray = STATE.with(|s| s.borrow().as_ref().map(|s| s.tray.clone()));
    match tray.and_then(|t| t.menu(paused)) {
        Some(TrayChoice::Toggle) => with(hwnd, |s| s.app.toggle_recording()),
        Some(TrayChoice::Pause) => with(hwnd, |s| s.app.toggle_pause()),
        Some(TrayChoice::Open) => with(hwnd, |s| s.app.effects.push(Effect::Show)),
        Some(TrayChoice::Folder) => open(&folder),
        Some(TrayChoice::Exit) => with(hwnd, |s| s.app.effects.push(Effect::Quit)),
        None => {}
    }
}

unsafe fn open(folder: &Path) {
    let _ = std::fs::create_dir_all(folder);
    shell::open_folder(folder);
}
