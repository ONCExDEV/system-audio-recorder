//! Sound through PulseAudio, which PipeWire also speaks. The library is
//! loaded at run time, so the app starts (and can still trim) without it.
//!
//! Recording reads the "monitor" of the default output: exactly what goes to
//! the speakers. The monitor is always named explicitly, so there is no way
//! to end up on a microphone.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use crate::audio::{Output, Source, CHANNELS, SAMPLE_RATE};

#[repr(C)]
struct SampleSpec {
    format: c_int,
    rate: u32,
    channels: u8,
}

#[repr(C)]
struct BufferAttr {
    maxlength: u32,
    tlength: u32,
    prebuf: u32,
    minreq: u32,
    fragsize: u32,
}

/// The start of `pa_server_info`; the rest is not needed.
#[repr(C)]
struct ServerInfo {
    user_name: *const c_char,
    host_name: *const c_char,
    server_version: *const c_char,
    server_name: *const c_char,
    sample_spec: SampleSpec,
    default_sink_name: *const c_char,
}

const S16LE: c_int = 3;
const PLAYBACK: c_int = 1;
const RECORD: c_int = 2;
const DEFAULT: u32 = u32::MAX;
const CONTEXT_READY: c_int = 4;
const NO_AUTOSPAWN: c_int = 1;

type InfoCallback = extern "C" fn(*mut c_void, *const ServerInfo, *mut c_void);

macro_rules! library {
    ($($field:ident: $lib:literal $sym:literal fn($($a:ty),*) $(-> $r:ty)?;)*) => {
        struct Pulse { $($field: unsafe extern "C" fn($($a),*) $(-> $r)?,)* }
        impl Pulse {
            unsafe fn load() -> Option<Pulse> {
                Some(Pulse { $($field: {
                    let lib = libc::dlopen($lib.as_ptr(), libc::RTLD_NOW);
                    if lib.is_null() { return None; }
                    let f = libc::dlsym(lib, $sym.as_ptr());
                    if f.is_null() { return None; }
                    std::mem::transmute::<*mut c_void, unsafe extern "C" fn($($a),*) $(-> $r)?>(f)
                },)* })
            }
        }
    };
}

library! {
    simple_new: c"libpulse-simple.so.0" c"pa_simple_new" fn(*const c_char, *const c_char, c_int, *const c_char, *const c_char, *const SampleSpec, *const c_void, *const BufferAttr, *mut c_int) -> *mut c_void;
    simple_free: c"libpulse-simple.so.0" c"pa_simple_free" fn(*mut c_void);
    simple_read: c"libpulse-simple.so.0" c"pa_simple_read" fn(*mut c_void, *mut c_void, usize, *mut c_int) -> c_int;
    simple_write: c"libpulse-simple.so.0" c"pa_simple_write" fn(*mut c_void, *const c_void, usize, *mut c_int) -> c_int;
    simple_latency: c"libpulse-simple.so.0" c"pa_simple_get_latency" fn(*mut c_void, *mut c_int) -> u64;
    strerror: c"libpulse.so.0" c"pa_strerror" fn(c_int) -> *const c_char;
    loop_new: c"libpulse.so.0" c"pa_mainloop_new" fn() -> *mut c_void;
    loop_free: c"libpulse.so.0" c"pa_mainloop_free" fn(*mut c_void);
    loop_api: c"libpulse.so.0" c"pa_mainloop_get_api" fn(*mut c_void) -> *mut c_void;
    loop_iterate: c"libpulse.so.0" c"pa_mainloop_iterate" fn(*mut c_void, c_int, *mut c_int) -> c_int;
    context_new: c"libpulse.so.0" c"pa_context_new" fn(*mut c_void, *const c_char) -> *mut c_void;
    context_connect: c"libpulse.so.0" c"pa_context_connect" fn(*mut c_void, *const c_char, c_int, *const c_void) -> c_int;
    context_state: c"libpulse.so.0" c"pa_context_get_state" fn(*mut c_void) -> c_int;
    context_disconnect: c"libpulse.so.0" c"pa_context_disconnect" fn(*mut c_void);
    context_unref: c"libpulse.so.0" c"pa_context_unref" fn(*mut c_void);
    server_info: c"libpulse.so.0" c"pa_context_get_server_info" fn(*mut c_void, InfoCallback, *mut c_void) -> *mut c_void;
    operation_unref: c"libpulse.so.0" c"pa_operation_unref" fn(*mut c_void);
}

