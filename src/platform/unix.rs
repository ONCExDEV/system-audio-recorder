//! Shared by Linux and macOS: local time, the MP3 encoder and handing a
//! second launch over to the running app.

use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

use crate::Start;

/// Year, month, day, hour, minute and second on the user's clock.
pub fn local_time(t: SystemTime) -> [u32; 6] {
    let secs = t.duration_since(SystemTime::UNIX_EPOCH).unwrap_or_default().as_secs() as libc::time_t;
    let tm = unsafe {
        let mut tm: libc::tm = std::mem::zeroed();
        libc::localtime_r(&secs, &mut tm);
        tm
    };
    [tm.tm_year + 1900, tm.tm_mon + 1, tm.tm_mday, tm.tm_hour, tm.tm_min, tm.tm_sec].map(|v| v as u32)
}

pub fn home() -> PathBuf {
    std::env::var_os("HOME").map_or_else(|| PathBuf::from("."), PathBuf::from)
}

// ----------------------------------------------------- single instance ----

/// Gives this launch to the instance that already runs, or returns a
/// listener if this is the first.
pub fn single_instance(socket: &Path, start: &Start) -> Option<UnixListener> {
    if let Ok(mut s) = UnixStream::connect(socket) {
        let mut msg = if start.toggle { b"toggle".to_vec() } else { b"show".to_vec() };
        if let Some(f) = &start.file {
            use std::os::unix::ffi::OsStrExt;
            msg = b"open ".to_vec();
            msg.extend(f.as_os_str().as_bytes());
        }
        let _ = s.write_all(&msg);
        return None;
    }
    // Nobody answers: a socket that is still there is a leftover.
    let _ = std::fs::remove_file(socket);
    match UnixListener::bind(socket) {
        Ok(l) => Some(l),
        Err(e) => {
            eprintln!("Could not open {}: {e}", socket.display());
            None
        }
    }
}

/// Waits for later launches on a thread of its own.
pub fn listen(l: UnixListener, on_start: impl Fn(Start) + Send + 'static) {
    std::thread::spawn(move || {
        for mut s in l.incoming().flatten() {
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let mut msg = Vec::new();
            if (&mut s).take(8192).read_to_end(&mut msg).is_err() {
                continue;
            }
            let mut start = Start { toggle: msg == b"toggle", ..Default::default() };
            if let Some(p) = msg.strip_prefix(b"open ") {
                use std::os::unix::ffi::OsStrExt;
                start.file = Some(PathBuf::from(std::ffi::OsStr::from_bytes(p)));
            }
            on_start(start);
        }
    });
}

// ----------------------------------------------------------------- MP3 ----

#[cfg(feature = "lame")]
pub mod mp3 {
    use mp3lame_encoder::{max_required_buffer_size, Bitrate, Builder, Encoder as Lame, FlushNoGap, InterleavedPcm, Quality};
    use std::fs::File;
    use std::io::{BufWriter, Write};
    use std::path::Path;

    use crate::audio::{CHANNELS, SAMPLE_RATE};
    use crate::formats::{write_err, Encoder};

    pub struct Mp3Writer {
        lame: Lame,
        out: BufWriter<File>,
        buf: Vec<u8>,
        /// Samples since the file was last brought up to date.
        unsaved: usize,
    }

    impl Mp3Writer {
        pub fn create(path: &Path, kbps: u32) -> Result<Mp3Writer, String> {
            let rate = match kbps {
                96 => Bitrate::Kbps96,
                128 => Bitrate::Kbps128,
                256 => Bitrate::Kbps256,
                320 => Bitrate::Kbps320,
                _ => Bitrate::Kbps192,
            };
            let err = |e| format!("MP3 encoder error: {e}");
            let lame = Builder::new()
                .ok_or("MP3 encoder error: out of memory")?
                .with_num_channels(CHANNELS as u8)
                .and_then(|b| b.with_sample_rate(SAMPLE_RATE))
                .and_then(|b| b.with_brate(rate))
                .and_then(|b| b.with_quality(Quality::Good))
                .and_then(|b| b.with_to_write_vbr_tag(false))
                .and_then(|b| b.build())
                .map_err(err)?;
            let file = File::create(path).map_err(|e| format!("Could not create the file: {e}"))?;
            Ok(Mp3Writer { lame, out: BufWriter::with_capacity(1 << 15, file), buf: Vec::new(), unsaved: 0 })
        }
    }

