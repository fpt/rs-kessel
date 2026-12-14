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
//!   keeps its buffers from one frame to the next, and draws in a [`Mode`].
//! - [`hstx`]: the HSTX packet (magic, length, words, CRC-16).
//! - [`regs`]: the register map the firmware reads over SPI.

#![no_std]

extern crate alloc;

pub mod hstx;
pub mod regs;
mod translate;

pub use translate::{translate, Stats, Translator, GUARD_X, GUARD_Y, TEX_OFFSET};

/// The surface xa draws on (specification §1, "画面のモード"). Kessel3D's
/// screen is 320×240 either way; what differs is how many device pixels a
/// console pixel is. The HDMI picture is 640×480 in both: QVGA's surface is
/// doubled on the way out, which is what makes it four times less to draw
/// for the same picture.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Mode {
    /// 640×480: every console pixel drawn as 2×2. Every board, and the only
    /// surface before `CAPS` had [`regs::CAPS_QVGA`].
    #[default]
    Vga,
    /// 320×240: one device pixel per console pixel.
    Qvga,
}

impl Mode {
    /// Device pixels per console pixel, each way.
    pub const fn scale(self) -> i32 {
        match self {
            Mode::Vga => 2,
            Mode::Qvga => 1,
        }
    }

    /// The surface, `(width, height)` in device pixels.
    pub const fn size(self) -> (i32, i32) {
        match self {
            Mode::Vga => (640, 480),
            Mode::Qvga => (320, 240),
        }
    }
}
