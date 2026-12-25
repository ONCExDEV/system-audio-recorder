//! Tray icon, dialogs, shortcuts, start with Windows and the Recycle Bin.

use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};

use windows::core::{w, Interface, BOOL, GUID, HSTRING, PCWSTR};
use windows::Win32::Foundation::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::Com::*;
use windows::Win32::System::Registry::*;
use windows::Win32::UI::Shell::*;
use windows::Win32::UI::WindowsAndMessaging::*;

use super::window::{APP_NAME, WM_TRAY};
use crate::app::App;
use crate::ui::fmt_clock;

// ---------------------------------------------------------------- tray ----

#[derive(Clone)]
pub struct Tray {
    hwnd: HWND,
    idle: HICON,
    recording: HICON,
    paused: HICON,
}

pub enum TrayChoice {
    Toggle,
    Pause,
    Open,
    Folder,
    Exit,
}

fn copy_wstr(dst: &mut [u16], s: &str) {
    let mut n = 0;
    for c in s.encode_utf16().take(dst.len() - 1) {
        dst[n] = c;
        n += 1;
    }
    dst[n] = 0;
}

impl Tray {
    pub unsafe fn new(hwnd: HWND, module: HINSTANCE) -> Tray {
        let logo = LoadImageW(Some(module), PCWSTR(1 as _), IMAGE_ICON, GetSystemMetrics(SM_CXSMICON), GetSystemMetrics(SM_CYSMICON), LR_DEFAULTCOLOR);
        Tray { hwnd, idle: logo.map(|h| HICON(h.0)).unwrap_or_default(), recording: dot_icon(0xEF4444), paused: dot_icon(0xFBBF24) }
    }

    fn data(&self) -> NOTIFYICONDATAW {
        NOTIFYICONDATAW { cbSize: std::mem::size_of::<NOTIFYICONDATAW>() as u32, hWnd: self.hwnd, uID: 1, ..Default::default() }
    }

    /// Adds the icon, or brings it up to date.
    pub unsafe fn update(&self, app: &App, add: bool) {
        let mut d = self.data();
        d.uFlags = NIF_MESSAGE | NIF_ICON | NIF_TIP;
        d.uCallbackMessage = WM_TRAY;
        let (icon, tip) = match &app.recorder {
            Some(r) if r.is_paused() => (self.paused, format!("Paused at {}", fmt_clock(r.seconds()))),
            Some(r) => (self.recording, format!("Recording {}", fmt_clock(r.seconds()))),
            None => (self.idle, format!("Ready ({})", app.settings.hotkey.label())),
        };
        d.hIcon = icon;
        copy_wstr(&mut d.szTip, &format!("System Audio Recorder - {tip}"));
        let _ = Shell_NotifyIconW(if add { NIM_ADD } else { NIM_MODIFY }, &d);
    }

    pub unsafe fn remove(&self) {
        let _ = Shell_NotifyIconW(NIM_DELETE, &self.data());
    }

    pub unsafe fn notify(&self, title: &str, body: &str) {
        let mut d = self.data();
        d.uFlags = NIF_INFO;
        d.dwInfoFlags = NIIF_INFO | NIIF_NOSOUND;
        copy_wstr(&mut d.szInfoTitle, title);
        copy_wstr(&mut d.szInfo, body);
        let _ = Shell_NotifyIconW(NIM_MODIFY, &d);
    }

    /// Shows the right-click menu. `paused` is `None` when not recording.
    pub unsafe fn menu(&self, paused: Option<bool>) -> Option<TrayChoice> {
        let menu = CreatePopupMenu().ok()?;
        let add = |id: usize, text: PCWSTR| {
            let _ = AppendMenuW(menu, MF_STRING, id, text);
        };
        add(1, if paused.is_some() { w!("Stop Recording") } else { w!("Start Recording") });
        match paused {
            Some(true) => add(2, w!("Resume")),
            Some(false) => add(2, w!("Pause")),
            None => {}
        }
        add(3, w!("Open App"));
        add(4, w!("Open Recordings Folder"));
        let _ = AppendMenuW(menu, MF_SEPARATOR, 0, None);
        add(5, w!("Quit SAR"));
        let _ = SetMenuDefaultItem(menu, 3, 0);
        let mut pt = POINT::default();
        let _ = GetCursorPos(&mut pt);
        // Without this the menu stays open when clicking elsewhere.
        let _ = SetForegroundWindow(self.hwnd);
        let cmd = TrackPopupMenu(menu, TPM_RETURNCMD | TPM_RIGHTBUTTON | TPM_NONOTIFY, pt.x, pt.y, Some(0), self.hwnd, None);
        let _ = DestroyMenu(menu);
        Some(match cmd.0 {
            1 => TrayChoice::Toggle,
            2 => TrayChoice::Pause,
            3 => TrayChoice::Open,
            4 => TrayChoice::Folder,
            5 => TrayChoice::Exit,
            _ => return None,
        })
    }
}

