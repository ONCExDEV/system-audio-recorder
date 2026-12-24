//! Finder, trash, dialogs, notifications and starting at login.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use objc2::MainThreadMarker;
use objc2_app_kit::{NSModalResponseOK, NSOpenPanel, NSWorkspace};
use objc2_foundation::{NSArray, NSFileManager, NSString, NSURL};

use crate::platform::unix::home;

pub const BUNDLE_ID: &str = "io.github.oncexdev.system-audio-recorder";

fn url(p: &Path, folder: bool) -> objc2::rc::Retained<NSURL> {
    NSURL::fileURLWithPath_isDirectory(&NSString::from_str(&p.to_string_lossy()), folder)
}

/// Runs its own event loop, so nothing may be borrowed by the caller.
pub fn pick(mtm: MainThreadMarker, start: &Path, folder: bool) -> Option<PathBuf> {
    let p = NSOpenPanel::openPanel(mtm);
    p.setCanChooseDirectories(folder);
    p.setCanChooseFiles(!folder);
    p.setAllowsMultipleSelection(false);
    p.setCanCreateDirectories(folder);
    let text = if folder { "Choose where recordings are saved" } else { "Choose a recording to trim" };
    p.setMessage(Some(&NSString::from_str(text)));
    if start.exists() {
        p.setDirectoryURL(Some(&url(start, true)));
    }
    if !folder {
        let types = ["wav", "flac", "mp3", "m4a"].map(NSString::from_str);
        #[allow(deprecated)]
        p.setAllowedFileTypes(Some(&NSArray::from_retained_slice(&types)));
    }
    if p.runModal() != NSModalResponseOK {
        return None;
    }
    Some(PathBuf::from(p.URL()?.path()?.to_string()))
}

pub fn open_folder(p: &Path) {
    NSWorkspace::sharedWorkspace().openURL(&url(p, true));
}

pub fn reveal(p: &Path) {
    NSWorkspace::sharedWorkspace().activateFileViewerSelectingURLs(&NSArray::from_retained_slice(&[url(p, false)]));
}

pub fn trash(p: &Path) -> Result<(), String> {
    NSFileManager::defaultManager().trashItemAtURL_resultingItemURL_error(&url(p, false), None).map_err(|e| format!("The recording was not deleted. {}", e.localizedDescription()))
}

pub fn notify(title: &str, body: &str) {
    let mut c = Command::new("/usr/bin/osascript");
    // The texts are passed as arguments, never as part of the script.
    c.args(["-e", "on run a", "-e", "display notification (item 2 of a) with title (item 1 of a)", "-e", "end run", title, body]);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    std::thread::spawn(move || c.status());
}

// ------------------------------------------------------ start at login ----

fn agent() -> PathBuf {
    home().join("Library/LaunchAgents").join(format!("{BUNDLE_ID}.plist"))
}

fn agent_text(exe: &Path) -> String {
    let exe = exe.display().to_string().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;");
    format!(
        r#"<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
	<key>Label</key><string>{BUNDLE_ID}</string>
	<key>ProgramArguments</key><array><string>{exe}</string><string>--tray</string></array>
	<key>RunAtLoad</key><true/>
	<key>ProcessType</key><string>Interactive</string>
</dict>
</plist>
"#
    )
}

pub fn startup_enabled() -> bool {
    agent().exists()
}

pub fn set_startup(on: bool) -> Result<(), String> {
    let p = agent();
    let r = if on {
        let exe = std::env::current_exe().map_err(|e| e.to_string())?;
        std::fs::create_dir_all(p.parent().unwrap_or(&p)).and_then(|_| std::fs::write(&p, agent_text(&exe)))
    } else {
        std::fs::remove_file(&p)
    };
    r.map_err(|e| format!("Could not change this setting: {e}"))
}

#[test]
fn login_item_is_valid_xml() {
    let t = agent_text(Path::new("/Applications/A & B.app/x"));
    assert!(t.contains("<string>/Applications/A &amp; B.app/x</string><string>--tray</string>"));
}
