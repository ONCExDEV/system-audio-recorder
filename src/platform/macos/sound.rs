//! Sound through Core Audio.
//!
//! Recording uses a process tap (macOS 14.2 and later): a copy of what all
//! programs play. The tap is the only input of a private device made just
//! for it, so a microphone can never end up in the recording.

use std::collections::VecDeque;
use std::ffi::{c_void, CStr};
use std::ptr::NonNull;
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

use objc2::runtime::{AnyClass, AnyObject};
use objc2::AllocAnyThread;
use objc2_audio_toolbox::*;
use objc2_core_audio::*;
use objc2_core_audio_types::*;
use objc2_core_foundation::CFDictionary;
use objc2_foundation::{NSArray, NSDictionary, NSNumber, NSString, NSUUID};

use crate::audio::convert::{Converter, SampleKind};
use crate::audio::{Output, Source};

type Status = i32;

fn check(what: &str, s: Status) -> Result<(), String> {
    if s == 0 { Ok(()) } else { Err(format!("{what} (error {s}).")) }
}

unsafe fn property<T>(object: AudioObjectID, selector: u32, value: &mut T) -> Status {
    let mut at = AudioObjectPropertyAddress { mSelector: selector, mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain };
    let mut size = std::mem::size_of::<T>() as u32;
    AudioObjectGetPropertyData(object, NonNull::from(&mut at), 0, std::ptr::null(), NonNull::from(&mut size), NonNull::from(value).cast())
}

fn default_output() -> Option<AudioObjectID> {
    let mut id = 0;
    let s = unsafe { property(kAudioObjectSystemObject as u32, kAudioHardwarePropertyDefaultOutputDevice, &mut id) };
    (s == 0 && id != 0).then_some(id)
}

/// The tap functions are looked up at run time: linking them directly would
/// keep the whole app from starting on older systems.
struct TapApi {
    create: unsafe extern "C-unwind" fn(*const CATapDescription, *mut AudioObjectID) -> Status,
    destroy: unsafe extern "C-unwind" fn(AudioObjectID) -> Status,
}

impl TapApi {
    fn find() -> Option<TapApi> {
        AnyClass::get(c"CATapDescription")?;
        unsafe {
            let f = |name: &CStr| Some(libc::dlsym(libc::RTLD_DEFAULT, name.as_ptr())).filter(|p| !p.is_null());
            Some(TapApi { create: std::mem::transmute::<*mut c_void, unsafe extern "C-unwind" fn(*const CATapDescription, *mut AudioObjectID) -> Status>(f(c"AudioHardwareCreateProcessTap")?), destroy: std::mem::transmute::<*mut c_void, unsafe extern "C-unwind" fn(AudioObjectID) -> Status>(f(c"AudioHardwareDestroyProcessTap")?) })
        }
    }
}

struct Incoming {
    /// Left and right in turn.
    samples: Vec<f32>,
    last: Instant,
}

pub struct Tap {
    api: TapApi,
    tap: AudioObjectID,
    device: AudioObjectID,
    proc_id: AudioDeviceIOProcID,
    /// Shared with the audio thread; freed after the device stopped.
    incoming: *mut Mutex<Incoming>,
    output: Option<AudioObjectID>,
    conv: Converter,
    rate: f64,
    began: Instant,
    frames: u64,
}

unsafe extern "C-unwind" fn on_audio(_: AudioObjectID, _: NonNull<AudioTimeStamp>, input: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, _: NonNull<AudioBufferList>, _: NonNull<AudioTimeStamp>, shared: *mut c_void) -> Status {
    let shared = &*(shared as *const Mutex<Incoming>);
    let list = input.as_ref();
    let buffers = std::slice::from_raw_parts(list.mBuffers.as_ptr(), list.mNumberBuffers as usize);
    if let Ok(mut s) = shared.lock() {
        interleave(buffers, &mut s.samples);
        s.last = Instant::now();
    }
    0
}

/// Stereo from one buffer with both channels, or from one buffer each.
unsafe fn interleave(buffers: &[AudioBuffer], out: &mut Vec<f32>) {
    let view = |b: &AudioBuffer| {
        let n = if b.mData.is_null() { 0 } else { b.mDataByteSize as usize / 4 };
        (if n == 0 { &[][..] } else { std::slice::from_raw_parts(b.mData as *const f32, n) }, (b.mNumberChannels as usize).max(1))
    };
    let Some((a, channels)) = buffers.first().map(view) else { return };
    let second = buffers.get(1).map(view).filter(|_| channels == 1);
    for (i, f) in a.chunks_exact(channels).enumerate() {
        let right = match &second {
            Some((b, n)) => b.get(i * n).copied().unwrap_or(0.0),
            None => f[(channels - 1).min(1)],
        };
        out.extend([f[0], right]);
    }
}

