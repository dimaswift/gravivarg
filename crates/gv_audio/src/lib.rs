//! # gv_audio — mixer + decoding (platform-agnostic)
//!
//! **Status: stub.** To implement (docs/ARCHITECTURE.md §10, spike: web-platform):
//! - Main thread owns `AudioPlugin` state; commands go to the mixer through an SPSC ring; the
//!   platform audio callback (CoreAudio thread natively, ScriptProcessor on web) calls
//!   `MixerHandle::render(&mut [f32], channels)`. Never allocate or lock in `render`.
//! - Decoders: WAV (hound), OGG Vorbis (lewton), QOA; decoded on load (or streamed for music).
//! - Procedural sounds for a mechanical game (clicks, ratchets, motors) from parameters.
//! - Reacts to `core::Signal` (e.g. contact impulse → impact sound) in PostTick; never affects
//!   simulation state. Headless/tests: offline render into a buffer (deterministic, testable).
//! - API: audio.play {sound, volume?, pan?, pitch?, loop?}, audio.stop, audio.voices,
//!   audio.set_bus {bus, volume}, audio.status, audio.render_offline {seconds} (tests).
//!
//! CONTRACT: [`AudioPlugin`], [`MixerHandle`] (`render` signature is fixed).
#[derive(Default)]
pub struct AudioPlugin {}
impl gv_core::Plugin for AudioPlugin {
    fn name(&self) -> &'static str {
        "audio"
    }
    fn build(&self, _app: &mut gv_core::App) {
        log::debug!(target: "audio", "AudioPlugin: stub (not implemented yet)");
    }
}

/// Handed to the platform audio callback. `Send`; `render` must be real-time safe.
#[derive(Default)]
pub struct MixerHandle;
impl MixerHandle {
    /// Fill interleaved `out` (len = frames × channels) with the next block. STUB: silence.
    pub fn render(&mut self, out: &mut [f32], _channels: usize) {
        out.fill(0.0);
    }
}
