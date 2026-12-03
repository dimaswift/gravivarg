//! Audio output device on sokol_audio (stream-callback model).
//!
//! The render closure runs on the **CoreAudio thread** natively and on the **browser main
//! thread** (ScriptProcessorNode, between frames) on the web. It must be real-time safe: no
//! locks, no allocation, no logging on the hot path (gv_audio's `MixerHandle::render` is).
//!
//! Web: browsers start audio suspended until the first user gesture; sokol_audio installs
//! one-shot click/touch/key listeners that resume it. [`AudioDevice::suspended`] reports it.
//!
//! Only one device can be open at a time (sokol_audio is a global singleton).
use sokol::audio as saudio;
use std::{
    ffi::c_void,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::atomic::{AtomicBool, AtomicU64, Ordering},
};

type RenderFn = Box<dyn FnMut(&mut [f32], usize) + Send + 'static>;

static OPEN: AtomicBool = AtomicBool::new(false);
static POISONED: AtomicBool = AtomicBool::new(false);
static CALLBACKS: AtomicU64 = AtomicU64::new(0);
static FRAMES: AtomicU64 = AtomicU64::new(0);
static PANICS: AtomicU64 = AtomicU64::new(0);

/// Counters since the device was opened (readable from any thread, lock-free).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize)]
pub struct AudioStats {
    /// Stream callbacks so far.
    pub callbacks: u64,
    /// Sample frames delivered to the device.
    pub frames: u64,
    /// Render-closure panics (after the first, the device outputs silence).
    pub panics: u64,
}

/// An open output device. Dropping it (or [`AudioDevice::stop`]) closes the stream.
pub struct AudioDevice {
    render: *mut RenderFn,
    sample_rate: u32,
    channels: u32,
    buffer_frames: u32,
}

extern "C" fn stream_cb(buf: *mut f32, num_frames: i32, num_channels: i32, user_data: *mut c_void) {
    if buf.is_null() || num_frames <= 0 || num_channels <= 0 {
        return;
    }
    let len = num_frames as usize * num_channels as usize;
    // SAFETY: sokol passes a buffer of num_frames * num_channels floats, valid for this call.
    let out = unsafe { std::slice::from_raw_parts_mut(buf, len) };
    CALLBACKS.fetch_add(1, Ordering::Relaxed);
    FRAMES.fetch_add(num_frames as u64, Ordering::Relaxed);
    if POISONED.load(Ordering::Relaxed) || user_data.is_null() {
        out.fill(0.0);
        return;
    }
    // SAFETY: user_data is the RenderFn box owned by the AudioDevice; sokol stops calling back
    // before `saudio::shutdown` returns, and the box is freed only after that.
    let render = unsafe { &mut *(user_data as *mut RenderFn) };
    if catch_unwind(AssertUnwindSafe(|| render(out, num_channels as usize))).is_err() {
        POISONED.store(true, Ordering::Relaxed);
        PANICS.fetch_add(1, Ordering::Relaxed);
        out.fill(0.0);
    }
}

impl AudioDevice {
    /// Open the default output with `sample_rate` (a hint; check [`AudioDevice::sample_rate`])
    /// and `channels` (1 or 2), pulling samples from `render(out, channels)` where `out` is
    /// interleaved, `len = frames * channels`.
    pub fn start(sample_rate: u32, channels: u32, render: impl FnMut(&mut [f32], usize) + Send + 'static) -> Result<AudioDevice, String> {
        if OPEN.swap(true, Ordering::SeqCst) {
            return Err("an audio device is already open (sokol_audio is a singleton)".into());
        }
        if !(1..=2).contains(&channels) {
            OPEN.store(false, Ordering::SeqCst);
            return Err(format!("channels must be 1 or 2, got {channels}"));
        }
        POISONED.store(false, Ordering::SeqCst);
        CALLBACKS.store(0, Ordering::SeqCst);
        FRAMES.store(0, Ordering::SeqCst);
        PANICS.store(0, Ordering::SeqCst);
        let render: *mut RenderFn = Box::into_raw(Box::new(Box::new(render)));
        saudio::setup(&saudio::Desc {
            sample_rate: sample_rate as i32,
            num_channels: channels as i32,
            stream_userdata_cb: Some(stream_cb),
            user_data: render as *mut c_void,
            logger: saudio::Logger { func: Some(crate::app::sokol_logger), ..Default::default() },
            ..Default::default()
        });
        if !saudio::isvalid() {
            saudio::shutdown();
            // SAFETY: setup failed, no callback can be running; reclaim the box.
            drop(unsafe { Box::from_raw(render) });
            OPEN.store(false, Ordering::SeqCst);
            return Err("sokol_audio could not open an output device (see sokol.saudio log)".into());
        }
        let dev = AudioDevice {
            render,
            sample_rate: saudio::sample_rate().max(1) as u32,
            channels: saudio::channels().max(1) as u32,
            buffer_frames: saudio::buffer_frames().max(0) as u32,
        };
        log::info!(
            target: "platform",
            "audio device open: {} Hz, {} ch, {} frames/buffer{}",
            dev.sample_rate,
            dev.channels,
            dev.buffer_frames,
            if dev.suspended() { " (suspended until a user gesture)" } else { "" }
        );
        Ok(dev)
    }

    /// Actual sample rate (may differ from the requested one).
    pub fn sample_rate(&self) -> u32 {
        self.sample_rate
    }
    pub fn channels(&self) -> u32 {
        self.channels
    }
    /// Device buffer size in frames (latency ≈ buffer_frames / sample_rate).
    pub fn buffer_frames(&self) -> u32 {
        self.buffer_frames
    }
    /// Web: true until the first user gesture resumes the AudioContext. Native: false.
    pub fn suspended(&self) -> bool {
        saudio::suspended()
    }
    /// Short backend name for status reports.
    pub fn backend(&self) -> &'static str {
        if cfg!(target_os = "emscripten") {
            "webaudio"
        } else if cfg!(target_os = "macos") {
            "coreaudio"
        } else {
            "native"
        }
    }
    pub fn stats() -> AudioStats {
        AudioStats {
            callbacks: CALLBACKS.load(Ordering::Relaxed),
            frames: FRAMES.load(Ordering::Relaxed),
            panics: PANICS.load(Ordering::Relaxed),
        }
    }
    /// Close the stream (also done on drop).
    pub fn stop(self) {}
}

#[cfg(target_os = "emscripten")]
unsafe extern "C" {
    /// js/gv_platform.js: unhook sokol_audio's ScriptProcessorNode handler.
    fn gv_platform_audio_detach();
}

impl Drop for AudioDevice {
    fn drop(&mut self) {
        // Web: an `audioprocess` event already queued by the browser must not reach sokol after
        // shutdown (it would pull into the freed buffer), so unhook the handler first.
        #[cfg(target_os = "emscripten")]
        // SAFETY: plain JS call without arguments.
        unsafe {
            gv_platform_audio_detach()
        };
        saudio::shutdown();
        // SAFETY: shutdown stopped the stream; no callback can use the closure anymore.
        drop(unsafe { Box::from_raw(self.render) });
        OPEN.store(false, Ordering::SeqCst);
        log::info!(target: "platform", "audio device closed");
    }
}
