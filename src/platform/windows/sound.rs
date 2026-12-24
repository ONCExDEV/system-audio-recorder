//! Sound through WASAPI.
//!
//! Recording uses loopback: it taps the *output* of the default playback
//! device (exactly what you hear), never a microphone. A silent playback
//! stream keeps the audio engine running, because Windows sends no loopback
//! data at all while nothing plays and those gaps would be lost.

use windows::core::GUID;
use windows::Win32::Media::Audio::*;
use windows::Win32::System::Com::*;

use crate::audio::convert::{Converter, SampleKind};
use crate::audio::{Output, Source, SAMPLE_RATE};

const EXTENSIBLE: u16 = 0xFFFE;
const SUBTYPE_FLOAT: GUID = GUID::from_u128(0x00000003_0000_0010_8000_00aa00389b71);
const AUTOCONVERTPCM: u32 = 0x8000_0000;
const SRC_DEFAULT_QUALITY: u32 = 0x0800_0000;
const BUFFER_SILENT: u32 = 0x2;
const HNS_PER_SEC: i64 = 10_000_000;

/// COM for the calling thread; harmless when already done.
fn com() {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_MULTITHREADED);
    }
}

fn enumerator() -> windows::core::Result<IMMDeviceEnumerator> {
    unsafe { CoCreateInstance(&MMDeviceEnumerator, None, CLSCTX_ALL) }
}

fn default_device_id() -> Option<String> {
    unsafe {
        let dev = enumerator().ok()?.GetDefaultAudioEndpoint(eRender, eConsole).ok()?;
        device_id(&dev)
    }
}

unsafe fn device_id(dev: &IMMDevice) -> Option<String> {
    let p = dev.GetId().ok()?;
    let s = p.to_string().ok();
    CoTaskMemFree(Some(p.0 as _));
    s
}

pub struct Loopback {
    id: String,
    client: IAudioClient,
    capture: IAudioCaptureClient,
    conv: Converter,
    /// Bytes per frame.
    align: usize,
    // Silent playback stream that keeps loopback packets flowing.
    keepalive: Option<(IAudioClient, IAudioRenderClient, u32)>,
}

impl Loopback {
    pub fn open() -> Result<Loopback, String> {
        com();
        unsafe { Self::open_inner() }.map_err(|e| e.message().to_string())
    }

    unsafe fn open_inner() -> windows::core::Result<Loopback> {
        let dev = enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let id = device_id(&dev).unwrap_or_default();
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;

        // Preferred: let Windows convert to 48 kHz stereo float for us.
        let want = float_stereo_48k();
        let buffer = 2 * HNS_PER_SEC;
        let (conv, align) = match client.Initialize(
            AUDCLNT_SHAREMODE_SHARED,
            AUDCLNT_STREAMFLAGS_LOOPBACK | AUTOCONVERTPCM | SRC_DEFAULT_QUALITY,
            buffer,
            0,
            &want.Format,
            None,
        ) {
            Ok(()) => (Converter::new(SampleKind::F32, 2, SAMPLE_RATE), 8),
            Err(_) => {
                // Fallback: use the device's own mix format and convert here.
                let mix = client.GetMixFormat()?;
                let conv = converter(&*mix);
                let r = client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUDCLNT_STREAMFLAGS_LOOPBACK, buffer, 0, mix, None);
                CoTaskMemFree(Some(mix as _));
                r?;
                conv.ok_or_else(|| windows::core::Error::new(windows::core::HRESULT(0x88890008u32 as i32), "Unsupported audio format"))?
            }
        };
        let capture: IAudioCaptureClient = client.GetService()?;

        let keepalive = Self::start_keepalive(&dev).ok();
        client.Start()?;

        Ok(Loopback { id, client, capture, conv, align, keepalive })
    }

    unsafe fn start_keepalive(dev: &IMMDevice) -> windows::core::Result<(IAudioClient, IAudioRenderClient, u32)> {
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let mix = client.GetMixFormat()?;
        let r = client.Initialize(AUDCLNT_SHAREMODE_SHARED, 0, HNS_PER_SEC / 5, 0, mix, None);
        CoTaskMemFree(Some(mix as _));
        r?;
        let size = client.GetBufferSize()?;
        let render: IAudioRenderClient = client.GetService()?;
        render.GetBuffer(size)?;
        render.ReleaseBuffer(size, BUFFER_SILENT)?;
        client.Start()?;
        Ok((client, render, size))
    }

    unsafe fn drain_inner(&mut self, out: &mut Vec<i16>) -> windows::core::Result<()> {
        {
            if let Some((client, render, size)) = &self.keepalive {
                if let Ok(pad) = client.GetCurrentPadding() {
                    let free = size - pad;
                    if free > 0 && render.GetBuffer(free).is_ok() {
                        let _ = render.ReleaseBuffer(free, BUFFER_SILENT);
                    }
                }
            }
            loop {
                if self.capture.GetNextPacketSize()? == 0 {
                    return Ok(());
                }
                let mut data = std::ptr::null_mut();
                let mut n = 0u32;
                let mut flags = 0u32;
                self.capture.GetBuffer(&mut data, &mut n, &mut flags, None, None)?;
                if flags & BUFFER_SILENT != 0 || data.is_null() {
                    self.conv.push_silence(n as usize, out);
                } else {
                    self.conv.push(std::slice::from_raw_parts(data, n as usize * self.align), out);
                }
                self.capture.ReleaseBuffer(n)?;
            }
        }
    }
}

