//! The whole interface. Screens paint through a `Canvas` and register what
//! can be clicked while they paint, so looks and behaviour never disagree.

pub mod canvas;
mod editor;
mod home;
mod library;
mod welcome;

pub use editor::{time_at, x_of};
pub use home::live_area;
pub use library::max_scroll;

use crate::app::{App, FooterKind, Hit, Prompt, Screen};
use crate::platform;
use canvas::*;

/// Smallest (and default) window content size.
pub const MIN_W: f32 = 460.0;
pub const MIN_H: f32 = 678.0;

/// Longest loudness history the main screen can show (bars).
pub const MAX_WAVE_BARS: usize = 400;

const PAD: f32 = 24.0;
/// Content inset inside cards.
const INNER: f32 = 44.0;

// Palette
pub const BG: u32 = 0x0B0B0D;
const CARD: Color = rgb(0x121215);
const BORDER: Color = rgb(0x222228);
const DIVIDER: Color = rgb(0x1C1C21);
const CONTROL: Color = rgb(0x1B1B20);
const CONTROL_HOVER: Color = rgb(0x24242B);
const CONTROL_BORDER: Color = rgb(0x2C2C34);
const TEXT: Color = rgb(0xEDEDEF);
const WHITE: Color = rgb(0xFFFFFF);
const MUTED: Color = rgb(0x8A8A94);
const FAINT: Color = rgb(0x5C5C66);
const ACCENT: Color = rgb(0x5B5BF0);
const ACCENT_HOVER: Color = rgb(0x6E6EF5);
const WAVE_A: u32 = 0x3B82F6;
const WAVE_B: u32 = 0x8B5CF6;
const GREEN: Color = rgb(0x4ADE80);
const GREEN_BG: Color = rgb(0x22C55E);
const AMBER: Color = rgb(0xFBBF24);
const RED: Color = rgb(0xF87171);
const RED_FILL: Color = rgb(0xDC2626);
const RED_HOVER: Color = rgb(0xEF4444);

/// One paint pass: draws, and collects the clickable areas.
pub struct Ui<'a> {
    pub c: &'a mut dyn Canvas,
    pub w: f32,
    pub h: f32,
    hover: Option<Hit>,
    regions: Vec<(Rect, Hit)>,
}

pub fn whole(size: (f32, f32)) -> Rect {
    rc(0.0, 0.0, size.0.max(MIN_W), size.1.max(MIN_H))
}

/// Tile with a little waveform.
pub fn draw_logo(c: &mut dyn Canvas, r: Rect) {
    let s = r.w() / 30.0;
    c.fill(r, 8.0 * s, rgb(0x16161C));
    c.stroke(r, 8.0 * s, 1.0, BORDER);
    for (i, h) in [6.0, 12.0, 18.0, 10.0, 14.0].into_iter().enumerate() {
        let x = r.l + (7.0 + i as f32 * 3.6) * s;
        let h = h * s / 2.0;
        c.fill(rc(x, r.cy() - h, x + 2.0 * s, r.cy() + h), s, Color::mix(WAVE_A, WAVE_B, i as f32 / 4.0));
    }
}

/// Paints the app and returns its clickable areas, topmost last.
pub fn paint(app: &App, c: &mut dyn Canvas) -> Vec<(Rect, Hit)> {
    let all = whole(app.size);
    let mut ui = Ui { c, w: all.r, h: all.b, hover: app.hover, regions: Vec::new() };
    ui.c.fill(all, 0.0, rgb(BG));
    match app.screen {
        Screen::Welcome => welcome::paint(&mut ui, app),
        Screen::Home => home::paint(&mut ui, app),
        Screen::Library => library::paint(&mut ui, app),
        Screen::Editor => editor::paint(&mut ui, app),
    }
    if let Some(p) = app.prompt {
        // Only the question can be clicked; the rest is dimmed.
        ui.regions.clear();
        ui.c.fill(all, 0.0, rgb(BG).alpha(0.78));
        prompt(&mut ui, p, app);
    }
    ui.regions
}

