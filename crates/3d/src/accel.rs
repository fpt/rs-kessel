//! The boundary between the console and a GPU (`docs/accelerator_design.md`
//! §3): the engine says what a frame draws, in the console's units, and a
//! backend says it in its GPU's words.
//!
//! This is step 1 of that design's §8: the trait and the draw list, with one
//! backend, [`crate::tang::Tang`], which writes exactly the words the engine
//! used to write itself. What still leaks through it is step 2: the texture
//! resource is a sheet reader rather than a `TextureDesc`, the palette's
//! transparent entries are tang's rule, and the software model is outside
//! the backend (`kessel-vm`'s `scene3d` runs it).
//!
//! The order of calls for a frame is fixed, and every backend can rely on it:
//!
//! ```text
//! palette, texture …   resources: every texture the frame's faces name
//! begin                the scene
//!   tri …              opaque in draw order, then semi-transparent far to near
//! fill …               the 2D overlay, over the scene
//! end
//! ```
//!
//! Resources come first so that a backend whose GPU wants uploads before the
//! scene (tang's, xa's) can send them as they come, rather than holding the
//! frame's triangles back until it knows them all: on the RP2350 that second
//! copy of the scene is heap the game does not have.

use crate::gte::TexKey;

/// One corner of a triangle, in the console's units.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Vertex {
    /// Logical screen position, 12.4 pixels, inside the minimum profile's
    /// guard band.
    pub x: i16,
    pub y: i16,
    /// Depth for the depth test: 0 at the near plane, toward 65535 far
    /// away, linear in 1/w. The console's definition.
    pub z: u16,
    /// The projective w: view-space depth in the engine's units (VM units ×
    /// 16), never below the near plane. For interpolation only: a backend
    /// that corrects textures for perspective derives its own 1/w from it,
    /// one that does not ignores it.
    pub w: u32,
    /// 128 = 1× on a textured face; the face's colour on an untextured one.
    pub rgb: [u8; 3],
    /// Texels, 10.6, as authored: not divided by w.
    pub u: u16,
    pub v: u16,
}

/// What a face means, not how a GPU says it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Material {
    /// The texture, and the sprite bank its nibbles are read through.
    pub tex: Option<TexKey>,
    /// Semi-transparent, with one of the four PS1 equations: 0 average,
    /// 1 add, 2 subtract, 3 add a quarter. Opaque when `None`.
    pub blend: Option<u8>,
}

/// What a backend did with a frame.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct FrameStats {
    /// Textures that found no room in the GPU's memory; their faces draw
    /// lit but bare.
    pub tex_overflow: u32,
    /// Words the frame took: what the link has to carry.
    pub words: u32,
}

pub trait Accelerator {
    /// The palette textures are read through and `begin`'s and `fill`'s
    /// indices name. Entries `16k` are transparent in a texture: a sprite's
    /// nibble 0 in every bank.
    fn palette(&mut self, colors: &[(u8, u8, u8); 256]);

    /// A texture this frame's faces name, read from the sprite sheet:
    /// `tile(t)` is sheet tile `t`, 32 bytes of 4bpp, a row per 4 bytes.
    /// Called before `begin`, in the order the faces first use them; the
    /// same texture may come again in one frame, and only the first call
    /// counts. The backend keeps what it can and re-sends only what changed.
    fn texture(&mut self, key: TexKey, tile: &dyn Fn(u16) -> [u8; 32]);

    /// The device lost its memory: send every texture again.
    fn invalidate(&mut self);

    /// Start the scene, cleared to palette entry `clear` and to far depth.
    fn begin(&mut self, clear: u8);

    /// One triangle, depth-tested, in submission order.
    fn tri(&mut self, v: &[Vertex; 3], m: Material);

    /// A rectangle of palette entry `color`, in whole logical pixels, over
    /// the scene.
    fn fill(&mut self, x: u16, y: u16, w: u16, h: u16, color: u8);

    /// Finish the frame and present it.
    fn end(&mut self) -> FrameStats;

    /// The frame's words: what a board would be sent.
    fn words(&self) -> &[u32];
}