/// Round "record" icon in a colour: red while recording, amber when paused.
unsafe fn dot_icon(rgbv: u32) -> HICON {
    let size = GetSystemMetrics(SM_CXSMICON).max(16) * 2;
    let n = size as usize;
    let mut px = vec![0u32; n * n];
    let c = size as f32 / 2.0;
    let r_outer = c - 0.5;
    let ring = size as f32 * 0.12;
    let r_dot = size as f32 * 0.30;
    for y in 0..n {
        for x in 0..n {
            let d = ((x as f32 + 0.5 - c).powi(2) + (y as f32 + 0.5 - c).powi(2)).sqrt();
            let cov = |inner: f32, outer: f32| ((outer - d + 0.5).clamp(0.0, 1.0)) * ((d - inner + 0.5).clamp(0.0, 1.0));
            let a = cov(r_outer - ring, r_outer).max(cov(-1.0, r_dot));
            if a > 0.0 {
                let al = (a * 255.0) as u32;
                let pm = |ch: u32| ((ch * al) / 255) & 0xff;
                let (rr, gg, bb) = ((rgbv >> 16) & 0xff, (rgbv >> 8) & 0xff, rgbv & 0xff);
                px[y * n + x] = (al << 24) | (pm(rr) << 16) | (pm(gg) << 8) | pm(bb);
            }
        }
    }
    let bi = BITMAPINFO {
        bmiHeader: BITMAPINFOHEADER {
            biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
            biWidth: size,
            biHeight: -size,
            biPlanes: 1,
            biBitCount: 32,
            biCompression: BI_RGB.0,
            ..Default::default()
        },
        ..Default::default()
    };
    let mut bits = std::ptr::null_mut();
    let color = CreateDIBSection(None, &bi, DIB_RGB_COLORS, &mut bits, None, 0).unwrap_or_default();
    if !bits.is_null() {
        std::ptr::copy_nonoverlapping(px.as_ptr(), bits as *mut u32, n * n);
    }
    let mask = CreateBitmap(size, size, 1, 1, None);
    let info = ICONINFO { fIcon: true.into(), hbmMask: mask, hbmColor: color, ..Default::default() };
    let icon = CreateIconIndirect(&info).unwrap_or_default();
    let _ = DeleteObject(color.into());
    let _ = DeleteObject(mask.into());
    icon
}

// ------------------------------------------------------------- dialogs ----

unsafe fn pick(hwnd: HWND, start: &Path, title: PCWSTR, folder: bool) -> Option<PathBuf> {
    let dlg: IFileOpenDialog = CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER).ok()?;
    if folder {
        dlg.SetOptions(dlg.GetOptions().ok()? | FOS_PICKFOLDERS | FOS_FORCEFILESYSTEM).ok()?;
    } else {
        let _ = dlg.SetFileTypes(&[Common::COMDLG_FILTERSPEC { pszName: w!("Recordings"), pszSpec: w!("*.wav;*.flac;*.mp3;*.m4a") }]);
    }
    let _ = dlg.SetTitle(title);
    if start.exists() {
        if let Ok(item) = SHCreateItemFromParsingName::<_, _, IShellItem>(&HSTRING::from(start.as_os_str()), None) {
            let _ = dlg.SetFolder(&item);
        }
    }
    dlg.Show(Some(hwnd)).ok()?;
    let p = dlg.GetResult().ok()?.GetDisplayName(SIGDN_FILESYSPATH).ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s.map(PathBuf::from)
}

pub unsafe fn pick_folder(hwnd: HWND, start: &Path) -> Option<PathBuf> {
    pick(hwnd, start, w!("Choose where recordings are saved"), true)
}
pub unsafe fn pick_file(hwnd: HWND, start: &Path) -> Option<PathBuf> {
    pick(hwnd, start, w!("Choose a recording to trim"), false)
}

pub unsafe fn open_folder(p: &Path) {
    ShellExecuteW(None, w!("open"), &HSTRING::from(p.as_os_str()), None, None, SW_SHOWNORMAL);
}

/// Opens the folder with the file selected.
pub unsafe fn reveal(p: &Path) {
    let args = HSTRING::from(format!("/select,\"{}\"", p.display()));
    ShellExecuteW(None, w!("open"), w!("explorer.exe"), &args, None, SW_SHOWNORMAL);
}

/// To the Recycle Bin; fails instead of deleting for good.
pub unsafe fn trash(hwnd: HWND, p: &Path) -> Result<(), String> {
    let mut from: Vec<u16> = p.as_os_str().encode_wide().collect();
    from.extend([0, 0]);
    let mut op = SHFILEOPSTRUCTW {
        hwnd,
        wFunc: FO_DELETE,
        pFrom: PCWSTR(from.as_ptr()),
        fFlags: (FOF_ALLOWUNDO | FOF_NOCONFIRMATION | FOF_WANTNUKEWARNING | FOF_SILENT).0 as u16,
        fAnyOperationsAborted: BOOL(0),
        ..Default::default()
    };
    if SHFileOperationW(&mut op) == 0 && !op.fAnyOperationsAborted.as_bool() && !p.exists() {
        Ok(())
    } else {
        Err("The recording was not deleted.".into())
    }
}

