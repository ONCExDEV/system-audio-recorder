//! MP3 and AAC through Media Foundation, which ships with Windows.

use std::path::Path;

use windows::core::{GUID, HSTRING};
use windows::Win32::Media::MediaFoundation::*;
use windows::Win32::System::Com::StructuredStorage::PROPVARIANT;
use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
use windows::Win32::System::Variant::VT_I8;

use crate::audio::{CHANNELS, SAMPLE_RATE};
use crate::formats::{Decoder, Encoder, Format};

const BLOCK_ALIGN: u32 = CHANNELS as u32 * 2;

/// Keeps COM and Media Foundation loaded on this thread.
struct MfSession;

impl MfSession {
    fn start() -> MfSession {
        unsafe {
            let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
            let _ = MFStartup(MF_VERSION, MFSTARTUP_LITE);
        }
        MfSession
    }
}

impl Drop for MfSession {
    fn drop(&mut self) {
        unsafe {
            let _ = MFShutdown();
            CoUninitialize();
        }
    }
}

// ------------------------------------------------------------- encoder ----

// Fields drop in order: the session has to go last.
pub struct MfEncoder {
    writer: IMFSinkWriter,
    stream: u32,
    pending: Vec<i16>,
    frames_done: u64,
    name: &'static str,
    _session: MfSession,
}

const CHUNK_FRAMES: usize = (SAMPLE_RATE / 10) as usize; // 100 ms per sample

impl MfEncoder {
    pub fn create(path: &Path, format: Format, kbps: u32) -> Result<Self, String> {
        let name = if format == Format::M4a { "M4A" } else { "MP3" };
        unsafe { Self::create_inner(path, format, kbps, name) }.map_err(|e| format!("{name} encoder error: {}", e.message()))
    }

    unsafe fn create_inner(path: &Path, format: Format, kbps: u32, name: &'static str) -> windows::core::Result<Self> {
        let container = if format == Format::M4a { MFTranscodeContainerType_ADTS } else { MFTranscodeContainerType_MP3 };
        Self::create_with(path, format, kbps, name, container)
    }

    unsafe fn create_with(path: &Path, format: Format, kbps: u32, name: &'static str, container: GUID) -> windows::core::Result<Self> {
        let session = MfSession::start();
        let mut attrs: Option<IMFAttributes> = None;
        MFCreateAttributes(&mut attrs, 1)?;
        let attrs = attrs.unwrap();
        attrs.SetGUID(&MF_TRANSCODE_CONTAINERTYPE, &container)?;

        let url = HSTRING::from(path.as_os_str());
        let writer = MFCreateSinkWriterFromURL(&url, None, &attrs)?;

        let out = MFCreateMediaType()?;
        out.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        out.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        out.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        out.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, kbps * 1000 / 8)?;
        if format == Format::M4a {
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_AAC)?;
            out.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        } else {
            out.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_MP3)?;
        }
        let stream = writer.AddStream(&out)?;

        let inp = MFCreateMediaType()?;
        inp.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        inp.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        inp.SetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND, SAMPLE_RATE)?;
        inp.SetUINT32(&MF_MT_AUDIO_NUM_CHANNELS, CHANNELS as u32)?;
        inp.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        inp.SetUINT32(&MF_MT_AUDIO_BLOCK_ALIGNMENT, BLOCK_ALIGN)?;
        inp.SetUINT32(&MF_MT_AUDIO_AVG_BYTES_PER_SECOND, SAMPLE_RATE * BLOCK_ALIGN)?;
        writer.SetInputMediaType(stream, &inp, None)?;
        writer.BeginWriting()?;

        Ok(MfEncoder {
            writer,
            stream,
            pending: Vec::with_capacity(CHUNK_FRAMES * 4),
            frames_done: 0,
            name,
            _session: session,
        })
    }

    fn flush(&mut self) -> Result<(), String> {
        if self.pending.is_empty() {
            return Ok(());
        }
        let name = self.name;
        unsafe { self.flush_inner() }.map_err(|e| format!("{name} encoder error: {}", e.message()))?;
        self.pending.clear();
        Ok(())
    }

    unsafe fn flush_inner(&mut self) -> windows::core::Result<()> {
        let len = (self.pending.len() * 2) as u32;
        let frames = (self.pending.len() / CHANNELS) as u64;
        let buf = MFCreateMemoryBuffer(len)?;
        let mut ptr = std::ptr::null_mut();
        buf.Lock(&mut ptr, None, None)?;
        std::ptr::copy_nonoverlapping(self.pending.as_ptr() as *const u8, ptr, len as usize);
        buf.Unlock()?;
        buf.SetCurrentLength(len)?;

        let sample = MFCreateSample()?;
        sample.AddBuffer(&buf)?;
        let to_hns = |f: u64| (f * 10_000_000 / SAMPLE_RATE as u64) as i64;
        sample.SetSampleTime(to_hns(self.frames_done))?;
        sample.SetSampleDuration(to_hns(self.frames_done + frames) - to_hns(self.frames_done))?;
        self.writer.WriteSample(self.stream, &sample)?;
        self.frames_done += frames;
        Ok(())
    }
}

