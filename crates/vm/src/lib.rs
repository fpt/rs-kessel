//! A tiny fantasy-console VM for the "let the model write, run, observe, debug a
//! game" loop. Pure Rust, deterministic, and snapshotable.
//!
//! - [`isa`]  — the 34-opcode instruction set.
//! - [`vm`]   — the stack machine (memory, stacks, fetch/execute, frame runner).
//! - [`device`] — the Varvara-lite device layer (screen, gamepad, rng, storage, debug, console).
//! - [`assembler`] — a two-pass textual assembler → ROM + diagnostics.
//! - [`png`]  — dependency-free PNG + base64 for framebuffer output.
//! - [`tools`] — the `vm_*` [`crate::tool::VmTool`]s exposed to an agent.
//! - [`player`] — [`VmPlayer`], a standalone handle for human play.
//!
//! [`VmConsole`] holds all mutable state; the tools share one behind a
//! `Arc<Mutex<…>>`, and a host window drives its own console at 60 Hz for human
//! play.
//!
//! The crate is deliberately **host-free**: no I/O beyond the source/ROM files
//! under an explicit working directory, no audio backend, no GPU. Drawing is a
//! software rasterizer into an indexed framebuffer and sound is an event log —
//! both are plain data the host presents however it likes. That is what keeps
//! the machine deterministic and snapshotable, which is the whole point of the
//! write → run → observe → debug loop.
//!
//! ## Without `std`
//!
//! With default features off the crate is `no_std` + `alloc` and holds only
//! the machine: [`vm`], [`isa`], [`device`] and [`scene3d`]. That is what the
//! RP2350 firmware runs; a ROM is compiled on the PC and sent to it. The
//! `raster` feature (on with `std`) is the 3D GPU's software rasterizer, which
//! a board does not need: it has the GPU.

#![cfg_attr(not(feature = "std"), no_std)]

extern crate alloc;

mod prelude;

pub mod device;
pub mod isa;
pub mod scene3d;
pub mod vm;

#[cfg(feature = "std")]
pub mod assembler;
#[cfg(feature = "std")]
pub mod audio;
#[cfg(feature = "std")]
mod console;
#[cfg(feature = "std")]
pub mod luax;
#[cfg(feature = "std")]
pub mod player;
#[cfg(feature = "std")]
pub mod playtest;
#[cfg(feature = "std")]
pub mod png;
#[cfg(feature = "std")]
pub mod tool;
#[cfg(feature = "std")]
pub mod tools;

#[cfg(feature = "std")]
pub use console::*;
#[cfg(feature = "std")]
pub use player::VmPlayer;
#[cfg(feature = "std")]
pub use tool::{ImageContent, ToolResult, VmTool, VmToolError};
#[cfg(feature = "std")]
pub use tools::{Shared, VmToolSet};
