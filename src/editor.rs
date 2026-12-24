//! Trim editor: shows a recording's waveform, previews it and cuts off the
//! start and end. Cutting never costs quality, and saving happens in the
//! background.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex};
use std::thread::JoinHandle;

use crate::audio::player::Player;
use crate::formats;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Handle {
    Start,
    End,
}

/// Waveform, filled in by the loader thread.
#[derive(Default)]
struct Wave {
    peaks: Vec<f32>,
    block_secs: f64,
    estimated: f64,
    duration: Option<f64>,
    failed: Option<String>,
}

pub struct Editor {
    pub path: PathBuf,
    pub start: f64,
    pub end: f64,
    pub playhead: f64,
    pub active: Handle,
    wave: Arc<Mutex<Wave>>,
    cancel: Arc<AtomicBool>,
    loader: Option<JoinHandle<()>>,
    player: Option<Player>,
    end_is_default: bool,
    /// The final length has been picked up.
    settled: bool,
    /// Visible part of the waveform (seconds); `None` = whole file.
    view: Option<(f64, f64)>,
}

/// Narrowest zoom: this many seconds across the waveform.
const MIN_VIEW: f64 = 0.25;
const MIN_LEN: f64 = 0.05;

impl Editor {
    pub fn open(path: PathBuf) -> Result<Editor, String> {
        // Opening reads only the header, so the window appears complete.
        let estimated = formats::open(&path)?.duration().max(0.001);
        let wave = Arc::new(Mutex::new(Wave { estimated, block_secs: 1.0, ..Default::default() }));
        let cancel = Arc::new(AtomicBool::new(false));
        let (w, c, p) = (wave.clone(), cancel.clone(), path.clone());
        let loader = std::thread::spawn(move || {
            if let Err(e) = load_wave(&p, &w, &c) {
                w.lock().unwrap().failed = Some(e);
            }
        });
        Ok(Editor {
            path,
            start: 0.0,
            end: estimated,
            playhead: 0.0,
            active: Handle::Start,
            wave,
            cancel,
            loader: Some(loader),
            player: None,
            end_is_default: true,
            settled: false,
            view: None,
        })
    }

    pub fn duration(&self) -> f64 {
        let w = self.wave.lock().unwrap();
        w.duration.unwrap_or(w.estimated)
    }

    /// Loading progress 0..1, or None when finished.
    pub fn loading(&self) -> Option<f32> {
        let w = self.wave.lock().unwrap();
        if w.duration.is_some() || w.failed.is_some() {
            return None;
        }
        Some((w.peaks.len() as f64 * w.block_secs / w.estimated).clamp(0.0, 1.0) as f32)
    }

    pub fn load_error(&self) -> Option<String> {
        self.wave.lock().unwrap().failed.clone()
    }

    /// Whether `update` still has something to follow.
    pub fn busy(&self) -> bool {
        self.is_playing() || !self.settled
    }

    /// Call regularly: follows playback and picks up the exact length once
    /// loading finishes.
    pub fn update(&mut self) {
        self.settled = self.loading().is_none();
        let d = self.duration();
        if self.end_is_default || self.end > d {
            self.end = d;
        }
        self.start = self.start.min(self.end);
        if let Some(p) = &self.player {
            if p.finished() {
                self.player = None;
                self.playhead = self.start;
            } else {
                self.playhead = p.position();
            }
        }
        self.follow_playhead();
    }

    /// Peak level per display column (0..1) for the time range `from..to`.
    pub fn columns(&self, n: usize, from: f64, to: f64) -> Vec<f32> {
        let mut out = vec![0.0; n];
        let w = self.wave.lock().unwrap();
        if to <= from || w.block_secs <= 0.0 || n == 0 {
            return out;
        }
        let per_col = (to - from) / n as f64;
        for (c, o) in out.iter_mut().enumerate() {
            let a = ((from + c as f64 * per_col) / w.block_secs) as usize;
            let b = (((from + (c + 1) as f64 * per_col) / w.block_secs).ceil() as usize).max(a + 1);
            let mut m = 0.0f32;
            for i in a..b.min(w.peaks.len()) {
                m = m.max(w.peaks[i]);
            }
            *o = m;
        }
        out
    }

    /// Visible time range of the waveform.
    pub fn view(&self) -> (f64, f64) {
        let d = self.duration();
        match self.view {
            Some((a, b)) => (a.max(0.0), b.min(d)),
            None => (0.0, d),
        }
    }

    pub fn is_zoomed(&self) -> bool {
        self.view.is_some()
    }

    /// Zooms in (factor > 1) or out (< 1), keeping time `at` in place.
    pub fn zoom(&mut self, factor: f64, at: f64) {
        let d = self.duration();
        let (a, b) = self.view();
        let span = ((b - a) / factor).clamp(MIN_VIEW.min(d), d);
        if span >= d - 1e-9 {
            self.view = None;
            return;
        }
        let rel = if b > a { (at - a) / (b - a) } else { 0.5 };
        let na = at - rel * span;
        self.set_view(na, na + span);
    }

