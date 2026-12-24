//! Trim screen: zoomable waveform with two handles.

use super::*;
use crate::editor::{Editor, Handle};

const ROW_H: f32 = 50.0;

/// Time to x inside the waveform, for a window `w` wide showing `view`.
pub fn x_of(t: f64, view: (f64, f64), w: f32) -> f32 {
    let (a, b) = view;
    if b <= a {
        return INNER;
    }
    INNER + ((t - a) / (b - a)) as f32 * (w.max(MIN_W) - INNER * 2.0)
}

/// x inside the waveform to time.
pub fn time_at(x: f32, view: (f64, f64), w: f32) -> f64 {
    let p = ((x - INNER) / (w.max(MIN_W) - INNER * 2.0)).clamp(0.0, 1.0) as f64;
    view.0 + p * (view.1 - view.0)
}

pub fn paint(ui: &mut Ui, app: &App) {
    let Some(e) = &app.editor else { return };
    let (w, right) = (ui.w, ui.right());
    let name = e.path.file_name().unwrap_or_default().to_string_lossy();
    ui.back();
    let pill = ui.status(app);
    ui.c.text(&name, Font::Title, rc(PAD + 42.0, 20.0, pill - 10.0, 50.0), TEXT, Align::Left);

    // Controls stick to the bottom; the waveform takes the rest.
    let bottom = ui.h - 14.0;
    let rows = bottom - 246.0;
    let card = rc(PAD, 66.0, w - PAD, rows - 16.0);
    ui.card(card);
    waveform(ui, e, rc(INNER, 84.0, right, card.b - 100.0));
    overview(ui, e, rc(INNER, card.b - 86.0, right, card.b - 64.0));

    let (va, vb) = e.view();
    let labels = rc(INNER, card.b - 58.0, right, card.b - 40.0);
    ui.c.text(&fmt_precise(va), Font::Small, labels, FAINT, Align::Left);
    ui.c.text(&fmt_precise(vb), Font::Small, labels, FAINT, Align::Right);
    ui.c.text(&format!("Length  {}", fmt_precise(e.end - e.start)), Font::Bold, labels, TEXT, Align::Center);
    let hint = match e.loading() {
        Some(p) => format!("Loading waveform\u{2026}  {}%", (p * 100.0) as u32),
        None if e.is_zoomed() => {
            format!("Zoom {:.0}\u{00D7}  \u{00B7}  Scroll to zoom  \u{00B7}  Shift + scroll to move  \u{00B7}  Drag the strip", e.duration() / (vb - va).max(1e-9))
        }
        None => "Drag the handles to cut  \u{00B7}  Scroll to zoom  \u{00B7}  Space to play".into(),
    };
    ui.c.text(&hint, Font::Small, rc(INNER, card.b - 34.0, right, card.b - 16.0), MUTED, Align::Center);

    // Start and end
    ui.card(rc(PAD, rows, w - PAD, rows + ROW_H * 2.0));
    ui.divider(INNER, right, rows + ROW_H);
    let sides = [("Start", Handle::Start, e.start, e.start), ("End", Handle::End, e.end, e.duration() - e.end)];
    for (i, (label, h, at, cut)) in sides.into_iter().enumerate() {
        let t = rows + ROW_H * i as f32;
        let ctrl = |l: f32, r: f32| rc(right - l, t + 11.0, right - r, t + 39.0);
        ui.c.text(label, Font::Bold, rc(INNER, t + 7.0, right - 236.0, t + 26.0), if e.active == h { ACCENT_HOVER } else { TEXT }, Align::Left);
        let sub = match cut {
            c if c < 0.005 => "Nothing cut".into(),
            c if c < 60.0 => format!("Cuts {c:.2} s"),
            c => format!("Cuts {}", fmt_precise(c)),
        };
        ui.c.text(&sub, Font::Small, rc(INNER, t + 26.0, right - 236.0, t + 43.0), MUTED, Align::Left);
        ui.c.text(&fmt_precise(at), Font::Bold, ctrl(230.0, 116.0), TEXT, Align::Right);
        ui.chip(ctrl(108.0, 78.0), "\u{2212}", Hit::Nudge(h, -1), true);
        ui.chip(ctrl(74.0, 44.0), "+", Hit::Nudge(h, 1), true);
        let p = ctrl(36.0, 0.0);
        ui.plate(p, 7.0, Hit::Preview(h), true);
        ui.play_icon(p.cx() + 1.0, p.cy(), 10.0, TEXT);
    }

    let play = rc(PAD, bottom - 130.0, w - PAD, bottom - 90.0);
    ui.plate(play, 10.0, Hit::PlayPause, true);
    if e.is_playing() {
        let x = ui.icon_label(play, "Pause", TEXT);
        ui.pause_icon(x, play.cy(), 11.0, TEXT);
    } else {
        let x = ui.icon_label(play, "Play selection", TEXT);
        ui.play_icon(x, play.cy(), 11.0, TEXT);
    }

    let ready = e.loading().is_none() && e.load_error().is_none() && app.saving.is_none();
    let copy = if app.saving.is_some() { "Saving\u{2026}" } else { "Save as copy" };
    ui.primary(rc(PAD, bottom - 78.0, w / 2.0 - 4.0, bottom - 36.0), copy, Hit::SaveCopy, ready);
    ui.secondary(rc(w / 2.0 + 4.0, bottom - 78.0, w - PAD, bottom - 36.0), "Replace original", Hit::Replace, ready);
    ui.footer(app, rc(PAD, bottom - 26.0, w - PAD, bottom), false);
}

