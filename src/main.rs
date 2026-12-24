#![cfg_attr(all(windows, not(test)), windows_subsystem = "windows")]
//! System Audio Recorder: records what the computer plays, never the
//! microphone.

mod app;
mod audio;
mod editor;
mod formats;
mod library;
mod platform;
mod settings;
mod ui;

use std::path::PathBuf;

/// What to do at launch. If the app already runs, that instance does it.
#[derive(Default, Debug, PartialEq)]
pub struct Start {
    /// Stay in the background (used by "start at login").
    pub hidden: bool,
    /// Start or stop recording. Handy for desktops without global hotkeys.
    pub toggle: bool,
    pub file: Option<PathBuf>,
}

#[derive(Debug, PartialEq)]
enum Command {
    Window(Start),
    Record(f64, Option<PathBuf>),
    Version,
    Help,
}

fn parse(mut args: impl Iterator<Item = String>) -> Command {
    let mut s = Start::default();
    while let Some(a) = args.next() {
        match a.as_str() {
            "--tray" => s.hidden = true,
            "--toggle" => s.toggle = true,
            "--version" => return Command::Version,
            "--record" => {
                return match args.next().and_then(|v| v.parse::<f64>().ok()).filter(|v| v.is_finite() && *v > 0.0) {
                    Some(secs) => Command::Record(secs, args.next().map(PathBuf::from)),
                    None => Command::Help,
                }
            }
            a if a.starts_with("--") => return Command::Help,
            _ => s.file = std::path::absolute(&a).ok(),
        }
    }
    Command::Window(s)
}

fn main() {
    match parse(std::env::args().skip(1)) {
        Command::Window(s) => platform::run(s),
        Command::Record(secs, file) => match app::record_once(secs, file) {
            Ok(p) => println!("{}", p.display()),
            Err(e) => {
                eprintln!("{e}");
                std::process::exit(1);
            }
        },
        Command::Version => println!("System Audio Recorder {}", env!("CARGO_PKG_VERSION")),
        Command::Help => println!("Usage: SystemAudioRecorder [file] [--tray] [--toggle] [--record <seconds> [file]] [--version]"),
    }
}

#[test]
fn command_line() {
    let p = |s: &str| parse(s.split_whitespace().map(String::from));
    assert_eq!(p("--tray"), Command::Window(Start { hidden: true, ..Default::default() }));
    assert_eq!(p("--record 2.5 a.wav"), Command::Record(2.5, Some("a.wav".into())));
    assert_eq!((p("--record x"), p("--record -1"), p("--nope"), p("--version")), (Command::Help, Command::Help, Command::Help, Command::Version));
    assert!(matches!(p("a.wav"), Command::Window(Start { file: Some(f), .. }) if f.is_absolute()));
}
