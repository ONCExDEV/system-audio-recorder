//! AAC encoding and MP3/M4A decoding with the codecs in macOS.

use std::ffi::c_void;
use std::path::Path;
use std::ptr::NonNull;

use objc2_audio_toolbox::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::CFURL;

use super::sound::pcm;
use crate::audio::{CHANNELS, SAMPLE_RATE};
use crate::formats::{Decoder, Encoder};

/// An open file; closed when dropped.
struct File(ExtAudioFileRef);

impl Drop for File {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe { ExtAudioFileDispose(self.0) };
        }
    }
}

impl File {
    fn get<T>(&self, what: ExtAudioFilePropertyID, value: &mut T) -> i32 {
        let mut size = std::mem::size_of::<T>() as u32;
        unsafe { ExtAudioFileGetProperty(self.0, what, NonNull::from(&mut size), NonNull::from(value).cast()) }
    }
    fn set<T>(&self, what: ExtAudioFilePropertyID, value: &mut T) -> i32 {
        unsafe { ExtAudioFileSetProperty(self.0, what, std::mem::size_of::<T>() as u32, NonNull::from(value).cast()) }
    }
}

fn check(what: &str, status: i32) -> Result<(), String> {
    if status == 0 { Ok(()) } else { Err(format!("{what} (error {status}).")) }
}

fn list(samples: *mut i16, len: usize, channels: usize) -> AudioBufferList {
    AudioBufferList { mNumberBuffers: 1, mBuffers: [AudioBuffer { mNumberChannels: channels as u32, mDataByteSize: len as u32 * 2, mData: samples as *mut c_void }] }
}

// ------------------------------------------------------------- encoder ----

/// Writes a raw AAC stream, which stays readable after a crash.
pub struct AacWriter(File);

impl AacWriter {
    pub fn create(path: &Path, kbps: u32) -> Result<AacWriter, String> {
        const FAILED: &str = "The AAC encoder could not start";
        let url = CFURL::from_file_path(path).ok_or("Could not create the file.")?;
        let mut aac: AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
        aac.mSampleRate = SAMPLE_RATE as f64;
        aac.mFormatID = kAudioFormatMPEG4AAC;
        aac.mFramesPerPacket = 1024;
        aac.mChannelsPerFrame = CHANNELS as u32;
        let mut f = File(std::ptr::null_mut());
        // 1: replace an existing file.
        check("Could not create the file", unsafe { ExtAudioFileCreateWithURL(&url, kAudioFileAAC_ADTSType, NonNull::from(&mut aac), std::ptr::null(), 1, NonNull::from(&mut f.0)) })?;
        check(FAILED, f.set(kExtAudioFileProperty_ClientDataFormat, &mut pcm(SAMPLE_RATE as f64, CHANNELS as u32)))?;
        let mut conv: AudioConverterRef = std::ptr::null_mut();
        check(FAILED, f.get(kExtAudioFileProperty_AudioConverter, &mut conv))?;
        if !conv.is_null() {
            let mut rate = kbps * 1000;
            check(FAILED, unsafe { AudioConverterSetProperty(conv, kAudioConverterEncodeBitRate, 4, NonNull::from(&mut rate).cast()) })?;
            // Tells the file that its converter changed.
            f.set(kExtAudioFileProperty_ConverterConfig, &mut std::ptr::null::<c_void>());
        }
        Ok(AacWriter(f))
    }
}

impl Encoder for AacWriter {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let mut l = list(samples.as_ptr() as *mut i16, samples.len(), CHANNELS);
        check("Writing to the file failed. Is the disk full?", unsafe { ExtAudioFileWrite(self.0 .0, (samples.len() / CHANNELS) as u32, NonNull::from(&mut l)) })
    }
    fn finish(self: Box<Self>) -> Result<(), String> {
        let mut f = self.0;
        let raw = std::mem::replace(&mut f.0, std::ptr::null_mut());
        check("Completing the file failed. Is the disk full?", unsafe { ExtAudioFileDispose(raw) })
    }
}

// ------------------------------------------------------------- decoder ----

const BLOCK: usize = 4096;

pub struct FileDecoder {
    file: File,
    rate: f64,
    channels: usize,
    frames: i64,
}

impl FileDecoder {
    pub fn open(path: &Path) -> Result<FileDecoder, String> {
        const FAILED: &str = "Could not read this file";
        let url = CFURL::from_file_path(path).ok_or("Could not open this file.")?;
        let mut f = File(std::ptr::null_mut());
        check(FAILED, unsafe { ExtAudioFileOpenURL(&url, NonNull::from(&mut f.0)) })?;
        let mut format: AudioStreamBasicDescription = unsafe { std::mem::zeroed() };
        check(FAILED, f.get(kExtAudioFileProperty_FileDataFormat, &mut format))?;
        let (rate, channels) = (format.mSampleRate, format.mChannelsPerFrame as usize);
        if rate < 1.0 || channels == 0 {
            return Err("This file has no audio.".into());
        }
        check(FAILED, f.set(kExtAudioFileProperty_ClientDataFormat, &mut pcm(rate, channels as u32)))?;
        let mut frames = 0i64;
        check(FAILED, f.get(kExtAudioFileProperty_FileLengthFrames, &mut frames))?;
        Ok(FileDecoder { file: f, rate, channels, frames })
    }
}

impl Decoder for FileDecoder {
    fn rate(&self) -> u32 {
        self.rate as u32
    }
    fn channels(&self) -> usize {
        self.channels
    }
    fn duration(&self) -> f64 {
        self.frames as f64 / self.rate
    }
    fn seek(&mut self, secs: f64) -> Result<(), String> {
        let to = ((secs.max(0.0) * self.rate) as i64).min(self.frames);
        check("Could not read this file", unsafe { ExtAudioFileSeek(self.file.0, to) })
    }
    fn read(&mut self, out: &mut Vec<i16>) -> Result<Option<f64>, String> {
        out.resize(BLOCK * self.channels, 0);
        let mut at = 0i64;
        let mut n = BLOCK as u32;
        unsafe {
            check("Could not read this file", ExtAudioFileTell(self.file.0, NonNull::from(&mut at)))?;
            let mut l = list(out.as_mut_ptr(), out.len(), self.channels);
            check("Could not read this file", ExtAudioFileRead(self.file.0, NonNull::from(&mut n), NonNull::from(&mut l)))?;
        }
        out.truncate(n as usize * self.channels);
        Ok((n > 0).then_some(at as f64 / self.rate))
    }
}
