//! Loudness for the live waveform: one value (0..1) per 40 ms.

use super::{CHANNELS, SAMPLE_RATE};

const BLOCK: u32 = SAMPLE_RATE / 25 * CHANNELS as u32;

#[derive(Default)]
pub struct Meter {
    sum: u64,
    count: u32,
}

impl Meter {
    pub fn feed(&mut self, samples: &[i16], mut level: impl FnMut(f32)) {
        for &v in samples {
            self.sum += (v as i32 * v as i32) as u64;
            self.count += 1;
            if self.count == BLOCK {
                let rms = (self.sum as f64 / BLOCK as f64).sqrt() / 32768.0;
                let db = 20.0 * rms.max(1e-6).log10();
                // -50 dB is the bottom of the display, -6 dB the top.
                level(((db + 50.0) / 44.0).clamp(0.0, 1.0) as f32);
                *self = Meter::default();
            }
        }
    }
}

#[test]
fn silence_is_zero_and_loud_is_full() {
    let mut got = Vec::new();
    let mut m = Meter::default();
    m.feed(&vec![0; BLOCK as usize], |l| got.push(l));
    m.feed(&vec![i16::MIN; BLOCK as usize * 2 + 10], |l| got.push(l));
    assert_eq!(got, [0.0, 1.0, 1.0]);
}