impl Encoder for MfEncoder {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        self.pending.extend_from_slice(samples);
        if self.pending.len() >= CHUNK_FRAMES * CHANNELS {
            self.flush()?;
        }
        Ok(())
    }

    fn finish(mut self: Box<Self>) -> Result<(), String> {
        let r = self.flush();
        let name = self.name;
        let fin = unsafe { self.writer.Finalize() };
        r?;
        fin.map_err(|e| format!("Could not finalize {name}: {}", e.message()))
    }
}

// ------------------------------------------------------------- decoder ----

const AUDIO: u32 = MF_SOURCE_READER_FIRST_AUDIO_STREAM.0 as u32;

pub struct MfDecoder {
    reader: IMFSourceReader,
    rate: u32,
    channels: usize,
    duration: f64,
    _session: MfSession,
}

fn readable(e: windows::core::Error) -> String {
    format!("Could not read this file: {}", e.message())
}

impl MfDecoder {
    pub fn open(path: &Path) -> Result<MfDecoder, String> {
        unsafe { Self::open_inner(path) }.map_err(readable)
    }

    unsafe fn open_inner(path: &Path) -> windows::core::Result<MfDecoder> {
        let session = MfSession::start();
        let reader = MFCreateSourceReaderFromURL(&HSTRING::from(path.as_os_str()), None)?;
        reader.SetStreamSelection(MF_SOURCE_READER_ALL_STREAMS.0 as u32, false)?;
        reader.SetStreamSelection(AUDIO, true)?;
        let mt = MFCreateMediaType()?;
        mt.SetGUID(&MF_MT_MAJOR_TYPE, &MFMediaType_Audio)?;
        mt.SetGUID(&MF_MT_SUBTYPE, &MFAudioFormat_PCM)?;
        mt.SetUINT32(&MF_MT_AUDIO_BITS_PER_SAMPLE, 16)?;
        reader.SetCurrentMediaType(AUDIO, None, &mt)?;
        let cur = reader.GetCurrentMediaType(AUDIO)?;
        let rate = cur.GetUINT32(&MF_MT_AUDIO_SAMPLES_PER_SECOND)?.max(1);
        let channels = cur.GetUINT32(&MF_MT_AUDIO_NUM_CHANNELS)?.max(1) as usize;
        let duration = reader
            .GetPresentationAttribute(MF_SOURCE_READER_MEDIASOURCE.0 as u32, &MF_PD_DURATION)
            .map_or(0.0, |v| v.Anonymous.Anonymous.Anonymous.uhVal as f64 / 1e7);
        Ok(MfDecoder { reader, rate, channels, duration, _session: session })
    }

    unsafe fn read_inner(&mut self, out: &mut Vec<i16>) -> windows::core::Result<Option<f64>> {
        let (mut flags, mut ts, mut sample) = (0u32, 0i64, None);
        self.reader.ReadSample(AUDIO, 0, None, Some(&mut flags), Some(&mut ts), Some(&mut sample))?;
        if flags & MF_SOURCE_READERF_ENDOFSTREAM.0 as u32 != 0 {
            return Ok(None);
        }
        out.clear();
        if let Some(s) = sample {
            let buf = s.ConvertToContiguousBuffer()?;
            let mut p = std::ptr::null_mut();
            let mut len = 0u32;
            buf.Lock(&mut p, None, Some(&mut len))?;
            out.extend_from_slice(std::slice::from_raw_parts(p as *const i16, len as usize / 2));
            buf.Unlock()?;
        }
        Ok(Some(ts as f64 / 1e7))
    }
}

impl Decoder for MfDecoder {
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
        unsafe {
            let mut v = PROPVARIANT::default();
            (*v.Anonymous.Anonymous).vt = VT_I8;
            (*v.Anonymous.Anonymous).Anonymous.hVal = (secs.max(0.0) * 1e7) as i64;
            self.reader.SetCurrentPosition(&GUID::zeroed(), &v).map_err(readable)
        }
    }
    fn read(&mut self, out: &mut Vec<i16>) -> Result<Option<f64>, String> {
        unsafe { self.read_inner(out) }.map_err(readable)
    }
}
