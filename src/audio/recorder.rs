//! Records system audio to a file on its own thread.
//!
//! If the device disappears or the user switches to another one, the new
//! default device is opened and the gap is filled with silence, so the
//! recording always lasts exactly as long as it ran.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::{mpsc, Arc, Mutex};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use super::meter::Meter;
use super::{Source, CHANNELS, SAMPLE_RATE};
use crate::formats::{self, Encoder, Format};
use crate::platform;

#[derive(Default)]
struct Shared {
    stop: AtomicBool,
    paused: AtomicBool,
    failed: AtomicBool,
    frames: AtomicU64,
    levels: Mutex<Vec<f32>>,
}

pub struct Recorder {
    shared: Arc<Shared>,
    thread: Option<JoinHandle<Result<(), String>>>,
    pub path: PathBuf,
}

type Open = fn() -> Result<Box<dyn Source>, String>;

impl Recorder {
    /// Starts recording. Returns once the file and the audio device are
    /// open, so any problem is reported right away.
    pub fn start(path: PathBuf, format: Format, kbps: u32) -> Result<Recorder, String> {
        Self::start_with(path, format, kbps, platform::system_audio)
    }

    fn start_with(path: PathBuf, format: Format, kbps: u32, open: Open) -> Result<Recorder, String> {
        let shared = Arc::new(Shared::default());
        let (tx, rx) = mpsc::channel();
        let (s, p) = (shared.clone(), path.clone());
        let thread = std::thread::Builder::new()
            .name("recorder".into())
            .spawn(move || {
                platform::audio_thread();
                let setup = open().map_err(|e| format!("Could not open the audio output device. {e}")).and_then(|d| Ok((d, formats::create(&p, format, kbps)?)));
                let (device, encoder) = match setup {
                    Ok(x) => x,
                    Err(e) => {
                        let _ = tx.send(Err(e.clone()));
                        return Err(e);
                    }
                };
                let _ = tx.send(Ok(()));
                let r = run(device, encoder, &s, open).and_then(|_| formats::finalize(&p));
                s.failed.store(r.is_err(), Relaxed);
                r
            })
            .map_err(|e| e.to_string())?;

        match rx.recv_timeout(Duration::from_secs(10)) {
            Ok(Ok(())) => Ok(Recorder { shared, thread: Some(thread), path }),
            Ok(Err(e)) => {
                let _ = thread.join();
                Err(e)
            }
            Err(_) => {
                shared.stop.store(true, Relaxed);
                // macOS asks for permission the first time and waits.
                Err(if cfg!(target_os = "macos") { "Click Allow when macOS asks about recording, then start again." } else { "The audio device did not respond." }.into())
            }
        }
    }

    pub fn seconds(&self) -> f64 {
        self.shared.frames.load(Relaxed) as f64 / SAMPLE_RATE as f64
    }
    pub fn is_paused(&self) -> bool {
        self.shared.paused.load(Relaxed)
    }
    pub fn set_paused(&self, on: bool) {
        self.shared.paused.store(on, Relaxed);
    }
    /// The disk is full, the encoder broke, ...: call `stop` for the reason.
    pub fn failed(&self) -> bool {
        self.shared.failed.load(Relaxed)
    }
    /// Loudness values since the last call.
    pub fn take_levels(&self) -> Vec<f32> {
        self.shared.levels.lock().map(|mut l| std::mem::take(&mut *l)).unwrap_or_default()
    }

    /// Stops and completes the file.
    pub fn stop(mut self) -> Result<PathBuf, String> {
        self.finish().map(|_| self.path.clone())
    }

    fn finish(&mut self) -> Result<(), String> {
        self.shared.stop.store(true, Relaxed);
        match self.thread.take() {
            Some(t) => t.join().unwrap_or_else(|_| Err("The recorder stopped unexpectedly.".into())),
            None => Ok(()),
        }
    }
}

impl Drop for Recorder {
    fn drop(&mut self) {
        let _ = self.finish();
    }
}

fn run(device: Box<dyn Source>, mut encoder: Box<dyn Encoder>, s: &Shared, open: Open) -> Result<(), String> {
    let mut device = Some(device);
    let mut buf: Vec<i16> = Vec::with_capacity(SAMPLE_RATE as usize);
    let mut meter = Meter::default();
    let mut gap: Option<(Instant, u64)> = None;
    let mut last_check = Instant::now();
    let mut result = Ok(());

    loop {
        // Look at the flag first, then take what was captured until now.
        let stopping = s.stop.load(Relaxed);
        if !stopping {
            std::thread::sleep(Duration::from_millis(20));
        }
        buf.clear();
        if let Some(d) = device.as_mut() {
            let mut lost = d.drain(&mut buf).is_err();
            if !lost && last_check.elapsed() > Duration::from_secs(1) {
                last_check = Instant::now();
                lost = d.device_changed();
            }
            if lost {
                device = None;
                gap = Some((Instant::now(), 0));
            }
        }
        if let (None, Some((since, filled))) = (&device, &mut gap) {
            let due = (since.elapsed().as_secs_f64() * SAMPLE_RATE as f64) as u64;
            buf.resize(buf.len() + (due - *filled) as usize * CHANNELS, 0);
            *filled = due;
            if last_check.elapsed() > Duration::from_millis(250) && !stopping {
                last_check = Instant::now();
                device = open().ok();
            }
        }
        if !buf.is_empty() && !s.paused.load(Relaxed) {
            if let Err(e) = encoder.write(&buf) {
                result = Err(e);
                break;
            }
            s.frames.fetch_add((buf.len() / CHANNELS) as u64, Relaxed);
            if let Ok(mut l) = s.levels.lock() {
                if l.len() > 500 {
                    l.clear(); // nobody is looking
                }
                meter.feed(&buf, |v| l.push(v));
            }
        }
        if stopping {
            break;
        }
    }
    drop(device);
    let finished = encoder.finish();
    result.and(finished)
}

