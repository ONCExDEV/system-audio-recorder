//! Keyboard: key codes, names and the global hotkey.

use std::ffi::c_void;

use crate::app::Key;
use crate::settings::{Hotkey, ALT, CTRL, SHIFT, SUPER};

/// Names on a US keyboard. A key code is a place on the keyboard, so on
/// other layouts a letter can differ.
const NAMES: [(u32, &str); 78] = [
    (0, "A"), (1, "S"), (2, "D"), (3, "F"), (4, "H"), (5, "G"), (6, "Z"), (7, "X"), (8, "C"), (9, "V"), (11, "B"), (12, "Q"), (13, "W"), (14, "E"), (15, "R"),
    (16, "Y"), (17, "T"), (18, "1"), (19, "2"), (20, "3"), (21, "4"), (22, "6"), (23, "5"), (24, "="), (25, "9"), (26, "7"), (27, "-"), (28, "8"), (29, "0"),
    (30, "]"), (31, "O"), (32, "U"), (33, "["), (34, "I"), (35, "P"), (36, "Return"), (37, "L"), (38, "J"), (39, "'"), (40, "K"), (41, ";"), (42, "\\"),
    (43, ","), (44, "/"), (45, "N"), (46, "M"), (47, "."), (48, "Tab"), (49, "Space"), (50, "`"), (51, "Delete"),
    (96, "F5"), (97, "F6"), (98, "F7"), (99, "F3"), (100, "F8"), (101, "F9"), (103, "F11"), (105, "F13"), (106, "F16"), (107, "F14"), (109, "F10"), (111, "F12"),
    (113, "F15"), (114, "Help"), (115, "Home"), (116, "Page Up"), (117, "Fwd Delete"), (118, "F4"), (119, "End"), (120, "F2"), (121, "Page Down"), (122, "F1"),
    (123, "Left"), (124, "Right"), (125, "Down"), (126, "Up"), (76, "Enter"),
];

pub fn key_name(code: u32) -> String {
    NAMES.iter().find(|n| n.0 == code).map_or_else(|| format!("Key {code}"), |n| n.1.into())
}

/// Keys that nobody types with, so they work without Ctrl or Option.
pub fn is_special(code: u32) -> bool {
    let n = key_name(code);
    n.len() > 1 && n.starts_with('F') && n[1..].parse::<u32>().is_ok()
}

pub fn key(code: u16, typed: &str) -> Option<Key> {
    Some(match code {
        123 => Key::Left,
        124 => Key::Right,
        125 => Key::Down,
        126 => Key::Up,
        115 => Key::Home,
        119 => Key::End,
        36 | 76 => Key::Enter,
        53 => Key::Escape,
        48 => Key::Tab,
        49 => Key::Space,
        51 => Key::Backspace,
        117 => Key::Delete,
        120 => Key::F2,
        _ => match typed {
            "+" | "=" => Key::Plus,
            "-" => Key::Minus,
            "0" => Key::Zero,
            _ => return None,
        },
    })
}

// ------------------------------------------------------- global hotkey ----

#[repr(C)]
struct EventType {
    class: u32,
    kind: u32,
}

#[repr(C)]
struct HotKeyId {
    signature: u32,
    id: u32,
}

type Handler = extern "C" fn(*mut c_void, *mut c_void, *mut c_void) -> i32;

#[link(name = "Carbon", kind = "framework")]
extern "C" {
    fn GetEventDispatcherTarget() -> *mut c_void;
    fn InstallEventHandler(target: *mut c_void, handler: Handler, count: usize, types: *const EventType, data: *mut c_void, out: *mut *mut c_void) -> i32;
    fn RegisterEventHotKey(code: u32, mods: u32, id: HotKeyId, target: *mut c_void, options: u32, out: *mut *mut c_void) -> i32;
    fn UnregisterEventHotKey(key: *mut c_void) -> i32;
}

const KEYBOARD: u32 = u32::from_be_bytes(*b"keyb");
const HOTKEY_PRESSED: u32 = 5;

/// Calls `f` for every press; once per run of the app.
pub fn on_hotkey(f: Handler) {
    let t = EventType { class: KEYBOARD, kind: HOTKEY_PRESSED };
    unsafe { InstallEventHandler(GetEventDispatcherTarget(), f, 1, &t, std::ptr::null_mut(), std::ptr::null_mut()) };
}

/// A claimed hotkey; released when dropped.
pub struct Claimed(*mut c_void);

impl Claimed {
    pub fn new(h: Hotkey) -> Option<Claimed> {
        let id = HotKeyId { signature: u32::from_be_bytes(*b"SARh"), id: 1 };
        let mut out = std::ptr::null_mut();
        let s = unsafe { RegisterEventHotKey(h.code, carbon(h.mods), id, GetEventDispatcherTarget(), 0, &mut out) };
        (s == 0 && !out.is_null()).then_some(Claimed(out))
    }
}

impl Drop for Claimed {
    fn drop(&mut self) {
        unsafe { UnregisterEventHotKey(self.0) };
    }
}

fn carbon(mods: u8) -> u32 {
    [(SUPER, 0x100), (SHIFT, 0x200), (ALT, 0x800), (CTRL, 0x1000)].into_iter().filter(|m| mods & m.0 != 0).map(|m| m.1).sum()
}

#[test]
fn names_and_modifiers() {
    assert_eq!((key_name(15), key_name(0), key_name(200)), ("R".into(), "A".into(), "Key 200".into()));
    assert!(is_special(103) && !is_special(3) && !is_special(117));
    assert_eq!(carbon(CTRL | ALT), 0x1800);
    assert_eq!((key(27, "-"), key(15, "r")), (Some(Key::Minus), None));
}
