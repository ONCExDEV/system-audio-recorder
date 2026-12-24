//! The list of recordings: play, trim, rename and delete.

use super::*;
use crate::library::{fmt_date, fmt_size, Item};
use std::time::{Duration, SystemTime};

const TOP: f32 = 66.0;
const ROW_H: f32 = 56.0;

fn list_rect(w: f32, h: f32) -> Rect {
    rc(PAD, TOP, w - PAD, h - 78.0)
}

/// How far the list can scroll at this window size.
pub fn max_scroll(items: usize, w: f32, h: f32) -> f32 {
    (items as f32 * ROW_H + 12.0 - list_rect(w.max(MIN_W), h.max(MIN_H)).h()).max(0.0)
}

pub fn paint(ui: &mut Ui, app: &App) {
    ui.back();
    let pill = ui.status(app);
    let chip = ui.header_chip(pill - 8.0, 86.0, "OPEN FILE", Hit::OpenFile);
    ui.c.text("Recordings", Font::Title, rc(PAD + 42.0, 20.0, chip - 6.0, 50.0), TEXT, Align::Left);

    let r = list_rect(ui.w, ui.h);
    let lib = &app.library;
    ui.card(r);
    if lib.items.is_empty() && !lib.loader.busy() {
        let y = r.cy();
        ui.c.text("No recordings yet", Font::Title, rc(r.l, y - 26.0, r.r, y), TEXT, Align::Center);
        let hint = if app.hotkey_ok { format!("Press {} to make your first one", app.settings.hotkey.label()) } else { "Go back and press Start Recording".into() };
        ui.c.text(&hint, Font::Small, rc(r.l, y, r.r, y + 20.0), MUTED, Align::Center);
    }

    ui.c.clip(Some(r.inset(1.0)));
    let now = SystemTime::now();
    let today = platform::local_time(now);
    let yesterday = platform::local_time(now - Duration::from_secs(86_400));
    let first = (lib.scroll / ROW_H) as usize;
    for (i, item) in lib.items.iter().enumerate().skip(first) {
        let t = r.t + 6.0 + i as f32 * ROW_H - lib.scroll;
        if t > r.b {
            break;
        }
        let date = fmt_date(platform::local_time(item.modified), today, yesterday);
        // Rows that are partly scrolled away are clickable only where visible.
        let before = ui.regions.len();
        row(ui, app, i, item, rc(r.l + 6.0, t, r.r - 6.0, t + ROW_H), &date);
        for (a, _) in &mut ui.regions[before..] {
            a.t = a.t.max(r.t);
            a.b = a.b.min(r.b);
        }
    }
    ui.c.clip(None);

    let max = max_scroll(lib.items.len(), ui.w, ui.h);
    if max > 0.0 {
        let track = r.h() - 12.0;
        let h = (track * r.h() / (r.h() + max)).max(24.0);
        let y = r.t + 6.0 + (track - h) * (lib.scroll / max);
        ui.c.fill(rc(r.r - 5.0, y, r.r - 2.0, y + h), 1.5, rgb(0x3A3A44));
    }

    ui.secondary(rc(PAD, ui.h - 68.0, ui.w - PAD, ui.h - 32.0), "Open folder", Hit::FolderOpen, true);
    ui.footer(app, rc(PAD, ui.h - 29.0, ui.w - PAD, ui.h - 5.0), false);
}

