//! WAV: a crash-safe streaming writer, a reader for the common sample types,
//! and byte-exact trimming.
//!
//! The writer reserves room for an RF64 `ds64` chunk, so recordings larger
//! than 4 GB are upgraded to RF64 instead of being corrupted. Its header is
//! refreshed every few seconds, so the file stays playable after a power cut.

use std::fs::{File, OpenOptions};
use std::io::{BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;
use std::time::{Duration, Instant};

use super::{read_err, write_err, Decoder, Encoder};
use crate::audio::convert::SampleKind;
use crate::audio::{CHANNELS, SAMPLE_RATE};

const HEADER_LEN: u64 = 80;
const BLOCK_ALIGN: u32 = CHANNELS as u32 * 2;

// -------------------------------------------------------------- writer ----

pub struct WavWriter {
    out: BufWriter<File>,
    data_bytes: u64,
    last_header: Instant,
}

/// Header for our own recordings: 48 kHz, stereo, 16-bit.
fn header(data_bytes: u64) -> Vec<u8> {
    let mut fmt = Vec::with_capacity(16);
    fmt.extend(1u16.to_le_bytes()); // PCM
    fmt.extend((CHANNELS as u16).to_le_bytes());
    fmt.extend(SAMPLE_RATE.to_le_bytes());
    fmt.extend((SAMPLE_RATE * BLOCK_ALIGN).to_le_bytes());
    fmt.extend((BLOCK_ALIGN as u16).to_le_bytes());
    fmt.extend(16u16.to_le_bytes());
    header_with(&fmt, data_bytes, data_bytes / BLOCK_ALIGN as u64)
}

fn header_with(fmt: &[u8], data_bytes: u64, frames: u64) -> Vec<u8> {
    let padded = fmt.len() + (fmt.len() & 1);
    let riff = 4 + 36 + 8 + padded as u64 + 8 + data_bytes + (data_bytes & 1);
    let big = riff > u32::MAX as u64;
    let mut h = Vec::with_capacity(HEADER_LEN as usize);
    h.extend(if big { b"RF64" } else { b"RIFF" });
    h.extend(if big { u32::MAX } else { riff as u32 }.to_le_bytes());
    h.extend(b"WAVE");
    h.extend(if big { b"ds64" } else { b"JUNK" });
    h.extend(28u32.to_le_bytes());
    if big {
        h.extend(riff.to_le_bytes());
        h.extend(data_bytes.to_le_bytes());
        h.extend(frames.to_le_bytes());
        h.extend(0u32.to_le_bytes());
    } else {
        h.extend([0u8; 28]);
    }
    h.extend(b"fmt ");
    h.extend((fmt.len() as u32).to_le_bytes());
    h.extend(fmt);
    h.resize(h.len() + (fmt.len() & 1), 0);
    h.extend(b"data");
    h.extend(if big { u32::MAX } else { data_bytes as u32 }.to_le_bytes());
    h
}

impl WavWriter {
    pub fn create(path: &Path) -> Result<WavWriter, String> {
        let file = File::create(path).map_err(|e| format!("Could not create the file: {e}"))?;
        let mut out = BufWriter::with_capacity(1 << 18, file);
        out.write_all(&header(0)).map_err(write_err)?;
        Ok(WavWriter { out, data_bytes: 0, last_header: Instant::now() })
    }

    fn refresh_header(&mut self) -> Result<(), String> {
        self.out.flush().map_err(write_err)?;
        let f = self.out.get_mut();
        f.seek(SeekFrom::Start(0)).map_err(write_err)?;
        f.write_all(&header(self.data_bytes)).map_err(write_err)?;
        f.seek(SeekFrom::End(0)).map_err(write_err)?;
        self.last_header = Instant::now();
        Ok(())
    }
}

impl Encoder for WavWriter {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        // Every supported platform is little-endian, just like WAV.
        let bytes = unsafe { std::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 2) };
        self.out.write_all(bytes).map_err(write_err)?;
        self.data_bytes += bytes.len() as u64;
        if self.last_header.elapsed() > Duration::from_secs(5) {
            self.refresh_header()?;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), String> {
        self.refresh_header()?;
        self.out.get_mut().sync_all().map_err(write_err)
    }
}

