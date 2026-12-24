//! Plays a part of a file on its own thread.

use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering::Relaxed};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::Duration;

use crate::{formats, platform};

pub struct Player {
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    pos: Arc<AtomicU64>, // f64 bits, seconds
    thread: Option<JoinHandle<()>>,
}

impl Player {
    pub fn start(path: &Path, from: f64, to: f64) -> Player {
        let stop = Arc::new(AtomicBool::new(false));
        let done = Arc::new(AtomicBool::new(false));
        let pos = Arc::new(AtomicU64::new(from.to_bits()));
        let (s, d, p, path) = (stop.clone(), done.clone(), pos.clone(), path.to_path_buf());
        let thread = std::thread::spawn(move || {
            let _ = play(&path, from, to, &s, &p);
            d.store(true, Relaxed);
        });
        Player { stop, done, pos, thread: Some(thread) }
    }

    pub fn position(&self) -> f64 {
        f64::from_bits(self.pos.load(Relaxed))
    }
    pub fn finished(&self) -> bool {
        self.done.load(Relaxed)
    }
}

impl Drop for Player {
    fn drop(&mut self) {
        self.stop.store(true, Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn play(path: &Path, from: f64, to: f64, stop: &AtomicBool, pos: &AtomicU64) -> Result<(), String> {
    let mut dec = formats::open(path)?;
    let (rate, ch) = (dec.rate(), dec.channels());
    let mut out = platform::output(rate, ch)?;
    dec.seek(from)?;
    let total = ((to - from).max(0.0) * rate as f64) as u64;
    let mut sent = 0u64;
    let mut block = Vec::new();
    let heard = |sent: u64, queued: u64| pos.store((from + sent.saturating_sub(queued) as f64 / rate as f64).to_bits(), Relaxed);

    while sent < total {
        let Some(at) = dec.read(&mut block)? else { break };
        // Seeking may land a little early: drop what comes before `from`.
        let skip = if sent == 0 && at < from { (((from - at) * rate as f64) as usize * ch).min(block.len()) } else { 0 };
        for part in block[skip..].chunks(rate as usize / 50 * ch) {
            if stop.load(Relaxed) {
                return Ok(());
            }
            let n = ((part.len() / ch) as u64).min(total - sent) as usize;
            out.write(&part[..n * ch])?;
            sent += n as u64;
            heard(sent, out.queued());
        }
    }
    // Let the last bit play out.
    for _ in 0..100 {
        let q = out.queued();
        heard(sent, q);
        if q == 0 || stop.load(Relaxed) {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(())
}
