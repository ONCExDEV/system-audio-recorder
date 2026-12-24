//! Reading MP3 and M4A (Windows and macOS have their own decoders).

use std::fs::File;
use std::path::Path;

use symphonia::core::audio::{SampleBuffer, SignalSpec};
use symphonia::core::codecs::{CodecParameters, Decoder as Codec, DecoderOptions, CODEC_TYPE_NULL};
use symphonia::core::errors::Error;
use symphonia::core::formats::{FormatOptions, FormatReader, SeekMode, SeekTo};
use symphonia::core::io::MediaSourceStream;
use symphonia::core::meta::MetadataOptions;
use symphonia::core::probe::Hint;
use symphonia::core::units::Time;

use crate::formats::Decoder;

pub struct FileDecoder {
    format: Box<dyn FormatReader>,
    codec: Box<dyn Codec>,
    track: u32,
    params: CodecParameters,
    rate: u32,
    channels: usize,
    duration: f64,
    /// Decoded while opening, to learn the real format.
    first: Option<(f64, Vec<i16>)>,
    /// Moved to or past the end.
    ended: bool,
}

fn readable(e: Error) -> String {
    format!("Could not read this file: {e}")
}

impl FileDecoder {
    pub fn open(path: &Path) -> Result<FileDecoder, String> {
        let file = File::open(path).map_err(|e| format!("Could not open this file: {e}"))?;
        let mut hint = Hint::new();
        if let Some(e) = path.extension().and_then(|e| e.to_str()) {
            hint.with_extension(e);
        }
        let stream = MediaSourceStream::new(Box::new(file), Default::default());
        let probed = symphonia::default::get_probe().format(&hint, stream, &FormatOptions::default(), &MetadataOptions::default()).map_err(readable)?;
        let format = probed.format;
        let track = format.tracks().iter().find(|t| t.codec_params.codec != CODEC_TYPE_NULL).ok_or("This file has no audio.")?;
        let (track, params) = (track.id, track.codec_params.clone());
        let codec = symphonia::default::get_codecs().make(&params, &DecoderOptions::default()).map_err(readable)?;
        let mut d = FileDecoder { format, codec, track, params, rate: 0, channels: 0, duration: 0.0, first: None, ended: false };
        let mut out = Vec::new();
        let (at, spec) = d.next(&mut out)?.ok_or("This file has no audio.")?;
        d.rate = spec.rate;
        d.channels = spec.channels.count();
        d.duration = crate::formats::seconds(path).or_else(|| d.params.n_frames.map(|n| n as f64 / spec.rate as f64)).unwrap_or(0.0);
        d.first = Some((at, out));
        Ok(d)
    }

    fn next(&mut self, out: &mut Vec<i16>) -> Result<Option<(f64, SignalSpec)>, String> {
        loop {
            let packet = match self.format.next_packet() {
                Ok(p) => p,
                Err(Error::IoError(e)) if e.kind() == std::io::ErrorKind::UnexpectedEof => return Ok(None),
                Err(e) => return Err(readable(e)),
            };
            if packet.track_id() != self.track {
                continue;
            }
            match self.codec.decode(&packet) {
                Ok(audio) => {
                    let spec = *audio.spec();
                    let mut b = SampleBuffer::<i16>::new(audio.capacity() as u64, spec);
                    b.copy_interleaved_ref(audio);
                    out.clear();
                    out.extend_from_slice(b.samples());
                    let at = self.params.time_base.map_or(packet.ts() as f64 / spec.rate as f64, |tb| {
                        let t = tb.calc_time(packet.ts());
                        t.seconds as f64 + t.frac
                    });
                    return Ok(Some((at, spec)));
                }
                // One damaged frame is no reason to stop.
                Err(Error::DecodeError(_)) => continue,
                Err(e) => return Err(readable(e)),
            }
        }
    }
}

impl Decoder for FileDecoder {
    fn rate(&self) -> u32 {
        self.rate
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn duration(&self) -> f64 {
        self.duration
    }
    fn seek(&mut self, secs: f64) -> Result<(), String> {
        self.first = None;
        let time = Time::from(secs.max(0.0));
        let r = self.format.seek(SeekMode::Accurate, SeekTo::Time { time, track_id: Some(self.track) });
        self.codec.reset();
        self.ended = r.is_err() && secs > self.duration - 0.2;
        if self.ended { Ok(()) } else { r.map(|_| ()).map_err(readable) }
    }
    fn read(&mut self, out: &mut Vec<i16>) -> Result<Option<f64>, String> {
        if let Some((at, b)) = self.first.take() {
            *out = b;
            return Ok(Some(at));
        }
        if self.ended {
            return Ok(None);
        }
        Ok(self.next(out)?.map(|n| n.0))
    }
}