fn pulse() -> Result<&'static Pulse, String> {
    static P: OnceLock<Option<Pulse>> = OnceLock::new();
    P.get_or_init(|| unsafe { Pulse::load() }).as_ref().ok_or_else(|| "PulseAudio or PipeWire is needed (package libpulse0 or pulseaudio-libs).".into())
}

fn reason(p: &Pulse, code: c_int) -> String {
    unsafe {
        let s = (p.strerror)(code);
        if s.is_null() { "Unknown sound error".into() } else { CStr::from_ptr(s).to_string_lossy().into_owned() }
    }
}

// --------------------------------------------------- which output is it ----

/// A small connection to the sound server, only to ask for the default output.
struct Server {
    p: &'static Pulse,
    main: *mut c_void,
    ctx: *mut c_void,
}

/// Shared with the callback, which may come after we stopped waiting.
#[derive(Default)]
struct Answer(Mutex<Option<Option<String>>>);

extern "C" fn on_info(_: *mut c_void, info: *const ServerInfo, answer: *mut c_void) {
    unsafe {
        let a = Arc::from_raw(answer as *const Answer);
        let name = info.as_ref().map(|i| i.default_sink_name).filter(|n| !n.is_null());
        *a.0.lock().unwrap() = Some(name.map(|n| CStr::from_ptr(n).to_string_lossy().into_owned()).filter(|n| !n.is_empty()));
    }
}

impl Server {
    fn connect(p: &'static Pulse) -> Result<Server, String> {
        unsafe {
            let main = (p.loop_new)();
            let ctx = (p.context_new)((p.loop_api)(main), c"System Audio Recorder".as_ptr());
            let s = Server { p, main, ctx };
            (p.context_connect)(ctx, std::ptr::null(), NO_AUTOSPAWN, std::ptr::null());
            if s.wait(|| (p.context_state)(ctx) >= CONTEXT_READY) && (p.context_state)(ctx) == CONTEXT_READY {
                Ok(s)
            } else {
                Err("The sound server is not running.".into())
            }
        }
    }

    /// Handles events until `done`, for at most two seconds.
    fn wait(&self, done: impl Fn() -> bool) -> bool {
        let t = Instant::now();
        while !done() {
            if t.elapsed() > Duration::from_secs(2) {
                return false;
            }
            unsafe {
                if (self.p.loop_iterate)(self.main, 0, std::ptr::null_mut()) == 0 {
                    std::thread::sleep(Duration::from_millis(2));
                }
            }
        }
        true
    }

    fn default_sink(&self) -> Option<String> {
        let answer = Arc::new(Answer::default());
        unsafe {
            let op = (self.p.server_info)(self.ctx, on_info, Arc::into_raw(answer.clone()) as *mut c_void);
            if op.is_null() {
                return None;
            }
            self.wait(|| answer.0.lock().unwrap().is_some());
            (self.p.operation_unref)(op);
        }
        let name = answer.0.lock().unwrap().take();
        name.flatten()
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        unsafe {
            (self.p.context_disconnect)(self.ctx);
            (self.p.context_unref)(self.ctx);
            (self.p.loop_free)(self.main);
        }
    }
}

// ----------------------------------------------------------- recording ----

#[derive(Default)]
struct Shared {
    samples: Mutex<Vec<i16>>,
    stop: AtomicBool,
    failed: AtomicBool,
}

pub struct Monitor {
    server: Server,
    sink: String,
    shared: Arc<Shared>,
}

struct Stream(*mut c_void);
unsafe impl Send for Stream {}

