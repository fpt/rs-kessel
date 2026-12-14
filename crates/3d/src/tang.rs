//! tang-verilog's 3D GPU as an [`Accelerator`]: the words the engine wrote
//! itself before the trait existed, unchanged (`tests/parity.rs` pins them).
//!
//! A frame is, in tang's words:
//!
//! ```text
//! UPLOAD …          textures whose tiles changed       (texture)
//! CLUT_WRITE        the palette, nibble 0 transparent   (begin)
//! BEGIN_SCENE       clear colour, Z from far           (begin)
//!   SET_TEX / TRI … in submission order                (tri)
//! END_SCENE                                            (the first fill, or end)
//! FILL_RECT …       the overlay                        (fill)
//! SWAP                                                 (end)
//! ```

use alloc::vec::Vec;

use crate::accel::{Accelerator, FrameStats, Material, Vertex};
use crate::cmd::{self, TexState, TriVertex, FLAG_GOURAUD, FLAG_SEMI, FLAG_TEX, FLAG_Z};
use crate::gte::{TexKey, NEUTRAL};

/// Where textures go in the GPU's SDRAM, in words: byte `0x280000`, which
/// the spec leaves to the application, up to the Z buffer at `0x380000`.
pub const TEX_BASE: u32 = 0xA_0000;
pub const TEX_END: u32 = 0xE_0000;

/// A frame's words, reserved up front (32 KB; demo3d peaks near 8k words)
/// rather than grown by doubling the first time a big frame comes: on the
/// RP2350 the doubling is a 32 KB block wanted while the 16 KB one is still
/// held, on a heap the game has already broken up.
const WORDS_RESERVE: usize = 8192;

/// The backend for tang-verilog's 3D GPU.
#[derive(Clone, Debug)]
pub struct Tang {
    words: Vec<u32>,
    cache: TexCache,
    /// The palette as `FILL_RECT` and the clear colour take it.
    rgb: [u16; 256],
    /// The palette as the CLUT: entries `16k` transparent.
    clut: [u16; 256],
    /// This frame's textures, and where each went (`None`: no room).
    bases: Vec<(TexKey, Option<u32>)>,
    bound: Option<TexState>,
    in_scene: bool,
    /// `end` has run: the next call starts a new frame.
    done: bool,
    stats: FrameStats,
}

impl Default for Tang {
    fn default() -> Self {
        Self::new()
    }
}

impl Tang {
    pub fn new() -> Self {
        Self::with_capacity(WORDS_RESERVE)
    }

    /// Room for `words` words of a frame, reserved now. A host that wraps
    /// this encoder reserves for its own largest frame; 0 holds nothing.
    pub fn with_capacity(words: usize) -> Self {
        Tang {
            words: Vec::with_capacity(words),
            cache: TexCache::default(),
            rgb: [0; 256],
            clut: [0; 256],
            bases: Vec::new(),
            bound: None,
            in_scene: false,
            done: true,
            stats: FrameStats::default(),
        }
    }

    /// The first call of a frame drops the last one's words.
    fn open(&mut self) {
        if self.done {
            self.words.clear();
            self.bases.clear();
            self.bound = None;
            self.in_scene = false;
            self.stats = FrameStats::default();
            self.done = false;
        }
    }

    fn close_scene(&mut self) {
        if self.in_scene {
            cmd::end_scene(&mut self.words);
            self.in_scene = false;
        }
    }
}

impl Accelerator for Tang {
    fn palette(&mut self, colors: &[(u8, u8, u8); 256]) {
        self.open();
        self.clut = clut_from_palette(colors);
        for (c, &(r, g, b)) in self.rgb.iter_mut().zip(colors) {
            *c = cmd::to565(r, g, b);
        }
    }

    fn texture(&mut self, key: TexKey, tile: &dyn Fn(u16) -> [u8; 32]) {
        self.open();
        if self.bases.iter().any(|(k, _)| *k == key) {
            return;
        }
        let base = self.cache.ensure(key, tile, &mut self.words);
        if base.is_none() {
            self.stats.tex_overflow += 1;
        }
        self.bases.push((key, base));
    }

    fn invalidate(&mut self) {
        self.cache.invalidate();
    }

    fn begin(&mut self, clear: u8) {
        self.open();
        cmd::clut_write(&mut self.words, 0, &self.clut);
        cmd::begin_scene(
            &mut self.words,
            cmd::SCENE_CLEAR | cmd::SCENE_CLEAR_Z,
            self.rgb[clear as usize],
        );
        self.in_scene = true;
    }

    fn tri(&mut self, v: &[Vertex; 3], m: Material) {
        self.open();
        let (mut flags, color, vs) = make_tri(v, m);
        if let Some(key) = m.tex {
            let base = self
                .bases
                .iter()
                .find(|(k, _)| *k == key)
                .and_then(|(_, b)| *b);
            match base {
                Some(base) => {
                    let state = TexState {
                        fmt: cmd::TEX_4BPP,
                        clut_off: key.bank << 4,
                        wl: key.wl,
                        hl: key.hl,
                        base,
                    };
                    if self.bound != Some(state) {
                        cmd::set_tex(&mut self.words, &state);
                        self.bound = Some(state);
                    }
                }
                // No room for the texture (or never declared): draw the
                // face lit but bare, rather than sampling some other
                // texture's memory.
                None => flags = (flags & !FLAG_TEX) | FLAG_GOURAUD,
            }
        }
        cmd::tri(&mut self.words, flags, color, &vs);
    }