impl Source for Loopback {
    fn drain(&mut self, out: &mut Vec<i16>) -> Result<(), String> {
        unsafe { self.drain_inner(out) }.map_err(|e| e.message())
    }
    fn device_changed(&mut self) -> bool {
        default_device_id().is_some_and(|id| id != self.id)
    }
}

impl Drop for Loopback {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
            if let Some((c, _, _)) = &self.keepalive {
                let _ = c.Stop();
            }
        }
    }
}

fn float_stereo_48k() -> WAVEFORMATEXTENSIBLE {
    let mut w: WAVEFORMATEXTENSIBLE = unsafe { std::mem::zeroed() };
    w.Format.wFormatTag = EXTENSIBLE;
    w.Format.nChannels = 2;
    w.Format.nSamplesPerSec = SAMPLE_RATE;
    w.Format.wBitsPerSample = 32;
    w.Format.nBlockAlign = 8;
    w.Format.nAvgBytesPerSec = SAMPLE_RATE * 8;
    w.Format.cbSize = 22;
    w.Samples.wValidBitsPerSample = 32;
    w.dwChannelMask = 0x3; // front left | front right
    w.SubFormat = SUBTYPE_FLOAT;
    w
}

/// Converter and bytes per frame for the device's own format.
unsafe fn converter(f: *const WAVEFORMATEX) -> Option<(Converter, usize)> {
    let w = std::ptr::read_unaligned(f);
    let mut tag = w.wFormatTag;
    if tag == EXTENSIBLE {
        // The sub-format GUID starts with the plain format tag.
        tag = std::ptr::read_unaligned(f as *const WAVEFORMATEXTENSIBLE).SubFormat.data1 as u16;
    }
    let kind = SampleKind::from_wave(tag, w.wBitsPerSample)?;
    let ch = w.nChannels as usize;
    Some((Converter::new(kind, ch, w.nSamplesPerSec), kind.bytes() * ch.max(1)))
}

// ------------------------------------------------------------ playback ----

pub struct Speaker {
    client: IAudioClient,
    render: IAudioRenderClient,
    size: u32,
    channels: usize,
    started: bool,
}

impl Speaker {
    pub fn open(rate: u32, channels: usize) -> Result<Speaker, String> {
        com();
        unsafe { Self::open_inner(rate, channels) }.map_err(|e| e.message())
    }

    unsafe fn open_inner(rate: u32, channels: usize) -> windows::core::Result<Speaker> {
        let dev = enumerator()?.GetDefaultAudioEndpoint(eRender, eConsole)?;
        let client: IAudioClient = dev.Activate(CLSCTX_ALL, None)?;
        let align = channels as u16 * 2;
        let fmt = WAVEFORMATEX { wFormatTag: 1, nChannels: channels as u16, nSamplesPerSec: rate, nAvgBytesPerSec: rate * align as u32, nBlockAlign: align, wBitsPerSample: 16, cbSize: 0 };
        client.Initialize(AUDCLNT_SHAREMODE_SHARED, AUTOCONVERTPCM | SRC_DEFAULT_QUALITY, HNS_PER_SEC / 5, 0, &fmt, None)?;
        let size = client.GetBufferSize()?;
        let render = client.GetService()?;
        Ok(Speaker { client, render, size, channels, started: false })
    }

    unsafe fn write_inner(&mut self, mut s: &[i16]) -> windows::core::Result<()> {
        while !s.is_empty() {
            let free = self.size - self.client.GetCurrentPadding()?;
            let n = free.min((s.len() / self.channels) as u32);
            if n > 0 {
                let len = n as usize * self.channels;
                let p = self.render.GetBuffer(n)? as *mut i16;
                std::ptr::copy_nonoverlapping(s.as_ptr(), p, len);
                self.render.ReleaseBuffer(n, 0)?;
                s = &s[len..];
            }
            if !self.started {
                self.client.Start()?;
                self.started = true;
            }
            if !s.is_empty() {
                std::thread::sleep(std::time::Duration::from_millis(10));
            }
        }
        Ok(())
    }
}

impl Output for Speaker {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        unsafe { self.write_inner(samples) }.map_err(|e| e.message())
    }
    fn queued(&mut self) -> u64 {
        unsafe { self.client.GetCurrentPadding() }.unwrap_or(0) as u64
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        unsafe {
            let _ = self.client.Stop();
        }
    }
}