// ----------------------------------------------------------- shortcuts ----

pub fn known_folder(id: &GUID) -> Option<PathBuf> {
    unsafe {
        let p = SHGetKnownFolderPath(id, KF_FLAG_DEFAULT, None).ok()?;
        let s = p.to_string().ok();
        CoTaskMemFree(Some(p.0 as _));
        s.map(PathBuf::from)
    }
}

const LINK: &str = "SAR.lnk";

/// Whether "SAR" on the desktop opens this program, and not one that was
/// moved or replaced.
pub fn shortcut_exists() -> bool {
    let Some(at) = known_folder(&FOLDERID_Desktop).map(|d| d.join(LINK)).filter(|p| p.exists()) else { return false };
    let exe = std::env::current_exe().unwrap_or_default();
    unsafe { link_target(&at) }.is_ok_and(|t| t.eq_ignore_ascii_case(&exe.to_string_lossy()))
}

unsafe fn link_target(at: &Path) -> windows::core::Result<String> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    let file: IPersistFile = link.cast()?;
    file.Load(&HSTRING::from(at.as_os_str()), STGM_READ)?;
    let mut buf = [0u16; 1024];
    link.GetPath(&mut buf, std::ptr::null_mut(), 0)?;
    Ok(String::from_utf16_lossy(&buf[..buf.iter().position(|&c| c == 0).unwrap_or(0)]))
}

/// "SAR" on the desktop and in the Start menu.
pub fn create_shortcut() -> Result<(), String> {
    let exe = std::env::current_exe().map_err(|e| e.to_string())?;
    let dirs: Vec<PathBuf> = [&FOLDERID_Desktop, &FOLDERID_Programs].into_iter().filter_map(known_folder).collect();
    if dirs.is_empty() {
        return Err("Could not find the desktop folder.".into());
    }
    for d in dirs {
        unsafe { save_link(&exe, &d.join(LINK)) }.map_err(|e| format!("Could not create the shortcut: {}", e.message()))?;
    }
    Ok(())
}

unsafe fn save_link(exe: &Path, at: &Path) -> windows::core::Result<()> {
    let link: IShellLinkW = CoCreateInstance(&ShellLink, None, CLSCTX_INPROC_SERVER)?;
    link.SetPath(&HSTRING::from(exe.as_os_str()))?;
    if let Some(dir) = exe.parent() {
        link.SetWorkingDirectory(&HSTRING::from(dir.as_os_str()))?;
    }
    link.SetIconLocation(&HSTRING::from(exe.as_os_str()), 0)?;
    link.SetDescription(&HSTRING::from("System Audio Recorder"))?;
    let file: IPersistFile = link.cast()?;
    file.Save(&HSTRING::from(at.as_os_str()), true)
}

#[test]
fn a_shortcut_points_to_the_app() {
    use windows::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    let d = crate::formats::test_util::TempDir::new();
    let (exe, at) = (std::env::current_exe().unwrap(), d.file("SAR é.lnk"));
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        save_link(&exe, &at).unwrap();
    }
    let target = unsafe { link_target(&at) }.unwrap();
    assert!(target.eq_ignore_ascii_case(&exe.to_string_lossy()), "{target}");
    assert!(unsafe { link_target(&d.file("none.lnk")) }.is_err());
}

// -------------------------------------------------- start with Windows ----

const RUN_KEY: PCWSTR = w!("Software\\Microsoft\\Windows\\CurrentVersion\\Run");

fn startup_command() -> String {
    let exe = std::env::current_exe().unwrap_or_default();
    format!("\"{}\" --tray", exe.display())
}

pub unsafe fn startup_enabled() -> bool {
    let mut buf = [0u16; 1024];
    let mut len = (buf.len() * 2) as u32;
    let r = RegGetValueW(HKEY_CURRENT_USER, RUN_KEY, APP_NAME, RRF_RT_REG_SZ, None, Some(buf.as_mut_ptr() as _), Some(&mut len));
    if r.is_err() {
        return false;
    }
    let s = String::from_utf16_lossy(&buf[..(len as usize / 2).saturating_sub(1)]);
    s.eq_ignore_ascii_case(&startup_command())
}

pub unsafe fn set_startup(on: bool) {
    let mut key = HKEY::default();
    if RegCreateKeyW(HKEY_CURRENT_USER, RUN_KEY, &mut key).is_err() {
        return;
    }
    if on {
        let v: Vec<u16> = startup_command().encode_utf16().chain(Some(0)).collect();
        let bytes = std::slice::from_raw_parts(v.as_ptr() as *const u8, v.len() * 2);
        let _ = RegSetValueExW(key, APP_NAME, None, REG_SZ, Some(bytes));
    } else {
        let _ = RegDeleteValueW(key, APP_NAME);
    }
    let _ = RegCloseKey(key);
}
