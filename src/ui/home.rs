//! Main screen: live waveform, record button and settings.

use super::*;
use crate::formats::Format;
use crate::settings::BITRATES;

pub const ROW_H: f32 = 50.0;
const ROWS: usize = 6;

pub fn paint(ui: &mut Ui, app: &App) {
    // Extra height beyond the minimum goes to the waveform.
    let extra = ui.h - MIN_H;
    ui.logo(rc(PAD, 20.0, PAD + 30.0, 50.0));
    let pill = ui.status(app);
    let chip = ui.header_chip(pill - 8.0, 72.0, "LIBRARY", Hit::OpenLibrary);
    ui.c.text("System Audio Recorder", Font::Title, rc(PAD + 42.0, 20.0, chip - 6.0, 50.0), TEXT, Align::Left);

    recorder(ui, app, extra);
    settings(ui, app, 334.0 + extra);
    let t = 334.0 + extra + ROW_H * ROWS as f32 + 8.0;
    ui.footer(app, rc(PAD, t, ui.w - PAD, t + 26.0), true);
}

/// What moves while recording: the waveform, and once a second the timer.
pub fn live_area(size: (f32, f32), timer: bool) -> Rect {
    let all = whole(size);
    let extra = all.b - MIN_H;
    rc(INNER - 2.0, 80.0, all.r - INNER + 2.0, if timer { 200.0 } else { 152.0 } + extra)
}

fn recorder(ui: &mut Ui, app: &App, extra: f32) {
    let right = ui.right();
    ui.card(rc(PAD, 66.0, ui.w - PAD, 296.0 + extra));

    // As many bars as fit; the newest level is on the right.
    let bars = (((right - INNER) + 3.0) / 6.0) as usize;
    let x0 = INNER + ((right - INNER) - (bars as f32 * 6.0 - 3.0)) / 2.0;
    let (cy, half) = (118.0 + extra / 2.0, 30.0 + extra / 2.0 * 0.85);
    let shown = app.waves.len().min(bars);
    for i in 0..bars {
        let p = i as f32 / (bars - 1).max(1) as f32;
        let (h, c) = if app.recorder.is_some() {
            let level = if i + shown < bars { 0.0 } else { app.waves[app.waves.len() + i - bars] };
            (3.0 + level * (half * 2.0 - 3.0), Color::mix(WAVE_A, WAVE_B, p))
        } else {
            // Calm static wave while idle: a soft bell-shaped ripple.
            let bell = (p * std::f32::consts::PI).sin().max(0.0).powf(1.5);
            let ripple = 0.55 + 0.45 * (p * 23.0).sin() * (p * 7.0 + 1.0).cos();
            (3.0 + (22.0 + extra * 0.3) * bell * ripple.abs(), rgb(0x26262E))
        };
        let x = x0 + i as f32 * 6.0;
        ui.c.fill(rc(x, cy - h / 2.0, x + 3.0, cy + h / 2.0), 1.5, c);
    }

    let paused = app.recorder.as_ref().is_some_and(|r| r.is_paused());
    let secs = app.recorder.as_ref().map_or(0.0, |r| r.seconds());
    let tc = if app.recorder.is_none() || paused { FAINT } else { TEXT };
    ui.c.text(&fmt_clock(secs), Font::Timer, rc(INNER, 156.0 + extra, right, 200.0 + extra), tc, Align::Center);
    let sub = if paused {
        "Paused  \u{00B7}  nothing is being recorded".to_string()
    } else if app.recorder.is_some() {
        "Recording system audio  \u{00B7}  microphone is never recorded".to_string()
    } else if app.hotkey_ok {
        format!("Press {} anywhere to start", app.settings.hotkey.label())
    } else if !platform::hotkey_supported() {
        "Records what you hear, never the microphone".to_string()
    } else {
        "Set a hotkey below to record from anywhere".to_string()
    };
    ui.c.text(&sub, Font::Small, rc(INNER, 200.0 + extra, right, 220.0 + extra), MUTED, Align::Center);

    let btn = rc(INNER, 236.0 + extra, right, 276.0 + extra);
    if app.recorder.is_none() {
        let hover = ui.hit(btn, Hit::Record);
        ui.c.fill(btn, 10.0, if hover { ACCENT_HOVER } else { ACCENT });
        let x = ui.icon_label(btn, "Start Recording", WHITE);
        ui.circle(x, btn.cy(), 4.5, WHITE);
        return;
    }
    let pause = rc(btn.l, btn.t, btn.l + 120.0, btn.b);
    ui.plate(pause, 10.0, Hit::Pause, true);
    let x = ui.icon_label(pause, if paused { "Resume" } else { "Pause" }, TEXT);
    if paused {
        ui.play_icon(x, pause.cy(), 10.0, TEXT);
    } else {
        ui.pause_icon(x, pause.cy(), 11.0, TEXT);
    }
    let stop = rc(pause.r + 8.0, btn.t, btn.r, btn.b);
    let hover = ui.hit(stop, Hit::Record);
    ui.c.fill(stop, 10.0, if hover { RED_HOVER } else { RED_FILL });
    let x = ui.icon_label(stop, "Stop Recording", WHITE);
    ui.c.fill(rc(x - 4.5, stop.cy() - 4.5, x + 4.5, stop.cy() + 4.5), 2.0, WHITE);
}

