//! Kessel's backend for xa-pico-gpu (`../xa-pico-gpu`, `docs/SPECIFICATION.md`
//! there), **first stage**.
//!
//! `docs/accelerator_design.md` §11 designs the real backend: an encoder behind
//! the console's `Accelerator` trait, with `Vertex.w` for perspective, 2D as
//! `RECT`s, an atlas, and a port of xa's model pinned by a parity CRC. The
//! trait exists now (`kessel_3d::accel`), and this stage implements it the
//! short way: **tang-verilog's frame words**, as `kessel_3d::Tang` writes
//! them, translated into xa's. That is enough to put a Kessel3D game on the
//! board, and every piece of it (the scale, the texture relocation, the table
//! indices, the scene splitting, the packet) is something the real backend
//! keeps; xa's own texture memory, CLUT and 2D are what it replaces.
//!
//! What tang's words do not carry is w; the backend keeps it on the side.
//! A triangle past xa's guard band (which tang's band allowed at twice the
//! size) is dropped and counted rather than drawn wrong
//! ([`Stats::guard_dropped`]); the engine's band no longer produces one.
//!
//! - [`Xa`]: the backend, an [`kessel_3d::Accelerator`]. It has the
//!   engine's w, so it gives each textured triangle its true q (TRI bit 6)
//!   and translates [`kessel_3d::Tang`]'s words with it. What the firmware
//!   installs.
//! - [`translate`]: tang frame words → xa frame words; a [`Translator`]
//!   keeps its buffers from one frame to the next, and draws in a [`Mode`].
//!   Over words alone (a `kessel shot --words` dump) there is no w, and q
//!   comes from the depth instead.
//! - [`hstx`]: the HSTX packet (magic, length, words, CRC-16).
//! - [`regs`]: the register map the firmware reads over SPI.

#![no_std]

extern crate alloc;

mod backend;
pub mod hstx;
pub mod regs;
mod translate;

pub use backend::Xa;
pub use translate::{
    q_from_w, translate, Stats, Translator, GUARD_X, GUARD_Y, SWAP_WORD, TEX_OFFSET,
};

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
