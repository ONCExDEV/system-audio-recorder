//! MP3 without a decoder: cutting on frame boundaries (24 ms) so quality never
//! drops, and reading the length from the frame headers.

use std::fs::File;
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::{read_err, write_err};

/// Parses an MPEG audio frame header: (frame length, samples per frame, sample rate).
fn mp3_frame(h: [u8; 4]) -> Option<(usize, u32, u32)> {
    if h[0] != 0xFF || h[1] & 0xE0 != 0xE0 {
        return None;
    }
    let version = (h[1] >> 3) & 3; // 3 = MPEG1, 2 = MPEG2, 0 = MPEG2.5
    let layer = (h[1] >> 1) & 3; // 1 = Layer III
    let br_idx = (h[2] >> 4) as usize;
    let sr_idx = ((h[2] >> 2) & 3) as usize;
    let pad = ((h[2] >> 1) & 1) as usize;
    if version == 1 || layer != 1 || br_idx == 0 || br_idx == 15 || sr_idx == 3 {
        return None;
    }
    const BR1: [u32; 15] = [0, 32, 40, 48, 56, 64, 80, 96, 112, 128, 160, 192, 224, 256, 320];
    const BR2: [u32; 15] = [0, 8, 16, 24, 32, 40, 48, 56, 64, 80, 96, 112, 128, 144, 160];
    const SR: [u32; 3] = [44100, 48000, 32000];
    let (br, sr, coef, spf) = match version {
        3 => (BR1[br_idx], SR[sr_idx], 144, 1152),
        2 => (BR2[br_idx], SR[sr_idx] / 2, 72, 576),
        _ => (BR2[br_idx], SR[sr_idx] / 4, 72, 576),
    };
    let len = (coef * br * 1000 / sr) as usize + pad;
    Some((len, spf, sr))
}

/// Opens an MP3 and skips the ID3v2 tag, if there is one.
fn open(src: &Path) -> Result<BufReader<File>, String> {
    let mut f = BufReader::with_capacity(1 << 18, File::open(src).map_err(read_err)?);
    let mut id3 = [0u8; 10];
    f.read_exact(&mut id3).map_err(read_err)?;
    let skip = if &id3[0..3] == b"ID3" { 10 + id3[6..10].iter().fold(0u64, |acc, &b| (acc << 7) | (b & 0x7F) as u64) } else { 0 };
    f.seek(SeekFrom::Start(skip)).map_err(read_err)?;
    Ok(f)
}

/// Reads the next whole frame into `frame`: (samples, sample rate).
fn next_frame(f: &mut BufReader<File>, frame: &mut Vec<u8>) -> Result<Option<(u32, u32)>, String> {
    let mut h = [0u8; 4];
    if f.read_exact(&mut h).is_err() {
        return Ok(None);
    }
    loop {
        if let Some((len, spf, sr)) = mp3_frame(h) {
            frame.clear();
            frame.extend_from_slice(&h);
            frame.resize(len.max(4), 0);
            return Ok(f.read_exact(&mut frame[4..]).is_ok().then_some((spf, sr)));
        }
        // Lost sync, or a tag at the end: slide one byte and look again.
        h.rotate_left(1);
        if f.read_exact(&mut h[3..]).is_err() {
            return Ok(None);
        }
    }
}

/// The first frame may only describe the file (and its old length).
fn info_tag(frame: &[u8]) -> Option<usize> {
    let w = &frame[..frame.len().min(64)];
    w.windows(4).position(|x| x == b"Xing" || x == b"Info" || x == b"VBRI")
}

/// Length in seconds from the headers alone; exact for constant bitrate.
pub fn seconds(src: &Path) -> Option<f64> {
    let mut f = open(src).ok()?;
    let start = f.stream_position().ok()?;
    let len = f.get_ref().metadata().ok()?.len();
    let mut frame = Vec::new();
    let (spf, sr) = next_frame(&mut f, &mut frame).ok()??;
    let per_frame = spf as f64 / sr as f64;
    if let Some(at) = info_tag(&frame) {
        let be = |i: usize| Some(u32::from_be_bytes(frame.get(i..i + 4)?.try_into().ok()?));
        if &frame[at..at + 4] == b"VBRI" {
            return Some(be(at + 14)? as f64 * per_frame);
        }
        if be(at + 4)? & 1 != 0 {
            return Some(be(at + 8)? as f64 * per_frame);
        }
    }
    Some((len - start) as f64 / frame.len() as f64 * per_frame)
}

pub fn trim(src: &Path, dst: &Path, start: f64, end: f64) -> Result<(), String> {
    let mut f = open(src)?;
    let mut out = BufWriter::with_capacity(1 << 18, File::create(dst).map_err(write_err)?);
    let mut time = 0.0f64;
    let mut first = true;
    let mut frame = Vec::with_capacity(2048);
    let mut written = 0usize;
    while let Some((spf, sr)) = next_frame(&mut f, &mut frame)? {
        if std::mem::take(&mut first) && info_tag(&frame).is_some() {
            continue;
        }
        let dur = spf as f64 / sr as f64;
        let mid = time + dur / 2.0;
        if mid > end {
            break;
        }
        if mid >= start {
            out.write_all(&frame).map_err(write_err)?;
            written += 1;
        }
        time += dur;
    }
    if written == 0 {
        return Err("Nothing left to save after trimming.".into());
    }
    out.flush().map_err(write_err)?;
    out.get_ref().sync_all().map_err(write_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::TempDir;

    /// 192 kbps, 48 kHz: 576 bytes and 24 ms per frame. Each is numbered.
    fn fake(frames: u8) -> Vec<u8> {
        (0..frames).flat_map(|i| [&[0xFF, 0xFB, 0xB4, 0x00][..], &[i; 572]].concat()).collect()
    }

    #[test]
    fn cuts_whole_frames_and_skips_tags() {
        let d = TempDir::new();
        let (a, b) = (d.file("a.mp3"), d.file("b.mp3"));
        let mut data = b"ID3\x04\0\0\0\0\0\x05hello".to_vec();
        data.extend(fake(100));
        data.extend(b"TAG and some text at the end");
        std::fs::write(&a, data).unwrap();
        assert!((seconds(&a).unwrap() - 2.4).abs() < 0.01);
        trim(&a, &b, 0.24, 1.2).unwrap();
        let got = std::fs::read(&b).unwrap();
        assert_eq!(got.len(), 40 * 576);
        assert_eq!((got[4], got[got.len() - 1]), (10, 49));
        assert!(trim(&a, &b, 9.0, 10.0).is_err());
    }

    #[test]
    fn garbage_is_refused() {
        let d = TempDir::new();
        let (a, b) = (d.file("a.mp3"), d.file("b.mp3"));
        std::fs::write(&a, vec![0xFF; 5000]).unwrap();
        assert!(trim(&a, &b, 0.0, 1.0).is_err());
        assert_eq!(seconds(&a), None);
    }
}
