//! Kessel's backend for xa-pico-gpu (`../xa-pico-gpu`, `docs/SPECIFICATION.md`
//! there), **first stage**.
//!
//! `docs/accelerator_design.md` §11 designs the real backend: an encoder behind
//! the console's `Accelerator` trait, with `Vertex.w` for perspective, 2D as
//! `RECT`s, an atlas, and a port of xa's model pinned by a parity CRC. None of
//! that trait exists yet, so this stage takes what the console produces today
//! — **tang-verilog's frame words**, as `Scene3d::end_frame` builds them — and
//! translates them into xa's. That is enough to put a Kessel3D game on the
//! board, and every piece of it (the scale, the texture relocation, the table
//! indices, the scene splitting, the packet) is something the real backend
//! keeps.
//!
//! What the translation cannot do is what tang's words do not carry: there is
//! no w, so textures are affine (as they are on tang), and tang's guard band is
//! wider than xa's at twice the size, so a triangle past xa's band is dropped
//! and counted rather than drawn wrong ([`Stats::guard_dropped`]).
//!
//! - [`translate`]: tang frame words → xa frame words; a [`Translator`]
//!   keeps its buffers from one frame to the next.
//! - [`hstx`]: the HSTX packet (magic, length, words, CRC-16).
//! - [`regs`]: the register map the firmware reads over SPI.

#![no_std]

extern crate alloc;

pub mod hstx;
pub mod regs;
mod translate;

pub use translate::{translate, Stats, Translator, GUARD_X, GUARD_Y, TEX_OFFSET};

/// The device screen: Kessel3D's 320×240 at twice the size, on both boards.
pub const DEVICE_W: i32 = 640;
pub const DEVICE_H: i32 = 480;
pub const SCALE: i32 = 2;