impl Tap {
    pub fn open() -> Result<Tap, String> {
        let api = TapApi::find().ok_or("Recording needs macOS 14.2 or later.")?;
        let output = default_output();
        unsafe {
            let none: objc2::rc::Retained<NSArray<NSNumber>> = NSArray::new();
            let desc = CATapDescription::initStereoGlobalTapButExcludeProcesses(CATapDescription::alloc(), &none);
            desc.setPrivate(true);
            desc.setName(&NSString::from_str("System Audio Recorder"));
            let mut tap = 0;
            check("macOS did not allow recording. See Privacy & Security, Screen & System Audio Recording", (api.create)(&*desc, &mut tap))?;
            // From here on, dropping `t` cleans up whatever exists.
            let incoming = Box::into_raw(Box::new(Mutex::new(Incoming { samples: Vec::with_capacity(1 << 15), last: Instant::now() })));
            let mut t = Tap { api, tap, device: 0, proc_id: None, incoming, output, conv: Converter::new(SampleKind::F32, 2, 48_000), rate: 48_000.0, began: Instant::now(), frames: 0 };

            let mut format: AudioStreamBasicDescription = std::mem::zeroed();
            check("The sound format is unknown", property(tap, kAudioTapPropertyFormat, &mut format))?;
            t.rate = if format.mSampleRate > 0.0 { format.mSampleRate } else { 48_000.0 };
            t.conv = Converter::new(SampleKind::F32, 2, t.rate as u32);

            let dict = device_description(&desc.UUID().UUIDString());
            let dict: &CFDictionary = &*(&*dict as *const NSDictionary<NSString, AnyObject> as *const CFDictionary);
            check("Could not prepare the recording device", AudioHardwareCreateAggregateDevice(dict, NonNull::from(&mut t.device)))?;
            check("Could not read the recording device", AudioDeviceCreateIOProcID(t.device, Some(on_audio), incoming as *mut c_void, NonNull::from(&mut t.proc_id)))?;
            check("Could not start the recording device", AudioDeviceStart(t.device, t.proc_id))?;
            t.began = Instant::now();
            Ok(t)
        }
    }
}

/// A private device whose only input is the tap.
fn device_description(tap: &NSString) -> objc2::rc::Retained<NSDictionary<NSString, AnyObject>> {
    let key = |k: &CStr| NSString::from_str(&k.to_string_lossy());
    let yes = NSNumber::new_bool(true);
    let no = NSNumber::new_bool(false);
    let sub: objc2::rc::Retained<NSDictionary<NSString, AnyObject>> = NSDictionary::from_slices(&[&*key(kAudioSubTapUIDKey), &*key(kAudioSubTapDriftCompensationKey)], &[tap as &AnyObject, &**yes as &AnyObject]);
    let taps = NSArray::from_slice(&[&*sub]);
    let uid = NSUUID::new().UUIDString();
    let name = NSString::from_str("System Audio Recorder");
    NSDictionary::from_slices(
        &[&*key(kAudioAggregateDeviceUIDKey), &*key(kAudioAggregateDeviceNameKey), &*key(kAudioAggregateDeviceIsPrivateKey), &*key(kAudioAggregateDeviceIsStackedKey), &*key(kAudioAggregateDeviceTapAutoStartKey), &*key(kAudioAggregateDeviceTapListKey)],
        &[&**uid as &AnyObject, &**name as &AnyObject, &**yes as &AnyObject, &**no as &AnyObject, &**yes as &AnyObject, &**taps as &AnyObject],
    )
}

impl Source for Tap {
    fn drain(&mut self, out: &mut Vec<i16>) -> Result<(), String> {
        let (samples, last) = {
            let mut s = unsafe { &*self.incoming }.lock().map_err(|_| "The audio thread stopped.")?;
            (std::mem::take(&mut s.samples), s.last)
        };
        self.frames += samples.len() as u64 / 2;
        let raw = unsafe { std::slice::from_raw_parts(samples.as_ptr() as *const u8, samples.len() * 4) };
        self.conv.push(raw, out);
        // The system may send nothing at all while nothing plays; that time
        // still belongs in the recording.
        if last.elapsed() > Duration::from_millis(300) {
            let due = ((self.began.elapsed().as_secs_f64() - 0.1) * self.rate) as u64;
            let missing = due.saturating_sub(self.frames);
            self.conv.push_silence(missing as usize, out);
            self.frames += missing;
        }
        Ok(())
    }
    fn device_changed(&mut self) -> bool {
        default_output().is_some_and(|d| Some(d) != self.output)
    }
}

impl Drop for Tap {
    fn drop(&mut self) {
        unsafe {
            if self.proc_id.is_some() {
                AudioDeviceStop(self.device, self.proc_id);
                AudioDeviceDestroyIOProcID(self.device, self.proc_id);
            }
            if self.device != 0 {
                AudioHardwareDestroyAggregateDevice(self.device);
            }
            (self.api.destroy)(self.tap);
            drop(Box::from_raw(self.incoming));
        }
    }
}

// ------------------------------------------------------------ playback ----

pub fn pcm(rate: f64, channels: u32) -> AudioStreamBasicDescription {
    AudioStreamBasicDescription {
        mSampleRate: rate,
        mFormatID: kAudioFormatLinearPCM,
        mFormatFlags: kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked,
        mBytesPerPacket: channels * 2,
        mFramesPerPacket: 1,
        mBytesPerFrame: channels * 2,
        mChannelsPerFrame: channels,
        mBitsPerChannel: 16,
        mReserved: 0,
    }
}