/// After a crash the header can be a few seconds behind the audio on disk.
/// Only touches files with our own header layout.
pub fn repair(path: &Path) -> Result<(), String> {
    let mut f = OpenOptions::new().read(true).write(true).open(path).map_err(read_err)?;
    let len = f.metadata().map_err(read_err)?.len();
    let mut old = vec![0u8; HEADER_LEN as usize];
    f.read_exact(&mut old).map_err(read_err)?;
    if old[36..HEADER_LEN as usize - 4] != header(0)[36..HEADER_LEN as usize - 4] && &old[0..4] != b"RF64" {
        return Err("This is not one of our recordings.".into());
    }
    let data = (len - HEADER_LEN) / BLOCK_ALIGN as u64 * BLOCK_ALIGN as u64;
    f.seek(SeekFrom::Start(0)).map_err(write_err)?;
    f.write_all(&header(data)).map_err(write_err)?;
    f.sync_all().map_err(write_err)
}

// -------------------------------------------------------------- reader ----

pub struct WavInfo {
    fmt: Vec<u8>,
    data_off: u64,
    data_len: u64,
    pub rate: u32,
    channels: usize,
    align: u64,
}

impl WavInfo {
    fn frames(&self) -> u64 {
        self.data_len / self.align
    }
    pub fn seconds(&self) -> f64 {
        self.frames() as f64 / self.rate as f64
    }
    fn kind(&self) -> Option<SampleKind> {
        let u16_at = |i: usize| Some(u16::from_le_bytes(self.fmt.get(i..i + 2)?.try_into().ok()?));
        let mut tag = u16_at(0)?;
        if tag == 0xFFFE {
            tag = u16_at(24)?; // the sub-format GUID starts with the real tag
        }
        SampleKind::from_wave(tag, u16_at(14)?)
    }
}

pub fn read_info<R: Read + Seek>(f: &mut R) -> Result<WavInfo, String> {
    let file_len = f.seek(SeekFrom::End(0)).map_err(read_err)?;
    f.seek(SeekFrom::Start(0)).map_err(read_err)?;
    let mut hdr = [0u8; 12];
    f.read_exact(&mut hdr).map_err(read_err)?;
    let rf64 = &hdr[0..4] == b"RF64";
    if !(&hdr[0..4] == b"RIFF" || rf64) || &hdr[8..12] != b"WAVE" {
        return Err("This WAV file has an unsupported layout.".into());
    }
    let mut fmt = Vec::new();
    let mut data64 = None;
    let mut pos = 12u64;
    let (data_off, data_len) = loop {
        let mut ch = [0u8; 8];
        f.seek(SeekFrom::Start(pos)).map_err(read_err)?;
        if f.read_exact(&mut ch).is_err() {
            return Err("This WAV file has no audio data.".into());
        }
        let size = u32::from_le_bytes([ch[4], ch[5], ch[6], ch[7]]) as u64;
        pos += 8;
        match &ch[0..4] {
            b"fmt " if (16..=1024).contains(&size) => {
                fmt = vec![0u8; size as usize];
                f.read_exact(&mut fmt).map_err(read_err)?;
            }
            b"ds64" => {
                let mut b = [0u8; 16];
                f.read_exact(&mut b).map_err(read_err)?;
                data64 = Some(u64::from_le_bytes(b[8..16].try_into().unwrap()));
            }
            b"data" => {
                let left = file_len.saturating_sub(pos);
                let len = if rf64 && size == u32::MAX as u64 { data64.unwrap_or(left) } else { size };
                break (pos, len.min(left));
            }
            _ => {}
        }
        pos += size + (size & 1);
    };
    if fmt.len() < 16 {
        return Err("This WAV file has no format information.".into());
    }
    let channels = u16::from_le_bytes([fmt[2], fmt[3]]) as usize;
    let rate = u32::from_le_bytes([fmt[4], fmt[5], fmt[6], fmt[7]]);
    let align = u16::from_le_bytes([fmt[12], fmt[13]]) as u64;
    if channels == 0 || rate == 0 || align == 0 {
        return Err("This WAV file has an unsupported format.".into());
    }
    Ok(WavInfo { fmt, data_off, data_len, rate, channels, align })
}

pub struct WavDecoder {
    f: BufReader<File>,
    info: WavInfo,
    kind: SampleKind,
    frame: u64,
    raw: Vec<u8>,
}

impl WavDecoder {
    pub fn open(path: &Path) -> Result<WavDecoder, String> {
        let mut f = BufReader::with_capacity(1 << 18, File::open(path).map_err(read_err)?);
        let info = read_info(&mut f)?;
        let kind = info.kind().ok_or("This WAV file has an unsupported format.")?;
        if info.align != (info.channels * kind.bytes()) as u64 {
            return Err("This WAV file has an unsupported format.".into());
        }
        f.seek(SeekFrom::Start(info.data_off)).map_err(read_err)?;
        Ok(WavDecoder { f, info, kind, frame: 0, raw: Vec::new() })
    }
}