    fn fill(&mut self, x: u16, y: u16, w: u16, h: u16, color: u8) {
        self.open();
        // tang forbids 2D commands inside a scene: the overlay is drawn over
        // the finished one, which is "3D under, 2D over" by order.
        self.close_scene();
        cmd::fill_rect(&mut self.words, x, y, w, h, self.rgb[color as usize]);
    }

    fn end(&mut self) -> FrameStats {
        self.open();
        self.close_scene();
        cmd::swap(&mut self.words);
        self.done = true;
        self.stats.words = self.words.len() as u32;
        self.stats
    }

    fn words(&self) -> &[u32] {
        &self.words
    }
}

/// tang's `TRI` for a triangle: flags, the flat colour, the vertices.
fn make_tri(v: &[Vertex; 3], m: Material) -> (u8, u16, [TriVertex; 3]) {
    let vs = v.map(|v| TriVertex {
        x: v.x,
        y: v.y,
        rgb: v.rgb,
        z: v.z,
        u: v.u,
        v: v.v,
    });
    let mut flags = FLAG_Z;
    let mut color = 0;
    if m.tex.is_some() {
        flags |= FLAG_TEX;
        // A texel at 1× is the texel: skip three colour words when every
        // vertex is neutral.
        if vs.iter().any(|v| v.rgb != [NEUTRAL; 3]) {
            flags |= FLAG_GOURAUD;
        }
    } else if vs.iter().all(|v| v.rgb == vs[0].rgb) {
        let [r, g, b] = vs[0].rgb;
        color = cmd::to565(r, g, b);
    } else {
        flags |= FLAG_GOURAUD;
    }
    if let Some(mode) = m.blend {
        flags |= FLAG_SEMI | mode << 4;
    }
    (flags, color, vs)
}

/// Which textures are in the GPU's SDRAM, where, and with what contents.
///
/// A texture gets a slot the first time a frame uses it, aligned to its own
/// size as the GPU requires, and keeps it. Each frame its tiles are read
/// again and re-uploaded only if they changed — so a game that animates a
/// texture by rewriting its sprite pays for exactly that.
///
/// This is derived state: the pixels never depend on *where* a texture went,
/// only on what was in it. A host whose GPU lost its SDRAM (a reconfigure, a
/// snapshot restored on the board) calls [`invalidate`](Self::invalidate)
/// and the next frame uploads everything again.
#[derive(Clone, Debug, Default)]
pub struct TexCache {
    slots: Vec<Slot>,
    next: u32,
}

#[derive(Clone, Debug)]
struct Slot {
    key: (u16, u8, u8),
    base: u32,
    words: Vec<u32>,
}

impl TexCache {
    pub fn invalidate(&mut self) {
        for s in &mut self.slots {
            s.words.clear();
        }
    }

    /// The SDRAM word address of `key`'s texture, uploading it first if it
    /// is new or its tiles changed. `None` when the region is full.
    pub fn ensure(
        &mut self,
        key: TexKey,
        tile: &dyn Fn(u16) -> [u8; 32],
        out: &mut Vec<u32>,
    ) -> Option<u32> {
        // The bank is a CLUT offset, not texture memory: two banks of one
        // sprite share a slot.
        let id = (key.tile, key.wl, key.hl);
        let tiles = 1u32 << (key.wl as u32 - 3 + key.hl as u32 - 3);
        let mut words = Vec::with_capacity(tiles as usize * 8);
        for t in 0..tiles {
            let bytes = tile(key.tile.wrapping_add(t as u16));
            for row in bytes.chunks_exact(4) {
                words.push(u32::from_be_bytes([row[0], row[1], row[2], row[3]]));
            }
        }
        let at = match self.slots.iter().position(|s| s.key == id) {
            Some(at) => at,
            None => {
                let size = words.len() as u32;
                let base = (TEX_BASE + self.next).next_multiple_of(size);
                if base + size > TEX_END {
                    return None;
                }
                self.next = base + size - TEX_BASE;
                self.slots.push(Slot {
                    key: id,
                    base,
                    words: Vec::new(),
                });
                self.slots.len() - 1
            }
        };
        let slot = &mut self.slots[at];
        if slot.words != words {
            cmd::upload(out, slot.base, &words);
            slot.words = words;
        }
        Some(slot.base)
    }
}

/// The CLUT a 4bpp texture is read through: the palette, with Kessel's sprite
/// rule kept — nibble 0 is transparent in every bank, so entries `16k` are
/// `0x0000`, the GPU's transparent texel. Any *other* entry that truncates to
/// `0x0000` is nudged to the darkest green there is, so a black texel stays a
/// black texel instead of a hole.
pub fn clut_from_palette(palette: &[(u8, u8, u8); 256]) -> [u16; 256] {
    let mut clut = [0u16; 256];
    for (i, &(r, g, b)) in palette.iter().enumerate() {
        clut[i] = if i % 16 == 0 {
            0
        } else {
            match cmd::to565(r, g, b) {
                0 => 0x0020,
                c => c,
            }
        };
    }
    clut
}