fn row(ui: &mut Ui, app: &App, i: usize, item: &Item, r: Rect, date: &str) {
    let lib = &app.library;
    let selected = lib.selected == Some(i);
    if ui.hit(r, Hit::Row(i)) || selected {
        ui.c.fill(rc(r.l, r.t + 2.0, r.r, r.b - 2.0), 8.0, rgb(if selected { 0x1D1D26 } else { 0x17171B }));
    }

    let play = rc(r.l + 8.0, r.cy() - 16.0, r.l + 40.0, r.cy() + 16.0);
    let hover = ui.hit(play, Hit::RowPlay(i));
    let playing = lib.playing(&item.path);
    ui.c.fill(play, 16.0, if playing.is_some() || hover { ACCENT } else { rgb(0x26262E) });
    if playing.is_some() {
        ui.pause_icon(play.cx(), play.cy(), 11.0, WHITE);
    } else {
        ui.play_icon(play.cx() + 1.0, play.cy(), 11.0, WHITE);
    }

    // Buttons on the right: trim, rename, delete.
    let (t, b) = (r.cy() - 14.0, r.cy() + 14.0);
    let del = rc(r.r - 36.0, t, r.r - 8.0, b);
    let ren = rc(del.l - 32.0, t, del.l - 4.0, b);
    let trim = rc(ren.l - 50.0, t, ren.l - 4.0, b);
    let text = rc(play.r + 12.0, r.t, trim.l - 8.0, r.b);

    if let Some(f) = lib.rename.as_ref().filter(|_| selected) {
        let field = rc(text.l - 6.0, r.cy() - 15.0, r.r - 8.0, r.cy() + 15.0);
        ui.hit(field, Hit::RenameField);
        ui.c.fill(field, 7.0, rgb(BG));
        ui.c.stroke(field, 7.0, 1.0, ACCENT);
        let before: String = f.chars[..f.caret].iter().collect();
        let all: String = f.chars.iter().collect();
        let (x, w) = (ui.c.text_width(&before, Font::Bold), ui.c.text_width(&all, Font::Bold));
        // Long names slide so the caret stays in view.
        let room = field.w() - 16.0;
        let shift = (x - room).max(0.0);
        ui.c.clip(Some(rc(field.l + 6.0, field.t, field.r - 6.0, field.b)));
        let l = field.l + 8.0 - shift;
        ui.c.text(&all, Font::Bold, rc(l, field.t, l + w + 20.0, field.b), TEXT, Align::Left);
        ui.c.fill(rc(l + x, field.t + 7.0, l + x + 1.0, field.b - 7.0), 0.0, WHITE);
        ui.c.clip(Some(list_rect(ui.w, ui.h).inset(1.0)));
        return;
    }

    ui.c.text(&item.name, Font::Bold, rc(text.l, r.t + 10.0, text.r, r.t + 28.0), TEXT, Align::Left);
    let sub = rc(text.l, r.t + 28.0, text.r, r.t + 46.0);
    if let Some(pos) = playing {
        let total = item.secs.unwrap_or(0.0);
        ui.c.text(&format!("{} / {}", fmt_short(pos), fmt_short(total)), Font::Small, sub, ACCENT_HOVER, Align::Left);
        let bar = rc(text.l, r.b - 9.0, text.r, r.b - 6.0);
        ui.c.fill(bar, 1.5, rgb(0x2A2A31));
        let x = bar.l + bar.w() * (pos / total.max(0.01)).clamp(0.0, 1.0) as f32;
        ui.c.fill(rc(bar.l, bar.t, x.max(bar.l + 3.0), bar.b), 1.5, ACCENT);
    } else {
        let mut s = item.secs.map(|s| fmt_short(s) + "  \u{00B7}  ").unwrap_or_default();
        s += &format!("{}  \u{00B7}  {}  \u{00B7}  {}", item.format.label(), fmt_size(item.size), date);
        ui.c.text(&s, Font::Small, sub, MUTED, Align::Left);
    }

    ui.chip(trim, "Trim", Hit::RowTrim(i), true);
    ui.plate(ren, 7.0, Hit::RowRename(i), true);
    // Pencil
    let (x, y) = (ren.cx(), ren.cy());
    ui.c.line((x - 4.0, y + 4.0), (x + 4.0, y - 4.0), 3.0, MUTED);
    ui.c.polygon(&[(x - 6.5, y + 6.5), (x - 5.8, y + 3.0), (x - 3.0, y + 5.8)], MUTED);
    // Bin
    ui.plate(del, 7.0, Hit::RowDelete(i), true);
    let (x, y) = (del.cx(), del.cy());
    let c = if ui.hover == Some(Hit::RowDelete(i)) { RED } else { MUTED };
    ui.c.line((x - 5.5, y - 4.0), (x + 5.5, y - 4.0), 1.4, c);
    ui.c.line((x - 2.0, y - 6.0), (x + 2.0, y - 6.0), 1.4, c);
    ui.c.stroke(rc(x - 4.2, y - 3.5, x + 4.2, y + 6.5), 1.5, 1.4, c);
}