/// About how many megabytes an hour takes.
fn mb_per_hour(f: Format, kbps: u32) -> String {
    match f {
        Format::Wav => "Lossless  \u{00B7}  ~690 MB/hour".into(),
        Format::Flac => "~250\u{2013}450 MB per hour".into(),
        _ => {
            let mb = (kbps as f32 * 0.45).round();
            if kbps == 192 { format!("Recommended  \u{00B7}  ~{mb} MB/hour") } else { format!("~{mb} MB per hour") }
        }
    }
}

fn settings(ui: &mut Ui, app: &App, top: f32) {
    let right = ui.right();
    let s = &app.settings;
    let idle = app.recorder.is_none();
    ui.c.text("SETTINGS", Font::Caps, rc(PAD + 2.0, top - 28.0, 200.0, top - 12.0), MUTED, Align::Left);
    // Unlike closing the window, this never leaves anything in the tray.
    ui.small_chip(rc(ui.w - PAD - 82.0, top - 32.0, ui.w - PAD, top - 6.0), "QUIT SAR", Hit::Quit);
    if platform::SHORTCUT.is_some() && !app.has_shortcut {
        let r = ui.w - PAD - 90.0;
        ui.small_chip(rc(r - 112.0, top - 32.0, r, top - 6.0), "ADD SHORTCUT", Hit::AddShortcut);
    }
    ui.card(rc(PAD, top, ui.w - PAD, top + ROW_H * ROWS as f32));
    let y = |i: usize| top + ROW_H * i as f32;
    for i in 1..ROWS {
        ui.divider(INNER, right, y(i));
    }
    let control = |i: usize, w: f32| rc(right - w, y(i) + 11.0, right, y(i) + 39.0);
    let row = |ui: &mut Ui, i: usize, label: &str, sub: &str, c: Color, w: f32| {
        let r = right - w - 10.0;
        ui.c.text(label, Font::Bold, rc(INNER, y(i) + 7.0, r, y(i) + 26.0), TEXT, Align::Left);
        ui.c.text(sub, Font::Small, rc(INNER, y(i) + 26.0, r, y(i) + 43.0), c, Align::Left);
    };

    let chip = control(0, 150.0);
    if app.capturing {
        row(ui, 0, "Recording hotkey", "Press the new keys  \u{00B7}  Esc to cancel", ACCENT_HOVER, 150.0);
        ui.hit(chip, Hit::Hotkey);
        ui.c.fill(chip, 7.0, ACCENT.alpha(0.12));
        ui.c.stroke(chip, 7.0, 1.0, ACCENT);
        ui.c.text("Press keys\u{2026}", Font::Bold, chip, ACCENT_HOVER, Align::Center);
    } else {
        let manual = !platform::hotkey_supported();
        let (sub, c) = if manual {
            ("Set one in your system settings", MUTED)
        } else if app.hotkey_ok { ("Start and stop from anywhere", MUTED) } else { ("Not active  \u{00B7}  click to choose another", RED) };
        row(ui, 0, "Recording hotkey", sub, c, 150.0);
        ui.chip(chip, &if manual { "Show how".into() } else { s.hotkey.label() }, Hit::Hotkey, true);
    }

    row(ui, 1, "Save location", &s.folder.display().to_string(), MUTED, 150.0);
    let c = control(1, 150.0);
    ui.chip(rc(c.l, c.t, c.l + 80.0, c.b), "Change", Hit::FolderChange, idle);
    ui.chip(rc(c.l + 86.0, c.t, c.r, c.b), "Open", Hit::FolderOpen, true);

    let formats = platform::RECORD_FORMATS;
    let w = 50.0 * formats.len() as f32;
    let sub = match s.format {
        Format::Wav => "Plays everywhere, large",
        Format::Flac => "Perfect copy, smaller",
        Format::Mp3 => "Plays everywhere",
        Format::M4a => "Small and good",
    };
    row(ui, 2, "Format", sub, MUTED, w);
    let items: Vec<_> = formats.iter().map(|&f| (f.label().to_string(), f == s.format, Hit::Format(f))).collect();
    segmented(ui, control(2, w), &items, idle);

    row(ui, 3, "Quality", &mb_per_hour(s.format, s.bitrate), MUTED, 200.0);
    let lossy = s.format.is_lossy();
    let items: Vec<_> = BITRATES.iter().map(|&b| (b.to_string(), lossy && b == s.bitrate, Hit::Bitrate(b))).collect();
    segmented(ui, control(3, 200.0), &items, idle && lossy);

    row(ui, 4, &format!("Keep running in {}", platform::TRAY), if s.close_to_tray { "Closing the window keeps the hotkey active" } else { "Closing the window quits SAR" }, MUTED, 40.0);
    toggle(ui, y(4), s.close_to_tray, Hit::Tray);
    row(ui, 5, platform::STARTUP, "Launches quietly in the background", MUTED, 40.0);
    toggle(ui, y(5), app.startup, Hit::Startup);
}