// ------------------------------------------------------ crash recovery ----

/// Remembers which file is being recorded; what is left at the next start
/// was cut off by a crash.
pub struct CrashNote(pub PathBuf);

impl CrashNote {
    pub fn write(&self, recording: &Path) {
        if let Some(dir) = self.0.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        let _ = std::fs::write(&self.0, recording.to_string_lossy().as_bytes());
    }
    pub fn clear(&self) {
        let _ = std::fs::remove_file(&self.0);
    }
    /// The file that was rescued, if there was anything to rescue.
    pub fn recover(&self) -> Option<Result<PathBuf, String>> {
        let path = PathBuf::from(std::fs::read_to_string(&self.0).ok()?);
        self.clear();
        if !formats::working_path(&path).exists() {
            return None;
        }
        Some(formats::recover(&path).map(|_| path))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::{decode_all, music, TempDir};

    /// Delivers a known signal in real time and vanishes after 0.2 s.
    struct Fake {
        began: Instant,
        sent: usize,
        dies: bool,
    }
    impl Source for Fake {
        fn drain(&mut self, out: &mut Vec<i16>) -> Result<(), String> {
            let due = (self.began.elapsed().as_secs_f64() * SAMPLE_RATE as f64) as usize;
            out.resize((due - self.sent) * CHANNELS, 500);
            self.sent = due;
            if self.dies && due > 9600 { Err("gone".into()) } else { Ok(()) }
        }
        fn device_changed(&mut self) -> bool {
            false
        }
    }

    #[test]
    fn a_lost_device_leaves_silence_not_a_shorter_file() {
        let d = TempDir::new();
        let open: Open = || Ok(Box::new(Fake { began: Instant::now(), sent: 0, dies: true }));
        let r = Recorder::start_with(d.file("a.wav"), Format::Wav, 0, open).unwrap();
        let t = Instant::now();
        std::thread::sleep(Duration::from_millis(900));
        let ran = t.elapsed().as_secs_f64();
        let pcm = decode_all(&r.stop().unwrap());
        let secs = pcm.len() as f64 / 96_000.0;
        assert!((secs - ran).abs() < 0.1, "{secs} s recorded in {ran} s");
        assert!(pcm.contains(&0) && pcm.contains(&500));
    }

    #[test]
    fn pausing_leaves_out_the_pause() {
        let d = TempDir::new();
        let open: Open = || Ok(Box::new(Fake { began: Instant::now(), sent: 0, dies: false }));
        let r = Recorder::start_with(d.file("a.flac"), Format::Flac, 0, open).unwrap();
        std::thread::sleep(Duration::from_millis(300));
        r.set_paused(true);
        std::thread::sleep(Duration::from_millis(60));
        let before = r.seconds();
        std::thread::sleep(Duration::from_millis(400));
        assert_eq!(r.seconds(), before);
        r.set_paused(false);
        std::thread::sleep(Duration::from_millis(300));
        assert!(!r.failed() && !r.take_levels().is_empty());
        let secs = decode_all(&r.stop().unwrap()).len() as f64 / 96_000.0;
        assert!((0.5..0.85).contains(&secs), "{secs}");
    }

    #[test]
    fn setup_problems_are_reported_at_once() {
        let d = TempDir::new();
        let ok: Open = || Ok(Box::new(Fake { began: Instant::now(), sent: 0, dies: false }));
        assert!(Recorder::start_with(d.file("missing/a.wav"), Format::Wav, 0, ok).is_err());
        assert!(Recorder::start_with(d.file("a.wav"), Format::Wav, 0, || Err("no device".into())).is_err());
        assert!(!d.file("a.wav").exists());
    }

    #[test]
    fn a_crashed_recording_is_rescued_once() {
        let d = TempDir::new();
        let note = CrashNote(d.file("cfg/recording.txt"));
        assert!(note.recover().is_none());
        let p = d.file("a.flac");
        let mut e = formats::create(&p, Format::Flac, 0).unwrap();
        e.write(&music(48_000)).unwrap();
        drop(e); // never finished
        note.write(&p);
        assert_eq!(note.recover(), Some(Ok(p.clone())));
        assert!(formats::seconds(&p).unwrap() > 0.5);
        assert!(note.recover().is_none());
    }
}