    /// Moves the view by `by` seconds.
    pub fn pan(&mut self, by: f64) {
        if let Some((a, b)) = self.view {
            self.set_view(a + by, b + by);
        }
    }

    /// Centers the view on `t` (keeps the zoom level).
    pub fn center_on(&mut self, t: f64) {
        if let Some((a, b)) = self.view {
            let half = (b - a) / 2.0;
            self.set_view(t - half, t + half);
        }
    }

    pub fn fit(&mut self) {
        self.view = None;
    }

    fn set_view(&mut self, a: f64, b: f64) {
        let d = self.duration();
        let span = (b - a).min(d);
        let a = a.clamp(0.0, (d - span).max(0.0));
        self.view = Some((a, a + span));
    }

    /// While playing, page the view along so the playhead stays visible.
    fn follow_playhead(&mut self) {
        if let (Some((a, b)), true) = (self.view, self.is_playing()) {
            if self.playhead > b || self.playhead < a {
                let span = b - a;
                self.set_view(self.playhead - span * 0.1, self.playhead + span * 0.9);
            }
        }
    }

    pub fn set_handle(&mut self, h: Handle, t: f64) {
        let dur = self.duration();
        match h {
            Handle::Start => self.start = t.clamp(0.0, (self.end - MIN_LEN).max(0.0)),
            Handle::End => {
                self.end = t.clamp((self.start + MIN_LEN).min(dur), dur);
                self.end_is_default = false;
            }
        }
        self.active = h;
    }

    pub fn nudge(&mut self, h: Handle, by: f64) {
        let t = if h == Handle::Start { self.start } else { self.end };
        self.set_handle(h, t + by);
    }

    pub fn is_playing(&self) -> bool {
        self.player.is_some()
    }

    pub fn stop(&mut self) {
        if let Some(p) = self.player.take() {
            self.playhead = p.position();
        }
    }

    pub fn play(&mut self, from: f64, to: f64) {
        self.stop();
        let from = from.clamp(0.0, self.duration());
        self.playhead = from;
        self.player = Some(Player::start(&self.path, from, to));
    }

    /// Play/pause the selection from the playhead.
    pub fn toggle_play(&mut self) {
        if self.is_playing() {
            return self.stop();
        }
        let inside = self.playhead >= self.start && self.playhead < self.end - 0.05;
        self.play(if inside { self.playhead } else { self.start }, self.end);
    }

    /// Puts the playhead at `t`; playback continues from there.
    pub fn jump(&mut self, t: f64) {
        let playing = self.is_playing();
        self.stop();
        self.playhead = t;
        if playing {
            self.play(t, self.end.max(t));
        }
    }
}

impl Drop for Editor {
    /// Lets go of the file, so it can be replaced.
    fn drop(&mut self) {
        self.player = None;
        self.cancel.store(true, Relaxed);
        if let Some(l) = self.loader.take() {
            let _ = l.join();
        }
    }
}

fn load_wave(path: &Path, wave: &Mutex<Wave>, cancel: &AtomicBool) -> Result<(), String> {
    let mut dec = formats::open(path)?;
    let (rate, ch) = (dec.rate() as f64, dec.channels());
    // Fine enough for precise trimming, small enough for hours-long files.
    let block = (((dec.duration() / 400_000.0).max(0.002) * rate) as usize).max(1);
    wave.lock().unwrap().block_secs = block as f64 / rate;

    let (mut peak, mut count, mut frames) = (0u16, 0usize, 0u64);
    let (mut buf, mut new) = (Vec::new(), Vec::new());
    while dec.read(&mut buf)?.is_some() {
        if cancel.load(Relaxed) {
            return Ok(());
        }
        // Whole runs at once instead of sample by sample.
        let mut rest = &buf[..];
        while !rest.is_empty() {
            let n = ((block - count) * ch).min(rest.len());
            peak = rest[..n].iter().fold(peak, |m, s| m.max(s.unsigned_abs()));
            count += n / ch;
            rest = &rest[n..];
            if count == block {
                new.push(peak as f32 / 32768.0);
                (peak, count) = (0, 0);
            }
        }
        frames += (buf.len() / ch) as u64;
        if new.len() >= 256 {
            wave.lock().unwrap().peaks.append(&mut new);
        }
    }
    if count > 0 {
        new.push(peak as f32 / 32768.0);
    }
    let mut w = wave.lock().unwrap();
    w.peaks.append(&mut new);
    w.duration = Some(frames as f64 / rate);
    Ok(())
}