impl Ui<'_> {
    fn right(&self) -> f32 {
        self.w - INNER
    }

    /// Registers a clickable area; true while the mouse is over it.
    fn hit(&mut self, r: Rect, h: Hit) -> bool {
        self.regions.push((r, h));
        self.hover == Some(h)
    }

    fn card(&mut self, r: Rect) {
        self.c.fill(r, 12.0, CARD);
        self.c.stroke(r, 12.0, 1.0, BORDER);
    }

    fn circle(&mut self, x: f32, y: f32, r: f32, c: Color) {
        self.c.fill(rc(x - r, y - r, x + r, y + r), r, c);
    }

    fn divider(&mut self, l: f32, r: f32, y: f32) {
        self.c.fill(rc(l, y, r, y + 1.0), 0.0, DIVIDER);
    }

    /// Dark button without a label; returns the label opacity.
    fn plate(&mut self, r: Rect, radius: f32, hit: Hit, enabled: bool) -> f32 {
        let hover = enabled && self.hit(r, hit);
        let a = if enabled { 1.0 } else { 0.45 };
        self.c.fill(r, radius, if hover { CONTROL_HOVER } else { CONTROL }.alpha(a));
        self.c.stroke(r, radius, 1.0, CONTROL_BORDER.alpha(a));
        a
    }

    fn chip(&mut self, r: Rect, label: &str, hit: Hit, enabled: bool) {
        let a = self.plate(r, 7.0, hit, enabled);
        self.c.text(label, Font::Bold, r, TEXT.alpha(a), Align::Center);
    }

    /// Large button in the accent colour (or `fill`, with its hover colour).
    fn primary(&mut self, r: Rect, label: &str, hit: Hit, enabled: bool) {
        let hover = enabled && self.hit(r, hit);
        let a = if enabled { 1.0 } else { 0.45 };
        self.c.fill(r, 10.0, if hover { ACCENT_HOVER } else { ACCENT }.alpha(a));
        self.c.text(label, Font::Button, r, WHITE.alpha(a), Align::Center);
    }

    fn secondary(&mut self, r: Rect, label: &str, hit: Hit, enabled: bool) {
        let a = self.plate(r, 10.0, hit, enabled);
        self.c.text(label, Font::Button, r, TEXT.alpha(a), Align::Center);
    }

    /// An icon and a label, centred together. Returns the icon's centre x.
    fn icon_label(&mut self, r: Rect, label: &str, c: Color) -> f32 {
        let x = r.cx() - (self.c.text_width(label, Font::Button) + 18.0) / 2.0;
        self.c.text(label, Font::Button, rc(x + 18.0, r.t, r.r, r.b), c, Align::Left);
        x + 4.5
    }

    fn play_icon(&mut self, x: f32, y: f32, size: f32, c: Color) {
        let h = size / 2.0;
        self.c.polygon(&[(x - h * 0.8, y - h), (x + h, y), (x - h * 0.8, y + h)], c);
    }

    fn pause_icon(&mut self, x: f32, y: f32, size: f32, c: Color) {
        let h = size / 2.0;
        self.c.fill(rc(x - h * 0.8, y - h, x - h * 0.2, y + h), 1.0, c);
        self.c.fill(rc(x + h * 0.2, y - h, x + h * 0.8, y + h), 1.0, c);
    }

    fn logo(&mut self, r: Rect) {
        draw_logo(self.c, r);
    }

    fn back(&mut self) {
        let r = rc(PAD, 20.0, PAD + 30.0, 50.0);
        self.plate(r, 8.0, Hit::Back, true);
        let (x, y) = (r.cx() - 1.0, r.cy());
        self.c.line((x + 3.0, y - 6.0), (x - 3.0, y), 1.8, TEXT);
        self.c.line((x - 3.0, y), (x + 3.0, y + 6.0), 1.8, TEXT);
    }

    /// READY / RECORDING / PAUSED, top right. Returns its left edge.
    fn status(&mut self, app: &App) -> f32 {
        let (label, w, fg, bg) = match &app.recorder {
            None => ("READY", 82.0, GREEN, GREEN_BG),
            Some(r) if r.is_paused() => ("PAUSED", 88.0, AMBER, AMBER),
            Some(_) => ("RECORDING", 112.0, RED, RED_FILL),
        };
        let r = rc(self.w - PAD - w, 22.0, self.w - PAD, 48.0);
        self.c.fill(r, 13.0, bg.alpha(0.12));
        self.c.stroke(r, 13.0, 1.0, bg.alpha(0.35));
        self.circle(r.l + 15.0, r.cy(), 3.5, fg);
        self.c.text(label, Font::Caps, rc(r.l + 25.0, r.t, r.r, r.b), fg, Align::Left);
        r.l
    }

    fn header_chip(&mut self, right: f32, w: f32, label: &str, hit: Hit) -> f32 {
        self.small_chip(rc(right - w, 22.0, right, 48.0), label, hit)
    }

    fn small_chip(&mut self, r: Rect, label: &str, hit: Hit) -> f32 {
        let hover = self.hit(r, hit);
        self.c.fill(r, 13.0, if hover { CONTROL_HOVER } else { CONTROL });
        self.c.stroke(r, 13.0, 1.0, CONTROL_BORDER);
        self.c.text(label, Font::Caps, r, if hover { TEXT } else { MUTED }, Align::Center);
        r.l
    }

    /// The message line at the bottom, with a Trim shortcut after recording.
    fn footer(&mut self, app: &App, r: Rect, trim: bool) {
        let c = match app.footer_kind {
            FooterKind::None => return,
            FooterKind::Success if self.hover == Some(Hit::Footer) => rgb(0x86EFAC),
            FooterKind::Success => GREEN,
            FooterKind::Error => RED,
            FooterKind::Info => MUTED,
        };
        if app.footer_kind == FooterKind::Success {
            self.hit(r, Hit::Footer);
        }
        if trim && app.can_trim_last() {
            let chip = rc(r.r - 56.0, r.t, r.r, r.b);
            self.c.text(&app.footer, Font::Small, rc(r.l, r.t, chip.l - 8.0, r.b), c, Align::Left);
            self.chip(chip, "Trim", Hit::FooterTrim, true);
        } else {
            self.c.text(&app.footer, Font::Small, r, c, Align::Center);
        }
    }
}