fn segmented(ui: &mut Ui, r: Rect, items: &[(String, bool, Hit)], enabled: bool) {
    let a = if enabled { 1.0 } else { 0.4 };
    ui.c.fill(r, 7.0, CONTROL.alpha(a));
    ui.c.stroke(r, 7.0, 1.0, CONTROL_BORDER.alpha(a));
    let w = r.w() / items.len() as f32;
    for (i, (label, selected, hit)) in items.iter().enumerate() {
        let part = rc(r.l + w * i as f32, r.t, r.l + w * (i + 1) as f32, r.b);
        let hover = enabled && ui.hit(part, *hit);
        if *selected {
            ui.c.fill(part.inset(3.0), 5.0, rgb(0x30303A).alpha(a));
        } else if hover {
            ui.c.fill(part.inset(3.0), 5.0, CONTROL_HOVER);
        }
        ui.c.text(label, Font::Bold, part, if *selected { TEXT } else { MUTED }.alpha(a), Align::Center);
    }
}

/// The whole row switches it.
pub fn toggle(ui: &mut Ui, top: f32, on: bool, hit: Hit) {
    let right = ui.right();
    let hover = ui.hit(rc(INNER, top, right, top + ROW_H), hit);
    let r = rc(right - 36.0, top + 15.0, right, top + 35.0);
    let track = match (on, hover) {
        (true, true) => ACCENT_HOVER,
        (true, false) => ACCENT,
        (false, true) => rgb(0x34343C),
        (false, false) => rgb(0x2A2A31),
    };
    ui.c.fill(r, 10.0, track);
    let (x, c) = if on { (r.r - 10.0, WHITE) } else { (r.l + 10.0, rgb(0xB4B4BC)) };
    ui.circle(x, r.cy(), 7.0, c);
}
