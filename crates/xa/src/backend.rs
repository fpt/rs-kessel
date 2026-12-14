//! xa-pico-gpu as an [`Accelerator`], first stage: tang's words, as
//! [`Tang`] writes them, translated into xa's — but with each textured
//! triangle's q taken from the engine's w while the backend still has it,
//! rather than recovered from tang's depth afterwards.
//!
//! The translation is the part of the real backend that is already done
//! (the scale, the texture relocation, the table, the scene splitting); what
//! this stage leaves to the next is xa's own texture memory, CLUT and 2D,
//! which it still gets from tang's encoding of them
//! (`docs/accelerator_design.md` §11.6).

use alloc::vec::Vec;

use kessel_3d::{Accelerator, FrameStats, Material, Tang, TexKey, Vertex};

use crate::translate::{q_from_w, Stats, Translator};

/// The backend the RP2350 firmware installs in its scene.
#[derive(Clone)]
pub struct Xa {
    tang: Tang,
    tr: Translator,
    /// Each triangle's q, in submission order (`[0; 3]`: affine).
    qs: Vec<[u16; 3]>,
    words: Vec<u32>,
    stats: Stats,
}

impl Default for Xa {
    fn default() -> Self {
        Self::new()
    }
}

impl Xa {
    /// No buffers: they grow with the first frames. Holds nothing, so a host
    /// can install one to give the heap back.
    pub fn new() -> Self {
        Xa {
            tang: Tang::with_capacity(0),
            tr: Translator::new(),
            qs: Vec::new(),
            words: Vec::new(),
            stats: Stats::default(),
        }
    }

    /// Room for `prims` triangles and `words` xa words, reserved now — while
    /// the heap still has the gaps — rather than at a frame that first
    /// needs it (`firmware/soak` is why).
    pub fn with_capacity(prims: usize, words: usize) -> Self {
        Xa {
            tang: Tang::with_capacity(words),
            tr: Translator::with_capacity(prims, words),
            qs: Vec::with_capacity(prims),
            words: Vec::with_capacity(words),
            stats: Stats::default(),
        }
    }

    /// The surface and perspective settings ([`Translator::set_mode`],
    /// [`Translator::set_perspective`]).
    pub fn translator_mut(&mut self) -> &mut Translator {
        &mut self.tr
    }

    pub fn translator(&self) -> &Translator {
        &self.tr
    }

    /// What the last frame's translation did.
    pub fn stats(&self) -> Stats {
        self.stats
    }

    /// Whether this one was made [`with_capacity`](Self::with_capacity)
    /// rather than empty.
    pub fn reserved(&self) -> bool {
        self.words.capacity() > 0
    }

    /// tang's words for the last frame, before translation.
    pub fn tang_words(&self) -> &[u32] {
        self.tang.words()
    }
}

impl Accelerator for Xa {
    fn palette(&mut self, colors: &[(u8, u8, u8); 256]) {
        self.tang.palette(colors);
    }

    fn texture(&mut self, key: TexKey, tile: &dyn Fn(u16) -> [u8; 32]) {
        self.tang.texture(key, tile);
    }

    fn invalidate(&mut self) {
        self.tang.invalidate();
    }

    fn begin(&mut self, clear: u8) {
        self.qs.clear();
        self.tang.begin(clear);
    }

    fn tri(&mut self, v: &[Vertex; 3], m: Material) {
        // One per TRI tang writes, textured or not, so the translation can
        // count its way to the right one.
        let q = match m.tex {
            Some(_) => q_from_w([v[0].w, v[1].w, v[2].w]),
            None => [0; 3],
        };
        self.qs.push(q);
        self.tang.tri(v, m);
    }

    fn fill(&mut self, x: u16, y: u16, w: u16, h: u16, color: u8) {
        self.tang.fill(x, y, w, h, color);
    }

    fn end(&mut self) -> FrameStats {
        let tang = self.tang.end();
        self.words.clear();
        self.stats = self
            .tr
            .translate_q(self.tang.words(), Some(&self.qs), &mut self.words);
        self.qs.clear();
        FrameStats {
            tex_overflow: tang.tex_overflow,
            words: self.words.len() as u32,
        }
    }

    fn words(&self) -> &[u32] {
        &self.words
    }
}