const BUFFERS: usize = 6;

struct Free {
    list: Mutex<VecDeque<usize>>,
    ready: Condvar,
}

pub struct Speaker {
    queue: AudioQueueRef,
    free: Box<Free>,
    /// Samples per buffer.
    size: usize,
    channels: usize,
    written: u64,
    started: bool,
}

unsafe extern "C-unwind" fn on_played(free: *mut c_void, _: AudioQueueRef, buffer: AudioQueueBufferRef) {
    let free = &*(free as *const Free);
    if let Ok(mut l) = free.list.lock() {
        l.push_back(buffer as usize);
    }
    free.ready.notify_one();
}

impl Speaker {
    pub fn open(rate: u32, channels: usize) -> Result<Speaker, String> {
        let mut format = pcm(rate as f64, channels as u32);
        let size = (rate as usize / 40).max(64) * channels;
        let free = Box::new(Free { list: Mutex::new(VecDeque::new()), ready: Condvar::new() });
        let mut s = Speaker { queue: std::ptr::null_mut(), free, size, channels, written: 0, started: false };
        unsafe {
            let shared = &*s.free as *const Free as *mut c_void;
            check("Could not open the audio output", AudioQueueNewOutput(NonNull::from(&mut format), Some(on_played), shared, None, None, 0, NonNull::from(&mut s.queue)))?;
            for _ in 0..BUFFERS {
                let mut b: AudioQueueBufferRef = std::ptr::null_mut();
                check("Could not open the audio output", AudioQueueAllocateBuffer(s.queue, size as u32 * 2, NonNull::from(&mut b)))?;
                if let Ok(mut l) = s.free.list.lock() {
                    l.push_back(b as usize);
                }
            }
        }
        Ok(s)
    }
}

impl Output for Speaker {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        for part in samples.chunks(self.size) {
            let l = self.free.list.lock().map_err(|_| "The audio output stopped.")?;
            let (mut l, wait) = self.free.ready.wait_timeout_while(l, Duration::from_secs(2), |l| l.is_empty()).map_err(|_| "The audio output stopped.")?;
            if wait.timed_out() {
                return Err("The audio output does not respond.".into());
            }
            let Some(b) = l.pop_front() else { continue };
            drop(l);
            unsafe {
                let b = b as AudioQueueBufferRef;
                std::ptr::copy_nonoverlapping(part.as_ptr(), (*b).mAudioData.as_ptr() as *mut i16, part.len());
                (*b).mAudioDataByteSize = part.len() as u32 * 2;
                check("Playing failed", AudioQueueEnqueueBuffer(self.queue, b, 0, std::ptr::null()))?;
                if !self.started {
                    check("Playing failed", AudioQueueStart(self.queue, std::ptr::null()))?;
                    self.started = true;
                }
            }
            self.written += (part.len() / self.channels) as u64;
        }
        Ok(())
    }

    fn queued(&mut self) -> u64 {
        // With every buffer back, everything was heard.
        if self.free.list.lock().is_ok_and(|l| l.len() == BUFFERS) {
            return 0;
        }
        unsafe {
            let mut t: AudioTimeStamp = std::mem::zeroed();
            if AudioQueueGetCurrentTime(self.queue, std::ptr::null_mut(), &mut t, std::ptr::null_mut()) != 0 {
                return self.written.min((BUFFERS * self.size / self.channels) as u64);
            }
            self.written.saturating_sub(t.mSampleTime.max(0.0) as u64)
        }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        if !self.queue.is_null() {
            // Stops at once and frees the buffers.
            unsafe { AudioQueueDispose(self.queue, true as _) };
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn channels_end_up_left_and_right() {
        let buffer = |v: &mut [f32], n| AudioBuffer { mNumberChannels: n, mDataByteSize: v.len() as u32 * 4, mData: v.as_mut_ptr() as _ };
        let (mut a, mut b) = ([1.0f32, 2.0, 3.0, 4.0], [5.0f32, 6.0, 7.0, 8.0]);
        let mix = |l: &[AudioBuffer]| {
            let mut out = vec![];
            unsafe { interleave(l, &mut out) };
            out
        };
        assert_eq!(mix(&[buffer(&mut a, 2)]), [1.0, 2.0, 3.0, 4.0]);
        assert_eq!(mix(&[buffer(&mut a, 1), buffer(&mut b, 1)]), [1.0, 5.0, 2.0, 6.0, 3.0, 7.0, 4.0, 8.0]);
        assert_eq!(mix(&[buffer(&mut a[..2], 1)]), [1.0, 1.0, 2.0, 2.0]);
        assert!(mix(&[]).is_empty());
    }

    #[test]
    fn the_device_has_only_the_tap() {
        let d = device_description(&NSString::from_str("some-tap"));
        assert_eq!(d.count(), 6);
        assert!(d.objectForKey(&NSString::from_str(&kAudioAggregateDeviceSubDeviceListKey.to_string_lossy())).is_none());
    }
}