    impl Encoder for Mp3Writer {
        fn write(&mut self, samples: &[i16]) -> Result<(), String> {
            self.buf.clear();
            self.buf.reserve(max_required_buffer_size(samples.len() / CHANNELS));
            self.lame.encode_to_vec(InterleavedPcm(samples), &mut self.buf).map_err(|e| format!("MP3 encoder error: {e}"))?;
            self.out.write_all(&self.buf).map_err(write_err)?;
            self.unsaved += samples.len();
            if self.unsaved > SAMPLE_RATE as usize * CHANNELS {
                self.unsaved = 0;
                self.out.flush().map_err(write_err)?;
            }
            Ok(())
        }
        fn finish(mut self: Box<Self>) -> Result<(), String> {
            self.buf.clear();
            self.buf.reserve(7200);
            self.lame.flush_to_vec::<FlushNoGap>(&mut self.buf).map_err(|e| format!("MP3 encoder error: {e}"))?;
            self.out.write_all(&self.buf).map_err(write_err)?;
            self.out.flush().map_err(write_err)?;
            self.out.get_ref().sync_all().map_err(write_err)
        }
    }
}

#[cfg(not(feature = "lame"))]
pub mod mp3 {
    pub struct Mp3Writer;
    impl Mp3Writer {
        pub fn create(_: &std::path::Path, _: u32) -> Result<Mp3Writer, String> {
            Err("This build has no MP3 encoder.".into())
        }
    }
    impl crate::formats::Encoder for Mp3Writer {
        fn write(&mut self, _: &[i16]) -> Result<(), String> {
            Ok(())
        }
        fn finish(self: Box<Self>) -> Result<(), String> {
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::TempDir;

    #[test]
    fn a_second_launch_reaches_the_first() {
        let d = TempDir::new();
        let sock = d.file("s");
        std::fs::write(&sock, "").unwrap(); // leftover of a crash
        let l = single_instance(&sock, &Start::default()).unwrap();
        let (tx, rx) = std::sync::mpsc::channel();
        listen(l, move |s| tx.send(s).unwrap());
        for s in [Start::default(), Start { toggle: true, ..Default::default() }, Start { file: Some("/a b/ü.wav".into()), ..Default::default() }] {
            assert!(single_instance(&sock, &s).is_none());
            assert_eq!(rx.recv_timeout(Duration::from_secs(5)).unwrap(), s);
        }
    }

    #[cfg(feature = "lame")]
    #[test]
    fn mp3_records_reads_and_trims() {
        use crate::formats::{self, test_util::{decode_all, music}, Format};
        let d = TempDir::new();
        let (p, cut) = (d.file("a.mp3"), d.file("b.mp3"));
        let mut e = formats::create(&p, Format::Mp3, 192).unwrap();
        for c in music(240_000).chunks(1920) {
            e.write(c).unwrap();
        }
        e.finish().unwrap();
        assert!((formats::seconds(&p).unwrap() - 5.0).abs() < 0.1);
        let pcm = decode_all(&p);
        assert!((pcm.len() as f64 / 96_000.0 - 5.0).abs() < 0.15, "{}", pcm.len());
        assert!(pcm.iter().any(|s| s.unsigned_abs() > 5000));
        formats::trim(&p, &cut, 1.0, 3.0).unwrap();
        assert!((decode_all(&cut).len() as f64 / 96_000.0 - 2.0).abs() < 0.1);
        assert!(std::fs::metadata(&p).unwrap().len() > 100_000);
    }

    #[test]
    fn local_time_is_plausible() {
        let t = local_time(SystemTime::now());
        assert!(t[0] >= 2026 && (1..=12).contains(&t[1]) && t[3] < 24);
    }
}