/// A question in the middle of the window.
fn prompt(ui: &mut Ui, p: Prompt, app: &App) {
    let (cx, top) = (ui.w / 2.0, (ui.h - 210.0) / 2.0 - 40.0);
    let r = rc(cx - 190.0, top, cx + 190.0, top + 210.0);
    ui.c.fill(r, 14.0, CARD);
    ui.c.stroke(r, 14.0, 1.0, CONTROL_BORDER);
    ui.logo(rc(cx - 24.0, r.t + 24.0, cx + 24.0, r.t + 72.0));
    let name;
    let (title, one, two, no, yes) = match p {
        Prompt::Replace => {
            name = app.editor.as_ref().and_then(|e| e.path.file_name()).unwrap_or_default().to_string_lossy().into_owned();
            ("Replace the original?", name.as_str(), "The parts you cut off will be gone for good.", "Cancel", "Replace")
        }
    };
    let line = |y: f32| rc(r.l + 20.0, r.t + y, r.r - 20.0, r.t + y + 18.0);
    ui.c.text(title, Font::Title, rc(r.l, r.t + 84.0, r.r, r.t + 110.0), TEXT, Align::Center);
    ui.c.text(one, Font::Small, line(110.0), MUTED, Align::Center);
    ui.c.text(two, Font::Small, line(127.0), MUTED, Align::Center);
    ui.secondary(rc(r.l + 24.0, r.b - 60.0, cx - 5.0, r.b - 20.0), no, Hit::PromptNo, true);
    ui.primary(rc(cx + 5.0, r.b - 60.0, r.r - 24.0, r.b - 20.0), yes, Hit::PromptYes, true);
}

/// "mm:ss.cc", or "h:mm:ss.cc" for long files.
pub fn fmt_precise(t: f64) -> String {
    let cs = (t.max(0.0) * 100.0).round() as u64;
    let (s, c) = (cs / 100, cs % 100);
    if s >= 3600 {
        format!("{}:{:02}:{:02}.{:02}", s / 3600, s / 60 % 60, s % 60, c)
    } else {
        format!("{:02}:{:02}.{:02}", s / 60, s % 60, c)
    }
}

/// "hh:mm:ss"
pub fn fmt_clock(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    format!("{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
}

/// "m:ss" or "h:mm:ss"
pub fn fmt_short(secs: f64) -> String {
    let s = secs.max(0.0) as u64;
    if s >= 3600 {
        format!("{}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60)
    } else {
        format!("{}:{:02}", s / 60, s % 60)
    }
}

#[test]
fn times_read_well() {
    assert_eq!((fmt_precise(59.999).as_str(), fmt_precise(3661.5).as_str()), ("01:00.00", "1:01:01.50"));
    assert_eq!((fmt_clock(3661.9).as_str(), fmt_short(61.0).as_str(), fmt_short(7325.0).as_str()), ("01:01:01", "1:01", "2:02:05"));
}
