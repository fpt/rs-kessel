//! The kessel console's synth — a function from an event log to samples.
//!
//! This crate is **host-free**, in the same sense and for the same reasons as
//! `kessel-vm`: it opens no audio device, spawns no thread, does no I/O, and
//! depends on nothing. Every backend (cpal in the CLI, `AudioTrack` on Android,
//! `AVAudioSourceNode` on iOS) lives further out. If you are tempted to put
//! cpal in here, don't — put it in the host.
//!
//! It also depends on no part of the VM, which is the other half of the point:
//! a standalone instrument links [`Synth`] on its own without carrying a stack
//! machine, an assembler, and a sprite blitter.
//!
//! ```
//! use kessel_audio::{AudioEvent, Patch, Synth, SynthConfig, Waveform};
//!
//! let mut synth = Synth::new(SynthConfig::default());
//! synth.set_instruments(&[Patch { wave: Waveform::Square, ..Patch::default() }]);
//! synth.handle(AudioEvent::Play { inst: 0, note: 69, vel: 200, frames: 30 });
//!
//! let mut out = vec![0.0f32; 800 * 2]; // one 60 Hz frame of stereo at 48 kHz
//! synth.render(&mut out);
//! assert!(out.iter().any(|s| *s != 0.0));
//! ```
//!
//! ## The two clocks
//!
//! The console runs on frames; the synth runs on samples. Durations cross the
//! boundary in frames ([`AudioEvent::Play`]) and are resolved here via
//! [`samples_per_frame`]. Nothing in this crate knows what a frame *is* beyond
//! that conversion — see `docs/SYNTH.md` for how events get timestamped.
//!
//! ## Realtime contract
//!
//! [`Synth::render`] runs on an audio callback thread: no allocation, no locks,
//! no syscalls, no panics. Voices live in a fixed array for the life of the
//! synth, and the only allocation in the crate is [`Synth::set_instruments`],
//! which is a load-time call.

//! ## Without `std`
//!
//! With default features off, the crate is `no_std` and holds only
//! [`AudioEvent`]: what the console's device layer records. That is what the
//! RP2350 firmware links, where the VM runs and nothing plays.

#![cfg_attr(not(feature = "std"), no_std)]

pub mod event;
pub use event::AudioEvent;

#[cfg(feature = "std")]
pub mod bank;
#[cfg(feature = "std")]
pub mod engine;
#[cfg(feature = "std")]
pub mod filter;
#[cfg(feature = "std")]
pub mod fx;
#[cfg(feature = "std")]
pub mod master;
#[cfg(feature = "std")]
pub mod patch;
#[cfg(feature = "std")]
pub mod queue;
#[cfg(feature = "std")]
pub mod sequencer;
#[cfg(feature = "std")]
mod synth;
#[cfg(feature = "std")]
pub mod voice;
#[cfg(feature = "std")]
pub mod wav;
#[cfg(feature = "std")]
pub use synth::*;
