//! Keyboard: from X11 key codes to keys, characters and names.

use std::sync::OnceLock;

use x11rb::connection::Connection;
use x11rb::errors::ReplyError;
use x11rb::protocol::xproto::{ConnectionExt, ModMask};

use crate::app::Key;
use crate::settings::{ALT, CTRL, SHIFT, SUPER};

const CAPS: u16 = 2;
const NUM: u16 = 0x10;
const ALT_GR: u16 = 0x80;

/// The current keyboard layout.
pub struct Layout {
    first: u8,
    per_key: usize,
    syms: Vec<u32>,
}

impl Layout {
    pub fn load(conn: &impl Connection) -> Result<Layout, ReplyError> {
        let (min, max) = (conn.setup().min_keycode, conn.setup().max_keycode);
        let m = conn.get_keyboard_mapping(min, max - min + 1)?.reply()?;
        Ok(Layout { first: min, per_key: m.keysyms_per_keycode as usize, syms: m.keysyms })
    }

    fn at(&self, code: u8, i: usize) -> u32 {
        if i >= self.per_key || code < self.first {
            return 0;
        }
        self.syms.get((code - self.first) as usize * self.per_key + i).copied().unwrap_or(0)
    }

    /// The key without Shift and the like; identifies a hotkey.
    pub fn plain(&self, code: u8) -> u32 {
        self.at(code, 0)
    }

    pub fn code_of(&self, sym: u32) -> Option<u8> {
        (0..self.syms.len() / self.per_key.max(1)).map(|i| self.first + i as u8).find(|&c| self.plain(c) == sym)
    }

    /// What the key means with the modifiers in `state`.
    pub fn sym(&self, code: u8, state: u16) -> u32 {
        let shift = (state & 1) as usize;
        let keypad = self.at(code, 1);
        if (0xFFAA..=0xFFB9).contains(&keypad) {
            return if (state & NUM != 0) != (shift == 1) { keypad } else { self.at(code, 0) };
        }
        let group = if state & ALT_GR != 0 {
            4
        } else if state >> 13 & 3 == 1 {
            2
        } else {
            0
        };
        [group + shift, group, shift, 0].into_iter().map(|i| self.at(code, i)).find(|&s| s != 0).unwrap_or(0)
    }

    pub fn text(&self, code: u8, state: u16) -> Option<char> {
        if state & 0x4C != 0 {
            return None; // Ctrl, Alt or Super held
        }
        let c = to_char(self.sym(code, state))?;
        // Caps Lock swaps upper and lower case.
        Some(match (state & CAPS != 0, c.is_lowercase()) {
            (true, true) => c.to_uppercase().next()?,
            (true, false) => c.to_lowercase().next()?,
            _ => c,
        })
    }
}

fn to_char(sym: u32) -> Option<char> {
    let c = match sym {
        0x20..=0x7E | 0xA0..=0xFF => sym,
        0xFFAA..=0xFFB9 => sym - 0xFF80,
        0x0100_0100..=0x0110_FFFF => sym - 0x0100_0000,
        0xFD00..=0xFFFF => return None,
        // Older codes for Greek, Cyrillic and so on.
        _ => {
            type Convert = unsafe extern "C" fn(u32) -> u32;
            static F: OnceLock<Option<Convert>> = OnceLock::new();
            let f = F.get_or_init(|| unsafe {
                let lib = libc::dlopen(c"libxkbcommon.so.0".as_ptr(), libc::RTLD_NOW);
                let f = if lib.is_null() { lib } else { libc::dlsym(lib, c"xkb_keysym_to_utf32".as_ptr()) };
                (!f.is_null()).then(|| std::mem::transmute::<*mut libc::c_void, Convert>(f))
            });
            unsafe { (*f)?(sym) }
        }
    };
    char::from_u32(c).filter(|c| !c.is_control())
}

pub fn mods(state: u16) -> u8 {
    let bit = |mask: u16, m: u8| if state & mask != 0 { m } else { 0 };
    bit(1, SHIFT) | bit(4, CTRL) | bit(8, ALT) | bit(0x40, SUPER)
}

pub fn mask(mods: u8) -> ModMask {
    let bit = |m: u8, mask: u16| if mods & m != 0 { mask } else { 0 };
    (bit(SHIFT, 1) | bit(CTRL, 4) | bit(ALT, 8) | bit(SUPER, 0x40)).into()
}

