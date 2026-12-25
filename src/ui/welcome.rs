//! First start: a few choices, all of them easy to change later.

use super::home::{toggle, ROW_H};
use super::*;

pub fn paint(ui: &mut Ui, app: &App) {
    ui.status(app);
    let (cx, right) = (ui.w / 2.0, ui.right());
    let top = 84.0 + (ui.h - MIN_H) / 2.0;
    let line = |y: f32| rc(PAD, top + y, right + INNER - PAD, top + y + 24.0);
    ui.logo(rc(cx - 36.0, top, cx + 36.0, top + 72.0));
    ui.c.text("Welcome to System Audio Recorder", Font::Title, line(90.0), TEXT, Align::Center);
    ui.c.text("Records what you hear, never your microphone.", Font::Small, line(114.0), MUTED, Align::Center);
    if platform::hotkey_supported() {
        let how = format!("Press {} anywhere to start and stop.", app.settings.hotkey.label());
        ui.c.text(&how, Font::Small, line(132.0), MUTED, Align::Center);
    }

    let w = &app.welcome;
    let tray = format!("Keep running in {}", platform::TRAY);
    let mut rows = vec![
        (tray.as_str(), "The hotkey works after closing the window", w.tray, Hit::WelcomeTray),
        (platform::STARTUP, "Launches quietly in the background", w.startup, Hit::WelcomeStartup),
    ];
    if let Some((label, sub)) = platform::SHORTCUT {
        rows.insert(0, (label, sub, w.shortcut, Hit::WelcomeShortcut));
    }
    let mut y = top + 182.0;
    ui.card(rc(PAD, y, ui.w - PAD, y + ROW_H * rows.len() as f32));
    for (i, (label, sub, on, hit)) in rows.into_iter().enumerate() {
        if i > 0 {
            ui.divider(INNER, right, y);
        }
        ui.c.text(label, Font::Bold, rc(INNER, y + 7.0, right - 46.0, y + 26.0), TEXT, Align::Left);
        ui.c.text(sub, Font::Small, rc(INNER, y + 26.0, right - 46.0, y + 43.0), MUTED, Align::Left);
        toggle(ui, y, on, hit);
        y += ROW_H;
    }
    ui.c.text("You can change this at any time.", Font::Small, rc(PAD, y + 12.0, ui.w - PAD, y + 32.0), FAINT, Align::Center);
    ui.primary(rc(PAD, y + 48.0, ui.w - PAD, y + 92.0), "Get started", Hit::GetStarted, true);
    ui.footer(app, rc(PAD, y + 104.0, ui.w - PAD, y + 130.0), false);
}
