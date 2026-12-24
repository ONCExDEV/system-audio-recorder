//! Turns any device or file sample format into 16-bit, and any device
//! layout into 48 kHz stereo.

use super::SAMPLE_RATE;

#[derive(Clone, Copy, PartialEq, Debug)]
pub enum SampleKind {
    U8,
    I16,
    I24,
    I32,
    F32,
}

impl SampleKind {
    /// From a WAVE format tag (1 = PCM, 3 = float) and bit depth.
    pub fn from_wave(tag: u16, bits: u16) -> Option<SampleKind> {
        Some(match (tag, bits) {
            (1, 8) => SampleKind::U8,
            (1, 16) => SampleKind::I16,
            (1, 24) => SampleKind::I24,
            (1, 32) => SampleKind::I32,
            (3, 32) => SampleKind::F32,
            _ => return None,
        })
    }

    pub fn bytes(self) -> usize {
        match self {
            SampleKind::U8 => 1,
            SampleKind::I16 => 2,
            SampleKind::I24 => 3,
            SampleKind::I32 | SampleKind::F32 => 4,
        }
    }

    fn float(self, b: &[u8]) -> f32 {
        match self {
            SampleKind::U8 => (b[0] as f32 - 128.0) / 128.0,
            SampleKind::I16 => i16::from_le_bytes([b[0], b[1]]) as f32 / 32768.0,
            SampleKind::I24 => (i32::from_le_bytes([0, b[0], b[1], b[2]]) >> 8) as f32 / 8_388_608.0,
            SampleKind::I32 => i32::from_le_bytes([b[0], b[1], b[2], b[3]]) as f32 / 2_147_483_648.0,
            SampleKind::F32 => f32::from_le_bytes([b[0], b[1], b[2], b[3]]),
        }
    }

    pub fn to_i16(self, raw: &[u8], out: &mut Vec<i16>) {
        match self {
            SampleKind::I16 => out.extend(raw.chunks_exact(2).map(|b| i16::from_le_bytes([b[0], b[1]]))),
            _ => out.extend(raw.chunks_exact(self.bytes()).map(|b| to_i16(self.float(b)))),
        }
    }
}

#[inline]
pub fn to_i16(v: f32) -> i16 {
    // `as` clamps, and turns NaN into silence.
    (v * 32768.0).round() as i16
}

/// Converts device audio to 48 kHz stereo: folds surround down and resamples.
pub struct Converter {
    kind: SampleKind,
    channels: usize,
    step: f64,
    pos: f64,
    prev: [f32; 2],
}

impl Converter {
    pub fn new(kind: SampleKind, channels: usize, rate: u32) -> Converter {
        Converter { kind, channels: channels.max(1), step: rate.max(1) as f64 / SAMPLE_RATE as f64, pos: 0.0, prev: [0.0; 2] }
    }

    #[cfg_attr(target_os = "linux", allow(dead_code))]
    pub fn push_silence(&mut self, frames: usize, out: &mut Vec<i16>) {
        for _ in 0..frames {
            self.frame([0.0; 2], out);
        }
    }

    pub fn push(&mut self, raw: &[u8], out: &mut Vec<i16>) {
        let n = self.kind.bytes();
        for f in raw.chunks_exact(n * self.channels) {
            let s = |i: usize| self.kind.float(&f[i * n..]);
            let lr = match self.channels {
                1 => [s(0); 2],
                2 => [s(0), s(1)],
                ch => {
                    // Usual order: FL FR FC LFE, then left/right pairs.
                    const K: f32 = std::f32::consts::FRAC_1_SQRT_2;
                    // Four channels are front + back pairs, without a centre.
                    let (centre, pairs) = if ch == 4 { (0.0, 2) } else { (s(2) * K, 4) };
                    let (mut l, mut r) = (s(0) + centre, s(1) + centre);
                    let mut i = pairs;
                    while i + 1 < ch.min(8) {
                        l += s(i) * K;
                        r += s(i + 1) * K;
                        i += 2;
                    }
                    [l, r]
                }
            };
            self.frame(lr, out);
        }
    }

    #[inline]
    fn frame(&mut self, cur: [f32; 2], out: &mut Vec<i16>) {
        if self.step == 1.0 {
            out.extend([to_i16(cur[0]), to_i16(cur[1])]);
            return;
        }
        // Emit the output samples that fall between `prev` and `cur`.
        while self.pos < 1.0 {
            let t = self.pos as f32;
            for (a, b) in self.prev.iter().zip(cur) {
                out.push(to_i16(a + (b - a) * t));
            }
            self.pos += self.step;
        }
        self.pos -= 1.0;
        self.prev = cur;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sample_formats_agree() {
        let half = [(SampleKind::U8, vec![192]), (SampleKind::I16, vec![0, 0x40]), (SampleKind::I24, vec![0, 0, 0x40]), (SampleKind::I32, vec![0, 0, 0, 0x40]), (SampleKind::F32, 0.5f32.to_le_bytes().to_vec())];
        for (k, raw) in half {
            let mut out = Vec::new();
            k.to_i16(&raw, &mut out);
            assert_eq!(out, [16384], "{k:?}");
        }
        assert_eq!((to_i16(2.0), to_i16(-2.0), to_i16(f32::NAN)), (32767, -32768, 0));
    }

    #[test]
    fn float_round_trip_is_lossless() {
        for v in [i16::MIN, -12345, -1, 0, 1, 777, i16::MAX] {
            assert_eq!(to_i16(v as f32 / 32768.0), v);
        }
    }

    #[test]
    fn resampling_keeps_the_length_and_mono_fills_both_sides() {
        let mut c = Converter::new(SampleKind::I16, 1, 44_100);
        let raw: Vec<u8> = std::iter::repeat_n(1000i16.to_le_bytes(), 44_100).flatten().collect();
        let mut out = Vec::new();
        raw.chunks(882).for_each(|b| c.push(b, &mut out));
        assert!((out.len() as i64 / 2 - 48_000).abs() <= 1);
        assert_eq!(out[out.len() - 2..], [1000, 1000]);
    }

    #[test]
    fn surround_is_folded_down() {
        let mut c = Converter::new(SampleKind::F32, 6, SAMPLE_RATE);
        let raw: Vec<u8> = [0.1f32, 0.2, 0.0, 0.9, 0.1, 0.0].iter().flat_map(|v| v.to_le_bytes()).collect();
        let mut out = Vec::new();
        c.push(&raw, &mut out);
        assert_eq!(out, [to_i16(0.1 + 0.1 * std::f32::consts::FRAC_1_SQRT_2), to_i16(0.2)]);
    }
}