/// Caps Lock and Num Lock must not matter for a hotkey.
pub const LOCKS: [u16; 4] = [0, CAPS, NUM, CAPS | NUM];

pub fn is_modifier(sym: u32) -> bool {
    matches!(sym, 0 | 0xFFE1..=0xFFEE | 0xFE01..=0xFE13 | 0xFF7E | 0xFF7F)
}

/// Keys that nobody types with, so they work without Ctrl or Alt.
pub fn is_special(sym: u32) -> bool {
    matches!(sym, 0xFFBE..=0xFFE0 | 0xFF13 | 0xFF14 | 0x1008_FF00..=0x1008_FFFF)
}

pub fn key(sym: u32) -> Option<Key> {
    Some(match sym {
        0xFF51 | 0xFF96 => Key::Left,
        0xFF52 | 0xFF97 => Key::Up,
        0xFF53 | 0xFF98 => Key::Right,
        0xFF54 | 0xFF99 => Key::Down,
        0xFF50 | 0xFF95 => Key::Home,
        0xFF57 | 0xFF9C => Key::End,
        0xFF0D | 0xFF8D => Key::Enter,
        0xFF1B => Key::Escape,
        0xFF09 | 0xFE20 => Key::Tab,
        0x20 => Key::Space,
        0xFF08 => Key::Backspace,
        0xFFFF | 0xFF9F => Key::Delete,
        0x2B | 0x3D | 0xFFAB => Key::Plus,
        0x2D | 0xFFAD => Key::Minus,
        0x30 | 0xFFB0 => Key::Zero,
        0xFFBF => Key::F2,
        _ => return None,
    })
}

pub fn key_name(sym: u32) -> String {
    let name = match sym {
        0xFFBE..=0xFFE0 => return format!("F{}", sym - 0xFFBD),
        0xFFB0..=0xFFB9 => return format!("Num {}", sym - 0xFFB0),
        0x20 => "Space",
        0xFF13 => "Pause",
        0xFF14 => "Scroll Lock",
        0xFF61 => "Print Screen",
        0xFF63 => "Insert",
        0xFFFF => "Delete",
        0xFF50 => "Home",
        0xFF57 => "End",
        0xFF55 => "Page Up",
        0xFF56 => "Page Down",
        0xFF51 => "Left",
        0xFF52 => "Up",
        0xFF53 => "Right",
        0xFF54 => "Down",
        0xFF0D => "Enter",
        0xFF09 => "Tab",
        0xFF08 => "Backspace",
        0x1008_FF14 => "Play",
        0x1008_FF15 => "Stop",
        0x1008_FF1C => "Record",
        _ => return to_char(sym).map_or_else(|| format!("Key {sym}"), |c| c.to_uppercase().collect()),
    };
    name.into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn characters_follow_the_modifiers() {
        // Keys: a, 1 with ! and a superscript, keypad 7, Cyrillic as second layout.
        let l = Layout { first: 10, per_key: 6, syms: vec![0x61, 0x41, 0x0100_0444, 0x0100_0424, 0, 0, 0x31, 0x21, 0, 0, 0xB9, 0, 0xFF95, 0xFFB7, 0, 0, 0, 0] };
        let t = |c, s| l.text(c, s);
        assert_eq!((t(10, 0), t(10, 1), t(10, CAPS), t(10, CAPS | 1)), (Some('a'), Some('A'), Some('A'), Some('a')));
        assert_eq!((t(10, 1 << 13), t(10, 1 << 13 | 1)), (Some('ф'), Some('Ф')));
        assert_eq!((t(11, 1), t(11, ALT_GR), t(12, NUM), t(12, 0), t(10, 4)), (Some('!'), Some('¹'), Some('7'), None, None));
        assert_eq!((l.code_of(0x31), l.code_of(0x99), l.plain(9)), (Some(11), None, 0));
        assert_eq!(key(l.sym(12, 0)), Some(Key::Home));
    }

    #[test]
    fn names_and_modifiers() {
        assert_eq!((key_name(0x72), key_name(0xFFC8), key_name(0xE9)), ("R".into(), "F11".into(), "É".into()));
        assert_eq!(mods(0x4D | NUM | CAPS), SHIFT | CTRL | ALT | SUPER);
        assert_eq!(u16::from(mask(SHIFT | SUPER)), 0x41);
        assert!(is_modifier(0xFFE3) && !is_modifier(0x72) && is_special(0xFFC6) && !is_special(0x72));
    }
}