unsafe fn open(p: &Pulse, dir: c_int, dev: Option<&CStr>, what: &CStr, spec: &SampleSpec, attr: &BufferAttr) -> Result<Stream, String> {
    let mut err = 0;
    let dev = dev.map_or(std::ptr::null(), |d| d.as_ptr());
    let s = (p.simple_new)(std::ptr::null(), c"System Audio Recorder".as_ptr(), dir, dev, what.as_ptr(), spec, std::ptr::null(), attr, &mut err);
    if s.is_null() { Err(reason(p, err)) } else { Ok(Stream(s)) }
}

impl Monitor {
    pub fn open() -> Result<Monitor, String> {
        let p = pulse()?;
        let server = Server::connect(p)?;
        let sink = server.default_sink().ok_or("There is no audio output.")?;
        let dev = CString::new(format!("{sink}.monitor")).map_err(|e| e.to_string())?;
        let spec = SampleSpec { format: S16LE, rate: SAMPLE_RATE, channels: CHANNELS as u8 };
        // 20 ms at a time; the default would be up to two seconds.
        let chunk = SAMPLE_RATE as usize / 50 * CHANNELS;
        let attr = BufferAttr { maxlength: DEFAULT, tlength: DEFAULT, prebuf: DEFAULT, minreq: DEFAULT, fragsize: chunk as u32 * 2 };
        let stream = unsafe { open(p, RECORD, Some(&dev), c"Recording", &spec, &attr)? };
        let shared = Arc::new(Shared::default());
        let s = shared.clone();
        std::thread::spawn(move || {
            let stream = stream;
            let mut buf = vec![0i16; chunk];
            while !s.stop.load(Relaxed) {
                let r = unsafe { (p.simple_read)(stream.0, buf.as_mut_ptr() as _, chunk * 2, std::ptr::null_mut()) };
                if r < 0 {
                    s.failed.store(true, Relaxed);
                    break;
                }
                s.samples.lock().unwrap().extend_from_slice(&buf);
            }
            unsafe { (p.simple_free)(stream.0) };
        });
        Ok(Monitor { server, sink, shared })
    }
}

impl Source for Monitor {
    fn drain(&mut self, out: &mut Vec<i16>) -> Result<(), String> {
        out.append(&mut self.shared.samples.lock().unwrap());
        if self.shared.failed.load(Relaxed) { Err("The sound server stopped.".into()) } else { Ok(()) }
    }
    fn device_changed(&mut self) -> bool {
        self.server.default_sink().is_some_and(|s| s != self.sink)
    }
}

impl Drop for Monitor {
    fn drop(&mut self) {
        // The thread notices within one chunk and closes the stream.
        self.shared.stop.store(true, Relaxed);
    }
}

// ------------------------------------------------------------ playback ----

pub struct Speaker {
    p: &'static Pulse,
    s: Stream,
    rate: u32,
}

impl Speaker {
    pub fn open(rate: u32, channels: usize) -> Result<Speaker, String> {
        let p = pulse()?;
        let spec = SampleSpec { format: S16LE, rate, channels: channels as u8 };
        let tenth = rate / 10 * channels as u32 * 2;
        let attr = BufferAttr { maxlength: DEFAULT, tlength: tenth, prebuf: tenth / 2, minreq: DEFAULT, fragsize: DEFAULT };
        let s = unsafe { open(p, PLAYBACK, None, c"Preview", &spec, &attr)? };
        Ok(Speaker { p, s, rate })
    }
}

impl Output for Speaker {
    fn write(&mut self, samples: &[i16]) -> Result<(), String> {
        let mut err = 0;
        let r = unsafe { (self.p.simple_write)(self.s.0, samples.as_ptr() as _, samples.len() * 2, &mut err) };
        if r < 0 { Err(reason(self.p, err)) } else { Ok(()) }
    }
    fn queued(&mut self) -> u64 {
        let us = unsafe { (self.p.simple_latency)(self.s.0, std::ptr::null_mut()) };
        if us == u64::MAX { 0 } else { us.min(1_000_000) * self.rate as u64 / 1_000_000 }
    }
}

impl Drop for Speaker {
    fn drop(&mut self) {
        unsafe { (self.p.simple_free)(self.s.0) };
    }
}