fn waveform(ui: &mut Ui, e: &Editor, r: Rect) {
    let view = e.view();
    let (xs, xe) = (x_of(e.start, view, ui.w), x_of(e.end, view, ui.w));
    ui.hit(rc(r.l - 8.0, r.t - 6.0, r.r + 8.0, r.b + 6.0), Hit::Wave);

    // Handles can be outside the visible part when zoomed in.
    ui.c.clip(Some(rc(r.l - 7.0, r.t - 5.0, r.r + 7.0, r.b + 5.0)));
    if xe > r.l && xs < r.r {
        ui.c.fill(rc(xs.max(r.l), r.t, xe.min(r.r), r.b), 0.0, ACCENT.alpha(0.07));
    }
    let n = (r.w() / 2.0) as usize;
    let step = r.w() / n.max(1) as f32;
    for (i, p) in e.columns(n, view.0, view.1).into_iter().enumerate() {
        let x = r.l + i as f32 * step;
        let h = 2.0 + p.powf(0.7) * (r.h() - 6.0);
        let mid = x + step * 0.35;
        let c = if mid >= xs && mid <= xe { Color::mix(WAVE_A, WAVE_B, i as f32 / n as f32) } else { rgb(0x2E2E36) };
        ui.c.fill(rc(x, r.cy() - h / 2.0, x + step * 0.7, r.cy() + h / 2.0), 0.7, c);
    }
    for (x, h) in [(xs, Handle::Start), (xe, Handle::End)] {
        if x < r.l - 7.0 || x > r.r + 7.0 {
            continue;
        }
        let c = if e.active == h { WHITE } else { rgb(0xB4B4BC) };
        ui.c.fill(rc(x - 1.0, r.t - 4.0, x + 1.0, r.b + 4.0), 0.0, c);
        ui.c.fill(rc(x - 6.0, r.cy() - 15.0, x + 6.0, r.cy() + 15.0), 5.0, c);
        for dy in [-4.0, 0.0, 4.0] {
            ui.c.fill(rc(x - 3.0, r.cy() + dy - 0.6, x + 3.0, r.cy() + dy + 0.6), 0.0, rgb(0x3A3A44));
        }
    }
    if e.is_playing() || (e.playhead > e.start + 0.01 && e.playhead < e.end - 0.01) {
        let x = x_of(e.playhead, view, ui.w);
        ui.c.fill(rc(x - 0.75, r.t, x + 0.75, r.b), 0.0, WHITE.alpha(0.9));
        ui.circle(x, r.t, 3.5, WHITE);
    }
    ui.c.clip(None);
}

/// The whole file in a strip, with the visible part highlighted.
fn overview(ui: &mut Ui, e: &Editor, r: Rect) {
    let hover = ui.hit(rc(r.l, r.t - 4.0, r.r, r.b + 4.0), Hit::Overview);
    let d = e.duration().max(1e-9);
    ui.c.fill(r, 4.0, rgb(0x18181D));
    let n = (r.w() / 2.0) as usize;
    let cols = e.columns(n, 0.0, d);
    // Scale to the loudest part so quiet recordings still show a shape.
    let max = cols.iter().copied().fold(0.02f32, f32::max);
    let at = |t: f64| r.l + (t / d) as f32 * r.w();
    for (i, p) in cols.into_iter().enumerate() {
        let x = r.l + i as f32 * 2.0;
        let h = 1.0 + (p / max).powf(0.7) * (r.h() - 6.0);
        let c = if x >= at(e.start) && x <= at(e.end) { rgb(0x6C6CF7).alpha(0.75) } else { rgb(0x34343C) };
        ui.c.fill(rc(x, r.cy() - h / 2.0, x + 1.6, r.cy() + h / 2.0), 0.0, c);
    }
    if e.is_zoomed() {
        let (a, b) = e.view();
        let win = rc(at(a), r.t - 2.0, at(b).max(at(a) + 4.0), r.b + 2.0);
        ui.c.fill(win, 4.0, WHITE.alpha(if hover { 0.14 } else { 0.08 }));
        ui.c.stroke(win, 4.0, 1.0, WHITE.alpha(0.55));
    }
}