/// Saving in the background.
pub struct Save {
    thread: Option<JoinHandle<Result<(), String>>>,
    /// Where the result ends up. With `replaces` set, the finished file
    /// still has to take the place of the original.
    pub dest: PathBuf,
    pub replaces: Option<PathBuf>,
}

impl Save {
    pub fn start(ed: &Editor, replace: bool) -> Save {
        let src = ed.path.clone();
        let stem = src.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let ext = src.extension().unwrap_or_default().to_string_lossy().into_owned();
        let dest = if replace {
            src.with_extension(format!("{ext}.trimming"))
        } else {
            crate::library::free_path(src.parent().unwrap_or(Path::new(".")), &format!("{stem} (trimmed)"), &ext)
        };
        let (from, to, d) = (ed.start, ed.end, dest.clone());
        let replaces = replace.then(|| src.clone());
        let thread = std::thread::spawn(move || formats::trim(&src, &d, from, to));
        Save { thread: Some(thread), dest, replaces }
    }

    pub fn finished(&self) -> bool {
        self.thread.as_ref().is_none_or(|t| t.is_finished())
    }

    /// Waits for the copy and puts it in place. The file must be closed.
    pub fn complete(mut self) -> Result<PathBuf, String> {
        let r = self.thread.take().unwrap().join().unwrap_or_else(|_| Err("Saving failed.".into()));
        let r = r.and_then(|_| match &self.replaces {
            Some(src) => std::fs::rename(&self.dest, src).map(|_| src.clone()).map_err(|e| format!("Could not replace the file: {e}")),
            None => Ok(self.dest.clone()),
        });
        if r.is_err() {
            let _ = std::fs::remove_file(&self.dest);
        }
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::{decode_all, music, TempDir};
    use crate::formats::Format;

    fn sample(d: &TempDir, name: &str, frames: usize) -> PathBuf {
        let p = d.file(name);
        let mut e = formats::create(&p, Format::of(&p).unwrap(), 0).unwrap();
        e.write(&music(frames)).unwrap();
        e.finish().unwrap();
        p
    }

    fn loaded(p: PathBuf) -> Editor {
        let mut e = Editor::open(p).unwrap();
        while e.loading().is_some() {
            std::thread::sleep(std::time::Duration::from_millis(1));
        }
        e.update();
        e
    }

    #[test]
    fn loads_the_waveform_and_keeps_handles_sane() {
        let d = TempDir::new();
        let mut e = loaded(sample(&d, "a.wav", 96_000));
        assert_eq!((e.duration(), e.end), (2.0, 2.0));
        let cols = e.columns(100, 0.0, 2.0);
        assert!(cols.iter().all(|&c| c > 0.05 && c < 0.5), "{cols:?}");
        e.set_handle(Handle::Start, 5.0);
        assert!((e.start - 1.95).abs() < 1e-9);
        e.set_handle(Handle::End, -1.0);
        assert!(e.end >= e.start + MIN_LEN - 1e-9 && e.end <= 2.0);
        e.nudge(Handle::Start, -10.0);
        assert_eq!(e.start, 0.0);
    }

    #[test]
    fn zoom_keeps_the_point_under_the_mouse() {
        let d = TempDir::new();
        let mut e = loaded(sample(&d, "a.flac", 480_000));
        e.zoom(4.0, 2.0);
        let (a, b) = e.view();
        assert!((b - a - 2.5).abs() < 1e-9 && ((2.0 - a) / (b - a) - 0.2).abs() < 1e-9);
        e.pan(100.0);
        assert_eq!(e.view().1, 10.0);
        e.zoom(1e9, 9.9);
        assert!((e.view().1 - e.view().0 - MIN_VIEW).abs() < 1e-9);
        e.zoom(1e-9, 9.9);
        assert!(!e.is_zoomed());
    }

    #[test]
    fn saves_a_copy_or_replaces() {
        let d = TempDir::new();
        let p = sample(&d, "a.wav", 96_000);
        let mut e = loaded(p.clone());
        e.set_handle(Handle::Start, 0.5);
        e.set_handle(Handle::End, 1.5);
        let copy = Save::start(&e, false).complete().unwrap();
        assert_eq!(copy, d.file("a (trimmed).wav"));
        assert_eq!(decode_all(&copy).len(), 96_000);
        assert_eq!(decode_all(&p).len(), 192_000);
        let s = Save::start(&e, true);
        drop(e);
        assert_eq!(s.complete().unwrap(), p);
        assert_eq!(decode_all(&p).len(), 96_000);
        assert_eq!(std::fs::read_dir(d.path()).unwrap().count(), 2);
    }

    #[test]
    fn a_broken_file_is_refused() {
        let d = TempDir::new();
        std::fs::write(d.file("a.wav"), "nope").unwrap();
        assert!(Editor::open(d.file("a.wav")).is_err());
        assert!(Editor::open(d.file("a.txt")).is_err());
        assert!(Editor::open(d.file("missing.flac")).is_err());
    }
}