impl Decoder for WavDecoder {
    fn rate(&self) -> u32 {
        self.info.rate
    }
    fn channels(&self) -> usize {
        self.info.channels
    }
    fn duration(&self) -> f64 {
        self.info.seconds()
    }
    fn seek(&mut self, secs: f64) -> Result<(), String> {
        self.frame = ((secs.max(0.0) * self.info.rate as f64) as u64).min(self.info.frames());
        self.f.seek(SeekFrom::Start(self.info.data_off + self.frame * self.info.align)).map_err(read_err)?;
        Ok(())
    }
    fn read(&mut self, out: &mut Vec<i16>) -> Result<Option<f64>, String> {
        let n = (self.info.frames() - self.frame).min(8192);
        if n == 0 {
            return Ok(None);
        }
        let at = self.frame as f64 / self.info.rate as f64;
        self.raw.resize((n * self.info.align) as usize, 0);
        self.f.read_exact(&mut self.raw).map_err(read_err)?;
        out.clear();
        self.kind.to_i16(&self.raw, out);
        self.frame += n;
        Ok(Some(at))
    }
}

// ------------------------------------------------------------ trimming ----

/// Copies `start..end` (seconds) sample-exact, keeping the original format.
pub fn trim(src: &Path, dst: &Path, start: f64, end: f64) -> Result<(), String> {
    let mut f = File::open(src).map_err(read_err)?;
    let info = read_info(&mut f)?;
    let a = ((start * info.rate as f64).round() as u64).min(info.frames());
    let b = ((end * info.rate as f64).round() as u64).clamp(a, info.frames());
    if a == b {
        return Err("Nothing left to save after trimming.".into());
    }
    let bytes = (b - a) * info.align;
    let mut out = File::create(dst).map_err(write_err)?;
    out.write_all(&header_with(&info.fmt, bytes, b - a)).map_err(write_err)?;
    f.seek(SeekFrom::Start(info.data_off + a * info.align)).map_err(read_err)?;
    let mut buf = vec![0u8; 1 << 20];
    let mut left = bytes;
    while left > 0 {
        let n = left.min(buf.len() as u64) as usize;
        f.read_exact(&mut buf[..n]).map_err(read_err)?;
        out.write_all(&buf[..n]).map_err(write_err)?;
        left -= n as u64;
    }
    if bytes & 1 == 1 {
        out.write_all(&[0]).map_err(write_err)?;
    }
    out.sync_all().map_err(write_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::{decode_all, noise, TempDir};

    fn write(path: &Path, samples: &[i16]) {
        let mut w = Box::new(WavWriter::create(path).unwrap());
        w.write(samples).unwrap();
        w.finish().unwrap();
    }

    #[test]
    fn round_trip_and_exact_trim() {
        let d = TempDir::new();
        let pcm = noise(96_000);
        write(&d.file("a.wav"), &pcm);
        assert_eq!(decode_all(&d.file("a.wav")), pcm);
        trim(&d.file("a.wav"), &d.file("b.wav"), 0.25, 0.75).unwrap();
        assert_eq!(decode_all(&d.file("b.wav")), pcm[24_000..72_000]);
        assert!(trim(&d.file("a.wav"), &d.file("c.wav"), 5.0, 6.0).is_err());
    }

    #[test]
    fn header_upgrades_to_rf64_beyond_4_gb() {
        assert_eq!(header(0).len() as u64, HEADER_LEN);
        let big = 6_000_000_000u64;
        let h = header(big);
        assert_eq!(&h[0..4], b"RF64");
        assert_eq!(u64::from_le_bytes(h[28..36].try_into().unwrap()), big);
        assert_eq!(h.len() as u64, HEADER_LEN);
    }

    #[test]
    fn repair_recovers_audio_written_after_the_last_header() {
        let d = TempDir::new();
        let p = d.file("a.wav");
        let pcm = noise(4800);
        write(&p, &pcm);
        let mut b = std::fs::read(&p).unwrap();
        b[..HEADER_LEN as usize].copy_from_slice(&header(0));
        b.push(7); // half a sample at the end
        std::fs::write(&p, b).unwrap();
        assert!(decode_all(&p).is_empty());
        repair(&p).unwrap();
        assert_eq!(decode_all(&p), pcm);
    }

    #[test]
    fn damaged_files_give_errors_not_crashes() {
        let d = TempDir::new();
        let p = d.file("a.wav");
        write(&p, &noise(100));
        let good = std::fs::read(&p).unwrap();
        for cut in 0..good.len() {
            std::fs::write(&p, &good[..cut]).unwrap();
            if let Ok(mut dec) = WavDecoder::open(&p) {
                while let Ok(Some(_)) = dec.read(&mut Vec::new()) {}
            }
        }
    }
}
