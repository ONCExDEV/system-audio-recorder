//! A small FLAC encoder and decoder, written for this app so no library is
//! needed. The encoder uses fixed predictors with partitioned Rice coding
//! and picks the best stereo mode per block. The decoder reads any FLAC file
//! up to 24 bits.
//!
//! FLAC frames stand on their own, so a recording cut short by a crash still
//! plays; only the total length in the header is filled in at the end.

use std::fs::{File, OpenOptions};
use std::io::{BufWriter, Read, Seek, SeekFrom, Write};
use std::path::Path;

use super::{read_err, write_err, Decoder, Encoder};
use crate::audio::{CHANNELS, SAMPLE_RATE};

const BLOCK: usize = 4096;
const STREAMINFO_AT: u64 = 8;

const fn crc_table8() -> [u8; 256] {
    let mut t = [0u8; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = i as u8;
        let mut b = 0;
        while b < 8 {
            c = if c & 0x80 != 0 { (c << 1) ^ 0x07 } else { c << 1 };
            b += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

const fn crc_table16() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut b = 0;
        while b < 8 {
            c = if c & 0x8000 != 0 { (c << 1) ^ 0x8005 } else { c << 1 };
            b += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC8: [u8; 256] = crc_table8();
static CRC16: [u16; 256] = crc_table16();

fn crc8(b: &[u8]) -> u8 {
    b.iter().fold(0, |c, &x| CRC8[(c ^ x) as usize])
}
fn crc16(b: &[u8]) -> u16 {
    b.iter().fold(0, |c, &x| (c << 8) ^ CRC16[((c >> 8) as u8 ^ x) as usize])
}

// ------------------------------------------------------------- encoder ----

#[derive(Default)]
struct BitWriter {
    buf: Vec<u8>,
    acc: u64,
    n: u32,
}

impl BitWriter {
    #[inline]
    fn put(&mut self, v: u32, bits: u32) {
        debug_assert!(bits <= 32);
        self.acc = (self.acc << bits) | (v as u64 & ((1u64 << bits) - 1));
        self.n += bits;
        while self.n >= 8 {
            self.n -= 8;
            self.buf.push((self.acc >> self.n) as u8);
        }
    }
    #[inline]
    fn rice(&mut self, v: i32, k: u32) {
        let u = zigzag(v);
        let mut q = u >> k;
        while q >= 24 {
            self.put(0, 24);
            q -= 24;
        }
        // `q` zeros, a one, then the low bits.
        self.put(1, q + 1);
        self.put(u & ((1u32 << k) - 1), k);
    }
    fn align(&mut self) {
        if self.n > 0 {
            self.put(0, 8 - self.n);
        }
    }
}

#[inline]
fn zigzag(v: i32) -> u32 {
    ((v << 1) ^ (v >> 31)) as u32
}

/// How one channel of a block will be stored.
struct Plan {
    order: usize,
    residual: Vec<i32>,
    partition_order: u32,
    params: Vec<u32>,
    bits: u64,
    constant: bool,
}

/// Applies the fixed predictor of the given order (differences of differences).
fn plan(x: &[i32], bps: u32) -> Plan {
    let n = x.len();
    if x.iter().all(|&v| v == x[0]) {
        return Plan { order: 0, residual: Vec::new(), partition_order: 0, params: Vec::new(), bits: bps as u64, constant: true };
    }
    // Pick the predictor with the smallest total error, in one pass.
    let mut order = 0;
    if n > 4 {
        let mut sums = [0u64; 5];
        for i in 4..n {
            let (a, b, c, d, e) = (x[i], x[i - 1], x[i - 2], x[i - 3], x[i - 4]);
            sums[0] += a.unsigned_abs() as u64;
            sums[1] += (a - b).unsigned_abs() as u64;
            sums[2] += (a - 2 * b + c).unsigned_abs() as u64;
            sums[3] += (a - 3 * b + 3 * c - d).unsigned_abs() as u64;
            sums[4] += (a - 4 * b + 6 * c - 4 * d + e).unsigned_abs() as u64;
        }
        order = (0..5).min_by_key(|&i| sums[i]).unwrap();
    }
    let residual: Vec<i32> = match order {
        0 => x.to_vec(),
        1 => x.windows(2).map(|w| w[1] - w[0]).collect(),
        2 => x.windows(3).map(|w| w[2] - 2 * w[1] + w[0]).collect(),
        3 => x.windows(4).map(|w| w[3] - 3 * w[2] + 3 * w[1] - w[0]).collect(),
        _ => x.windows(5).map(|w| w[4] - 4 * w[3] + 6 * w[2] - 4 * w[1] + w[0]).collect(),
    };

    // Try splitting the block in 1, 2, 4 ... 64 parts with their own parameter.
    let mut max_po = 0u32;
    while max_po < 6 && n.is_multiple_of(2 << max_po) && (n >> (max_po + 1)) > order + 1 {
        max_po += 1;
    }
    let size = n >> max_po;
    let mut sums: Vec<u64> = (0..1usize << max_po)
        .map(|p| {
            let (a, b) = ((p * size).max(order) - order, (p + 1) * size - order);
            residual[a..b].iter().map(|&v| zigzag(v) as u64).sum()
        })
        .collect();
    let mut best: Option<(u64, u32, Vec<u32>)> = None;
    for po in (0..=max_po).rev() {
        let part = n >> po;
        let mut bits = 0;
        let params: Vec<u32> = sums
            .iter()
            .enumerate()
            .map(|(p, &s)| {
                let count = (part - if p == 0 { order } else { 0 }) as u64;
                let mean = s / count.max(1);
                let guess = 64 - mean.leading_zeros();
                let (cost, k) = (guess.saturating_sub(2)..=guess.min(30))
                    .map(|k| (count * (k as u64 + 1) + (s >> k), k))
                    .min()
                    .unwrap();
                bits += cost + 5;
                k
            })
            .collect();
        if best.as_ref().is_none_or(|b| bits < b.0) {
            best = Some((bits, po, params));
        }
        sums = sums.chunks(2).map(|c| c.iter().sum()).collect();
    }
    let (bits, partition_order, params) = best.unwrap();
    Plan { order, residual, partition_order, params, bits: bits + order as u64 * bps as u64 + 6, constant: false }
}

fn put_subframe(w: &mut BitWriter, x: &[i32], p: &Plan, bps: u32) {
    if p.constant {
        w.put(0, 8);
        w.put(x[0] as u32, bps);
        return;
    }
    if p.bits >= x.len() as u64 * bps as u64 {
        w.put(0b0000_0010, 8); // verbatim: this block does not compress
        for &v in x {
            w.put(v as u32, bps);
        }
        return;
    }
    w.put(((8 + p.order) as u32) << 1, 8);
    for &v in &x[..p.order] {
        w.put(v as u32, bps);
    }
    let wide = p.params.iter().any(|&k| k > 14);
    w.put(wide as u32, 2);
    w.put(p.partition_order, 4);
    let part = x.len() >> p.partition_order;
    let mut at = 0;
    for (i, &k) in p.params.iter().enumerate() {
        w.put(k, if wide { 5 } else { 4 });
        let end = (i + 1) * part - p.order;
        for &r in &p.residual[at..end] {
            w.rice(r, k);
        }
        at = end;
    }
}

/// Block, sample-rate and frame numbers in FLAC's UTF-8 style.
fn put_utf8(out: &mut Vec<u8>, v: u64) {
    if v < 0x80 {
        out.push(v as u8);
        return;
    }
    let mut extra = 1;
    while extra < 6 && v >> (6 * extra + 6 - extra) != 0 {
        extra += 1;
    }
    let lead = !0u8 << (7 - extra);
    out.push(lead | (v >> (6 * extra)) as u8);
    for i in (0..extra).rev() {
        out.push(0x80 | (v >> (6 * i)) as u8 & 0x3F);
    }
}

pub struct FlacWriter {
    out: BufWriter<File>,
    rate: u32,
    channels: usize,
    bps: u32,
    /// Samples waiting for a full block, one list per channel.
    pending: Vec<Vec<i32>>,
    frame_no: u64,
    total: u64,
    bits: BitWriter,
}

impl FlacWriter {
    pub fn create(path: &Path) -> Result<FlacWriter, String> {
        Self::with_format(path, SAMPLE_RATE, CHANNELS, 16)
    }

    fn with_format(path: &Path, rate: u32, channels: usize, bps: u32) -> Result<FlacWriter, String> {
        let file = File::create(path).map_err(|e| format!("Could not create the file: {e}"))?;
        let mut w = FlacWriter {
            out: BufWriter::with_capacity(1 << 16, file),
            rate,
            channels,
            bps,
            pending: vec![Vec::with_capacity(BLOCK * 2); channels],
            frame_no: 0,
            total: 0,
            bits: BitWriter::default(),
        };
        w.out.write_all(b"fLaC").map_err(write_err)?;
        w.out.write_all(&[0x80, 0, 0, 34]).map_err(write_err)?;
        w.out.write_all(&w.streaminfo()).map_err(write_err)?;
        Ok(w)
    }

    fn streaminfo(&self) -> [u8; 34] {
        let mut s = [0u8; 34];
        s[0..2].copy_from_slice(&(BLOCK as u16).to_be_bytes());
        s[2..4].copy_from_slice(&(BLOCK as u16).to_be_bytes());
        // Bytes 4..10 (frame sizes) and 18..34 (MD5) stay 0 = "unknown".
        let packed = (self.rate as u64) << 44 | (self.channels as u64 - 1) << 41 | (self.bps as u64 - 1) << 36 | (self.total & 0xF_FFFF_FFFF);
        s[10..18].copy_from_slice(&packed.to_be_bytes());
        s
    }

    fn push(&mut self, interleaved: impl Iterator<Item = i32>) -> Result<(), String> {
        let ch = self.channels;
        for (i, v) in interleaved.enumerate() {
            self.pending[i % ch].push(v);
        }
        while self.pending[0].len() >= BLOCK {
            self.block(BLOCK)?;
            // About once a second, so a crash costs next to nothing. Silence
            // is so small that it would stay in memory for hours.
            if self.frame_no % 12 == 1 {
                self.out.flush().map_err(write_err)?;
            }
        }
        Ok(())
    }

    fn block(&mut self, n: usize) -> Result<(), String> {
        let bps = self.bps;
        let mut mode = self.channels as u32 - 1;
        let mut subs: Vec<(Vec<i32>, Plan, u32)> = Vec::with_capacity(self.channels);
        if self.channels == 2 {
            let l = &self.pending[0][..n];
            let r = &self.pending[1][..n];
            let mid: Vec<i32> = l.iter().zip(r).map(|(a, b)| (a + b) >> 1).collect();
            let side: Vec<i32> = l.iter().zip(r).map(|(a, b)| a - b).collect();
            let (pl, pr, pm, ps) = (plan(l, bps), plan(r, bps), plan(&mid, bps), plan(&side, bps + 1));
            let costs = [(pl.bits + pr.bits, 1), (pl.bits + ps.bits, 8), (ps.bits + pr.bits, 9), (pm.bits + ps.bits, 10)];
            mode = costs.into_iter().min().unwrap().1;
            subs = match mode {
                8 => vec![(l.to_vec(), pl, bps), (side, ps, bps + 1)],
                9 => vec![(side, ps, bps + 1), (r.to_vec(), pr, bps)],
                10 => vec![(mid, pm, bps), (side, ps, bps + 1)],
                _ => vec![(l.to_vec(), pl, bps), (r.to_vec(), pr, bps)],
            };
        } else {
            for c in &self.pending {
                let x = c[..n].to_vec();
                let p = plan(&x, bps);
                subs.push((x, p, bps));
            }
        }

        let w = &mut self.bits;
        w.buf.clear();
        w.buf.extend([0xFF, 0xF8]);
        let size_code: u8 = if n == BLOCK { 12 } else { 7 };
        let rate_code: u8 = match self.rate {
            44_100 => 9,
            48_000 => 10,
            96_000 => 11,
            _ => 0,
        };
        let bps_code: u8 = match bps {
            16 => 4,
            24 => 6,
            _ => 0,
        };
        w.buf.push(size_code << 4 | rate_code);
        w.buf.push((mode as u8) << 4 | bps_code << 1);
        put_utf8(&mut w.buf, self.frame_no);
        if n != BLOCK {
            w.buf.extend((n as u16 - 1).to_be_bytes());
        }
        w.buf.push(crc8(&w.buf));
        for (x, p, bps) in &subs {
            put_subframe(w, x, p, *bps);
        }
        w.align();
        let crc = crc16(&w.buf);
        w.buf.extend(crc.to_be_bytes());
        self.out.write_all(&w.buf).map_err(write_err)?;
        for c in &mut self.pending {
            c.drain(..n);
        }
        self.frame_no += 1;
        self.total += n as u64;
        Ok(())
    }

    fn close(mut self) -> Result<(), String> {
        let left = self.pending[0].len();
        if left > 0 {
            self.block(left)?;
        }
        self.out.flush().map_err(write_err)?;
        let info = self.streaminfo();
        let f = self.out.get_mut();
        f.seek(SeekFrom::Start(STREAMINFO_AT)).map_err(write_err)?;
        f.write_all(&info).map_err(write_err)?;
        f.sync_all().map_err(write_err)
    }
}

impl Encoder for FlacWriter {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.push(samples.iter().map(|&s| s as i32))
    }
    fn finish(self: Box<Self>) -> Result<(), String> {
        self.close()
    }
}

// ------------------------------------------------------------- decoder ----

const BAD: &str = "This FLAC file is damaged.";

struct BitReader {
    f: File,
    buf: Vec<u8>,
    at: usize,
    acc: u64,
    n: u32,
}

impl BitReader {
    fn byte(&mut self) -> Result<u8, String> {
        if self.at == self.buf.len() {
            self.buf.resize(1 << 16, 0);
            let got = self.f.read(&mut self.buf).map_err(read_err)?;
            self.buf.truncate(got);
            self.at = 0;
            if got == 0 {
                return Err(BAD.into());
            }
        }
        self.at += 1;
        Ok(self.buf[self.at - 1])
    }
    fn at_end(&mut self) -> bool {
        if self.at < self.buf.len() {
            return false;
        }
        match self.byte() {
            Ok(_) => {
                self.at -= 1;
                false
            }
            Err(_) => true,
        }
    }
    #[inline]
    fn bits(&mut self, count: u32) -> Result<u32, String> {
        while self.n < count {
            self.acc = (self.acc << 8) | self.byte()? as u64;
            self.n += 8;
        }
        self.n -= count;
        Ok((self.acc >> self.n) as u32 & ((1u64 << count) - 1) as u32)
    }
    #[inline]
    fn signed(&mut self, count: u32) -> Result<i32, String> {
        if count == 0 {
            return Ok(0);
        }
        let v = self.bits(count)?;
        Ok(((v << (32 - count)) as i32) >> (32 - count))
    }
    #[inline]
    fn unary(&mut self) -> Result<u32, String> {
        let mut zeros = 0u32;
        loop {
            let live = self.acc & ((1u64 << self.n) - 1);
            if live != 0 {
                let top = 63 - live.leading_zeros();
                zeros += self.n - 1 - top;
                self.n = top;
                return Ok(zeros);
            }
            zeros += self.n;
            if zeros > 1 << 26 {
                return Err(BAD.into());
            }
            self.acc = self.byte()? as u64;
            self.n = 8;
        }
    }
    fn align(&mut self) {
        self.n -= self.n % 8;
    }
    fn seek(&mut self, pos: u64) -> Result<(), String> {
        self.f.seek(SeekFrom::Start(pos)).map_err(read_err)?;
        self.buf.clear();
        (self.at, self.acc, self.n) = (0, 0, 0);
        Ok(())
    }
}

#[derive(Clone, Copy)]
struct FrameHeader {
    /// First sample of this frame.
    start: u64,
    size: usize,
    mode: u8,
    len: usize,
}

pub struct FlacDecoder {
    r: BitReader,
    rate: u32,
    channels: usize,
    bps: u32,
    total: u64,
    block: usize,
    audio_at: u64,
    file_len: u64,
    /// Sample to continue from after a seek; earlier ones are dropped.
    skip_to: u64,
    ch: Vec<Vec<i32>>,
}

impl FlacDecoder {
    pub fn open(path: &Path) -> Result<FlacDecoder, String> {
        let mut f = File::open(path).map_err(read_err)?;
        let file_len = f.metadata().map_err(read_err)?.len();
        let mut magic = [0u8; 10];
        f.read_exact(&mut magic).map_err(read_err)?;
        let mut pos = 0;
        if &magic[0..3] == b"ID3" {
            pos = 10 + magic[6..10].iter().fold(0u64, |a, &b| (a << 7) | (b & 0x7F) as u64);
            f.seek(SeekFrom::Start(pos)).map_err(read_err)?;
            f.read_exact(&mut magic[..4]).map_err(read_err)?;
        }
        if &magic[0..4] != b"fLaC" {
            return Err("This is not a FLAC file.".into());
        }
        pos += 4;
        let mut info = None;
        loop {
            f.seek(SeekFrom::Start(pos)).map_err(read_err)?;
            let mut h = [0u8; 4];
            f.read_exact(&mut h).map_err(read_err)?;
            let len = u32::from_be_bytes([0, h[1], h[2], h[3]]) as u64;
            if h[0] & 0x7F == 0 && len >= 34 {
                let mut s = [0u8; 34];
                f.read_exact(&mut s).map_err(read_err)?;
                info = Some(s);
            }
            pos += 4 + len;
            if h[0] & 0x80 != 0 {
                break;
            }
        }
        let s = info.ok_or(BAD)?;
        let packed = u64::from_be_bytes(s[10..18].try_into().unwrap());
        let rate = (packed >> 44) as u32;
        let bps = (packed >> 36 & 31) as u32 + 1;
        if rate == 0 || !(4..=24).contains(&bps) {
            return Err("This FLAC file has an unsupported format.".into());
        }
        let mut r = BitReader { f, buf: Vec::new(), at: 0, acc: 0, n: 0 };
        r.seek(pos)?;
        let mut d = FlacDecoder {
            r,
            rate,
            channels: (packed >> 41 & 7) as usize + 1,
            bps,
            total: packed & 0xF_FFFF_FFFF,
            block: u16::from_be_bytes([s[0], s[1]]) as usize,
            audio_at: pos,
            file_len,
            skip_to: 0,
            ch: Vec::new(),
        };
        if d.total == 0 {
            d.total = d.find_total()?;
        }
        Ok(d)
    }

    /// Parses a frame header at the start of `b`.
    fn header(&self, b: &[u8]) -> Option<FrameHeader> {
        if b.len() < 6 || b[0] != 0xFF || b[1] & 0xFE != 0xF8 || b[3] & 1 != 0 {
            return None;
        }
        let (size_code, rate_code) = (b[2] >> 4, b[2] & 15);
        let mode = b[3] >> 4;
        if size_code == 0 || rate_code == 15 || mode > 10 {
            return None;
        }
        let count = if mode < 8 { mode as usize + 1 } else { 2 };
        let bps_ok = match b[3] >> 1 & 7 {
            0 => true,
            1 => self.bps == 8,
            2 => self.bps == 12,
            4 => self.bps == 16,
            5 => self.bps == 20,
            6 => self.bps == 24,
            _ => false,
        };
        if count != self.channels || !bps_ok {
            return None;
        }
        let extra = match b[4].leading_ones() {
            0 => 0,
            n @ 2..=7 => n as usize - 1,
            _ => return None,
        };
        let mut num = if extra == 0 { b[4] as u64 } else { (b[4] as u64) & ((1u64 << (6 - extra)) - 1) };
        let mut at = 5;
        for _ in 0..extra {
            let c = *b.get(at)?;
            if c & 0xC0 != 0x80 {
                return None;
            }
            num = num << 6 | (c & 0x3F) as u64;
            at += 1;
        }
        let size = match size_code {
            1 => 192,
            2..=5 => 576 << (size_code - 2),
            6 => {
                at += 1;
                *b.get(at - 1)? as usize + 1
            }
            7 => {
                at += 2;
                u16::from_be_bytes([*b.get(at - 2)?, *b.get(at - 1)?]) as usize + 1
            }
            _ => 256 << (size_code - 8),
        };
        at += match rate_code {
            12 => 1,
            13 | 14 => 2,
            _ => 0,
        };
        if *b.get(at)? != crc8(&b[..at]) {
            return None;
        }
        let start = if b[1] & 1 == 1 { num } else { num.checked_mul(self.block as u64)? };
        Some(FrameHeader { start, size, mode, len: at + 1 })
    }

    /// First valid frame header in the file at or after `pos`.
    fn scan(&mut self, pos: u64) -> Result<Option<(u64, FrameHeader)>, String> {
        let mut pos = pos;
        let mut buf = vec![0u8; 1 << 16];
        loop {
            self.r.f.seek(SeekFrom::Start(pos)).map_err(read_err)?;
            let mut got = 0;
            while got < buf.len() {
                match self.r.f.read(&mut buf[got..]).map_err(read_err)? {
                    0 => break,
                    n => got += n,
                }
            }
            for i in 0..got {
                if let Some(h) = self.header(&buf[i..got]) {
                    return Ok(Some((pos + i as u64, h)));
                }
            }
            if got < buf.len() {
                return Ok(None);
            }
            pos += got as u64 - 16;
        }
    }

    /// Length of a file without one in its header: look at the last frames.
    fn find_total(&mut self) -> Result<u64, String> {
        let mut at = self.file_len.saturating_sub(1 << 17).max(self.audio_at);
        let mut total = 0;
        while let Some((pos, h)) = self.scan(at)? {
            total = h.start + h.size as u64;
            at = pos + h.len as u64;
        }
        self.r.seek(self.audio_at)?;
        Ok(total)
    }

    fn seek_sample(&mut self, target: u64) -> Result<(), String> {
        let (mut lo, mut hi) = (self.audio_at, self.file_len);
        while hi.saturating_sub(lo) > 1 << 16 {
            let mid = lo + (hi - lo) / 2;
            match self.scan(mid)? {
                Some((pos, h)) if h.start <= target => lo = pos,
                _ => hi = mid,
            }
        }
        self.r.seek(lo)?;
        self.skip_to = target;
        Ok(())
    }

    /// Decodes the next frame into `self.ch`; returns its first sample.
    fn frame(&mut self) -> Result<Option<u64>, String> {
        self.r.align();
        // Leftover whole bytes in the accumulator belong to the next frame.
        let mut head = Vec::with_capacity(16);
        loop {
            if self.r.n == 0 && self.r.at_end() {
                return Ok(None); // clean end, or trailing junk
            }
            head.push(self.r.bits(8)? as u8);
            // Slide forward until a header fits (skips padding and tags).
            while !head.is_empty() && (head[0] != 0xFF || head.len() > 1 && head[1] & 0xFE != 0xF8 || head.len() > 16) {
                head.remove(0);
            }
            if head.len() >= 6 {
                if let Some(h) = self.header(&head) {
                    if h.len == head.len() {
                        self.body(h)?;
                        return Ok(Some(h.start));
                    }
                }
            }
        }
    }

    fn body(&mut self, h: FrameHeader) -> Result<(), String> {
        let mut ch = std::mem::take(&mut self.ch);
        ch.resize(self.channels, Vec::new());
        for (i, c) in ch.iter_mut().enumerate() {
            let side = matches!((h.mode, i), (8, 1) | (9, 0) | (10, 1));
            self.subframe(c, h.size, self.bps + side as u32)?;
        }
        self.r.align();
        self.r.bits(16)?; // frame checksum
        if h.mode >= 8 {
            let (a, b) = ch.split_at_mut(1);
            for (x, y) in a[0].iter_mut().zip(b[0].iter_mut()) {
                match h.mode {
                    8 => *y = x.wrapping_sub(*y),
                    9 => *x = x.wrapping_add(*y),
                    _ => {
                        let m = (*x << 1) | (*y & 1);
                        let s = *y;
                        *x = m.wrapping_add(s) >> 1;
                        *y = m.wrapping_sub(s) >> 1;
                    }
                }
            }
        }
        self.ch = ch;
        Ok(())
    }

    fn subframe(&mut self, x: &mut Vec<i32>, n: usize, bps: u32) -> Result<(), String> {
        x.clear();
        let head = self.r.bits(8)?;
        let kind = head >> 1 & 63;
        let mut wasted = 0;
        if head & 1 == 1 {
            wasted = self.r.unary()? + 1;
        }
        if head & 0x80 != 0 || wasted >= bps {
            return Err(BAD.into());
        }
        let bps = bps - wasted;
        match kind {
            0 => x.resize(n, self.r.signed(bps)?),
            1 => {
                for _ in 0..n {
                    x.push(self.r.signed(bps)?);
                }
            }
            8..=12 => {
                let order = kind as usize - 8;
                self.warm_up(x, n, order, bps)?;
                self.residual(x, n, order)?;
                for i in order..n {
                    let p = |k: usize| x[i - k] as i64;
                    let guess = match order {
                        0 => 0,
                        1 => p(1),
                        2 => 2 * p(1) - p(2),
                        3 => 3 * p(1) - 3 * p(2) + p(3),
                        _ => 4 * p(1) - 6 * p(2) + 4 * p(3) - p(4),
                    };
                    x[i] = x[i].wrapping_add(guess as i32);
                }
            }
            32..=63 => {
                let order = kind as usize - 31;
                self.warm_up(x, n, order, bps)?;
                let precision = self.r.bits(4)? + 1;
                let shift = self.r.signed(5)?;
                if precision == 16 || shift < 0 {
                    return Err(BAD.into());
                }
                let mut coef = [0i64; 32];
                for c in &mut coef[..order] {
                    *c = self.r.signed(precision)? as i64;
                }
                self.residual(x, n, order)?;
                for i in order..n {
                    let sum: i64 = coef[..order].iter().zip(x[i - order..i].iter().rev()).map(|(c, v)| c * *v as i64).sum();
                    x[i] = x[i].wrapping_add((sum >> shift) as i32);
                }
            }
            _ => return Err(BAD.into()),
        }
        if wasted > 0 {
            x.iter_mut().for_each(|v| *v <<= wasted);
        }
        Ok(())
    }

    fn warm_up(&mut self, x: &mut Vec<i32>, n: usize, order: usize, bps: u32) -> Result<(), String> {
        if order > n {
            return Err(BAD.into());
        }
        for _ in 0..order {
            x.push(self.r.signed(bps)?);
        }
        Ok(())
    }

    fn residual(&mut self, x: &mut Vec<i32>, n: usize, order: usize) -> Result<(), String> {
        let method = self.r.bits(2)?;
        let po = self.r.bits(4)?;
        let part = n >> po;
        if method > 1 || part << po != n || part < order {
            return Err(BAD.into());
        }
        let width = 4 + method;
        for p in 0..1usize << po {
            let count = part - if p == 0 { order } else { 0 };
            let k = self.r.bits(width)?;
            if k == (1 << width) - 1 {
                let raw = self.r.bits(5)?;
                for _ in 0..count {
                    x.push(self.r.signed(raw)?);
                }
            } else {
                for _ in 0..count {
                    let q = self.r.unary()? as u64;
                    let u = (q << k | self.r.bits(k)? as u64) as u32;
                    x.push((u >> 1) as i32 ^ -((u & 1) as i32));
                }
            }
        }
        Ok(())
    }

    /// Next frame as a range of samples in `self.ch`, honouring seeks.
    fn next_range(&mut self) -> Result<Option<(u64, std::ops::Range<usize>)>, String> {
        loop {
            let Some(start) = self.frame()? else { return Ok(None) };
            let n = self.ch[0].len();
            let from = self.skip_to.saturating_sub(start).min(n as u64) as usize;
            if from < n {
                return Ok(Some((start + from as u64, from..n)));
            }
        }
    }
}

impl Decoder for FlacDecoder {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn duration(&self) -> f64 {
        self.total as f64 / self.rate as f64
    }
    fn seek(&mut self, secs: f64) -> Result<(), String> {
        self.seek_sample((secs.max(0.0) * self.rate as f64) as u64)
    }
    fn read(&mut self, out: &mut Vec<i16>) -> Result<Option<f64>, String> {
        let Some((at, range)) = self.next_range()? else { return Ok(None) };
        out.clear();
        let bps = self.bps;
        for i in range {
            for c in &self.ch {
                out.push(if bps >= 16 { c[i] >> (bps - 16) } else { c[i] << (16 - bps) } as i16);
            }
        }
        Ok(Some(at as f64 / self.rate as f64))
    }
}

/// Sample-exact and lossless: the kept part is packed again, bit for bit equal.
pub fn trim(src: &Path, dst: &Path, start: f64, end: f64) -> Result<(), String> {
    let mut d = FlacDecoder::open(src)?;
    let a = (start * d.rate as f64).round() as u64;
    let b = (end * d.rate as f64).round() as u64;
    let mut w = FlacWriter::with_format(dst, d.rate, d.channels, d.bps)?;
    d.seek_sample(a)?;
    while let Some((at, range)) = d.next_range()? {
        if at >= b {
            break;
        }
        let end = range.start + ((b - at).min(range.len() as u64) as usize);
        let ch = &d.ch;
        w.push((range.start..end).flat_map(|i| ch.iter().map(move |c| c[i])))?;
    }
    if w.total == 0 && w.pending[0].is_empty() {
        return Err("Nothing left to save after trimming.".into());
    }
    w.close()
}

/// Fills in the missing length after a crash and cuts off a half-written frame.
pub fn repair(path: &Path) -> Result<(), String> {
    let mut d = FlacDecoder::open(path)?;
    let mut end = d.audio_at;
    let mut total = 0;
    d.seek_sample(d.total.saturating_sub(BLOCK as u64 * 8))?;
    // Walk the last frames; the first one that fails to decode is the torn one.
    let mut at = d.r.f.stream_position().map_err(read_err)?;
    while let Some((pos, h)) = d.scan(at)? {
        d.r.seek(pos)?;
        if d.frame().is_err() {
            break;
        }
        let buffered = (d.r.buf.len() - d.r.at) as u64 + (d.r.n / 8) as u64;
        end = d.r.f.stream_position().map_err(read_err)? - buffered;
        total = h.start + h.size as u64;
        at = end;
    }
    let (rate, channels, bps) = (d.rate, d.channels, d.bps);
    drop(d);
    if total == 0 {
        return Err("The recording contains no audio.".into());
    }
    let mut f = OpenOptions::new().write(true).open(path).map_err(write_err)?;
    f.set_len(end).map_err(write_err)?;
    let packed = (rate as u64) << 44 | (channels as u64 - 1) << 41 | (bps as u64 - 1) << 36 | total;
    f.seek(SeekFrom::Start(STREAMINFO_AT + 10)).map_err(write_err)?;
    f.write_all(&packed.to_be_bytes()).map_err(write_err)?;
    f.sync_all().map_err(write_err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::formats::test_util::{decode_all, music, noise, TempDir};

    fn write(path: &Path, samples: &[i16]) {
        let mut w = Box::new(FlacWriter::create(path).unwrap());
        for c in samples.chunks(1234 * 2) {
            w.write(c).unwrap();
        }
        w.finish().unwrap();
    }

    #[test]
    fn every_kind_of_signal_survives_bit_for_bit() {
        let d = TempDir::new();
        let p = d.file("a.flac");
        let full: Vec<i16> = (0..20_000).map(|i| if i % 3 == 0 { i16::MAX } else { i16::MIN }).collect();
        for pcm in [music(100_000), noise(9_002), vec![0; 20_000], full, vec![5, -5], noise(8192)] {
            write(&p, &pcm);
            assert!(decode_all(&p) == pcm, "{} samples differ", pcm.len());
        }
        write(&p, &music(100_000));
        let size = std::fs::metadata(&p).unwrap().len();
        assert!(size < 400_000 * 8 / 10, "music should compress, got {size}");
    }

    #[test]
    fn trims_to_the_sample_and_seeks() {
        let d = TempDir::new();
        let pcm = music(480_000);
        write(&d.file("a.flac"), &pcm);
        trim(&d.file("a.flac"), &d.file("b.flac"), 3.21, 7.5).unwrap();
        assert!(decode_all(&d.file("b.flac")) == pcm[154_080 * 2..360_000 * 2]);
        assert!(trim(&d.file("a.flac"), &d.file("c.flac"), 50.0, 60.0).is_err());
        let mut dec = FlacDecoder::open(&d.file("a.flac")).unwrap();
        assert_eq!(dec.duration(), 10.0);
        let mut out = Vec::new();
        for t in [9.0, 0.5, 4.75] {
            dec.seek(t).unwrap();
            assert_eq!(dec.read(&mut out).unwrap(), Some(t));
            let a = (t * 48_000.0) as usize * 2;
            assert!(out[..] == pcm[a..a + out.len()]);
        }
    }

    #[test]
    fn repair_after_a_crash_keeps_every_whole_frame() {
        let d = TempDir::new();
        let p = d.file("a.flac");
        let pcm = music(200_000);
        write(&p, &pcm);
        let mut b = std::fs::read(&p).unwrap();
        b.truncate(b.len() - 9_000);
        b[21] &= 0xF0;
        b[22..26].fill(0);
        std::fs::write(&p, b).unwrap();
        repair(&p).unwrap();
        let got = decode_all(&p);
        assert!(got.len() > 150_000 && got.len() < pcm.len());
        assert!(got[..] == pcm[..got.len()]);
        assert_eq!(FlacDecoder::open(&p).unwrap().total as usize, got.len() / 2);
    }

    #[test]
    fn a_crash_costs_a_second_at_most_even_in_silence() {
        let d = TempDir::new();
        let p = d.file("a.flac");
        let mut w = FlacWriter::create(&p).unwrap();
        w.write(&vec![0; 3 * 96_000]).unwrap();
        let on_disk = std::fs::read(&p).unwrap();
        std::mem::forget(w); // the program vanishes
        let left = d.file("left.flac");
        std::fs::write(&left, on_disk).unwrap();
        repair(&left).unwrap();
        assert!(decode_all(&left).len() > 2 * 96_000 - 8192 * 2);
    }

    #[test]
    fn damaged_files_give_errors_not_crashes() {
        let d = TempDir::new();
        let p = d.file("a.flac");
        write(&p, &music(9000));
        let good = std::fs::read(&p).unwrap();
        for i in 0..1500 {
            let mut b = good.clone();
            let at = (i * 7919) % b.len();
            b[at] ^= 1 << (i % 8);
            b[(at * 31) % good.len()] ^= 0x55;
            std::fs::write(&p, &b).unwrap();
            if let Ok(mut dec) = FlacDecoder::open(&p) {
                while let Ok(Some(_)) = dec.read(&mut Vec::new()) {}
            }
        }
    }

    #[test]
    fn frame_numbers_match_the_utf8_scheme() {
        for (v, want) in [(0x7F, vec![0x7F]), (0x80, vec![0xC2, 0x80]), (0x7FF, vec![0xDF, 0xBF]), (0x800, vec![0xE0, 0xA0, 0x80]), (0x10000, vec![0xF0, 0x90, 0x80, 0x80])] {
            let mut out = Vec::new();
            put_utf8(&mut out, v);
            assert_eq!(out, want);
        }
    }
}
