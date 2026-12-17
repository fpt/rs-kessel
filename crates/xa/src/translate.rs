//! tang frame words → xa frame words.
//!
//! A Kessel3D frame from `Scene3d::end_frame` is, in tang's words:
//!
//! ```text
//! UPLOAD …            textures whose tiles changed
//! CLUT_WRITE          the palette
//! BEGIN_SCENE         clear colour, Z from far
//!   SET_TEX / TRI …   opaque, then semi-transparent far to near
//! END_SCENE
//! FILL_RECT …         the 2D overlay, runs of one colour
//! SWAP
//! ```
//!
//! and becomes, in xa's:
//!
//! ```text
//! REG_WRITE MODE      the surface, when the board has the register
//! UPLOAD …            the same words, at xa's texture memory (+TEX_OFFSET)
//! CLUT_WRITE          unchanged (the same command on both)
//! BEGIN_SCENE         the same flags
//!   SET_TEX / TRI …   coordinates at the mode's scale; SET_TEX writes a
//!                     table index
//!   RECT …            the overlay, inside the scene, after every triangle
//! END_SCENE
//! SWAP
//! ```
//!
//! Three differences need more than a re-encoding:
//!
//! - **Texture binding.** tang's `SET_TEX` takes effect at once; xa's writes
//!   one of 64 table entries that are read at `END_SCENE`. Each distinct
//!   binding in a scene gets its own entry.
//! - **Limits.** xa draws at most 4,096 primitives a scene and 1,024 a tile,
//!   and the table has 64 entries. A scene past any of those is **split**: the
//!   first part writes its Z back, the next starts from the picture and the Z
//!   so far. The picture is the same; only the time grows ([`Stats::scenes`]).
//! - **The overlay goes inside the scene.** xa has no 2D command outside the
//!   tile engine, and a `RECT` outside a scene reads and writes its tiles one
//!   at a time. Inside, after the triangles with Z off, it is "3D under, 2D
//!   over" by order, which is what section 4 of the design makes of it.

use alloc::vec::Vec;

use crate::Mode;

// tang's opcodes (kessel-3d's `cmd`), and xa's where they differ.
const T_FILL_RECT: u32 = 0x02;
const SWAP: u32 = 0x03;
/// The word that ends a frame: the GPU shows what it drew, at the display's
/// next frame. A host that leaves it out draws without waiting for one.
pub const SWAP_WORD: u32 = SWAP << 24;
const UPLOAD: u32 = 0x04;
const TRI: u32 = 0x20;
const SET_TEX: u32 = 0x21;
const X_RECT: u32 = 0x24;
const BEGIN_SCENE: u32 = 0x25;
const END_SCENE: u32 = 0x26;
const CLUT_WRITE: u32 = 0x28;
const REG_WRITE: u32 = 0x09;
/// `REG_WRITE`'s register 28, `MODE`: bit 0 draws on the QVGA surface.
const REG_MODE: u32 = 28;

const F_GOURAUD: u32 = 1;
const F_TEX: u32 = 2;
const F_Z: u32 = 8;
/// xa's `TRI` bit 6: perspective-correct texturing. Each vertex's `{q, z}`
/// carries q, and its `{v, u}` becomes `{t', s'}` = `{v q, u q} / 2^16`.
const F_PERSP: u32 = 0x40;

const SCENE_WRITE_Z: u32 = 4;

/// tang keeps textures at `0x0A_0000..0x0E_0000`; xa at `0x14_0000..`. The
/// offset keeps every base a multiple of its texture's size, which both
/// require: `0x0A_0000` is a multiple of the largest texture (8 Ki words).
pub const TEX_OFFSET: u32 = 0x14_0000 - 0x0A_0000;
const TANG_TEX: core::ops::Range<u32> = 0x0A_0000..0x0E_0000;

/// xa's guard band in 12.4 device pixels (specification §4): x −640..+1279,
/// y −480..+959, the same numbers in both modes. In QVGA, where a console
/// pixel is one device pixel, that is twice as wide around the screen.
pub const GUARD_X: (i32, i32) = (-640 * 16, 1279 * 16);
pub const GUARD_Y: (i32, i32) = (-480 * 16, 959 * 16);

const SCENE_MAX: u32 = 4096;
const TILE_MAX: u16 = 1024;
const TABLE: usize = 64;
/// The tile grid at its largest (VGA's 20×15). QVGA uses the top-left 10×8
/// of it, numbered the same way (`ty * 20 + tx`).
const TILES_X: usize = 20;
const TILES_Y: usize = 15;

/// What one frame's translation did.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stats {
    pub tris: u32,
    pub rects: u32,
    /// Scenes sent for the frame's one tang scene: 1 unless it was split.
    pub scenes: u32,
    /// Triangles with a vertex past xa's guard band at the mode's scale (only
    /// VGA's can be: at QVGA's the band is −640..+1279 logical). tang's
    /// band is wider (−480..+800 logical); the design narrows the engine's to
    /// fit (§11.2.2). Until then they are dropped, not drawn wrong.
    pub guard_dropped: u32,
    /// Triangles drawn perspective-correct (see [`Translator::set_perspective`]).
    pub persp: u32,
    /// Uploads outside tang's texture memory, and words this does not know.
    /// Both are skipped.
    pub unknown: u32,
    /// Words written.
    pub words: u32,
}

/// A tang texture binding (`SET_TEX`'s two words).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Binding {
    w0: u32,
    w1: u32,
}

impl Binding {
    /// xa's `SET_TEX` for table entry `idx`.
    fn xa(&self, idx: usize, out: &mut Vec<u32>) {
        let fmt = self.w0 >> 16 & 3;
        let clut = self.w0 >> 8 & 0xFF;
        let wl = self.w0 >> 4 & 15;
        let hl = self.w0 & 15;
        let base = (self.w1 & 0x1F_FFFF) + TEX_OFFSET;
        out.push(SET_TEX << 24 | (idx as u32) << 16);
        out.push(clut << 24 | (base & 0x1F_FFFF));
        out.push(fmt | wl << 8 | hl << 12);
    }
}

/// The tiles a primitive covers, `(x0, y0, x1, y1)` inclusive: 20×15 of them
/// in VGA, 10×8 in QVGA.
type Tiles = (u8, u8, u8, u8);

/// One primitive of the scene, already in xa's words. Small on purpose: a
/// frame holds one per triangle, and on the RP2350 the list is a sizeable
/// share of the heap.
#[derive(Clone)]
struct Prim {
    /// Index into the frame's word buffer.
    at: u32,
    len: u16,
    tex: Option<Binding>,
    /// Tiles covered, clamped to the screen; `None` off screen.
    tiles: Option<Tiles>,
}

/// Translates one frame for VGA, writing no `MODE`: the translation every
/// board has drawn. A [`Translator`] used once: a host that translates every
/// frame keeps one instead, and sets its [`Mode`] there.
pub fn translate(tang: &[u32], out: &mut Vec<u32>) -> Stats {
    Translator::default().translate(tang, out)
}

/// The translation's working buffers, kept from frame to frame.
///
/// They are as large as the frame's primitives, and a fresh set each frame
/// is a set of allocations growing by doubling, every frame, on a heap the
/// RP2350's game shares with them: kept, they reach the largest frame's size
/// once and stay there.
#[derive(Clone, Default)]
pub struct Translator {
    prims_words: Vec<u32>,
    prims: Vec<Prim>,
    parts: Vec<usize>,
    mode: Option<Mode>,
    persp: bool,
}

impl Translator {
    /// No buffers yet: they grow with the first frames.
    pub const fn new() -> Translator {
        Translator {
            prims_words: Vec::new(),
            prims: Vec::new(),
            parts: Vec::new(),
            mode: None,
            persp: false,
        }
    }

    /// Room for `prims` primitives of about `words` words in all, reserved
    /// now — while the heap still has the gaps — rather than at a frame that
    /// first needs it.
    pub fn with_capacity(prims: usize, words: usize) -> Translator {
        Translator {
            prims_words: Vec::with_capacity(words),
            prims: Vec::with_capacity(prims),
            parts: Vec::with_capacity(4),
            mode: None,
            persp: false,
        }
    }

    /// The surface to draw on. `Some` writes `MODE` at the start of every
    /// frame, outside any scene, where the specification allows it — every
    /// frame, so a board reset or a harness scenario between two frames
    /// cannot leave the game drawing at the wrong scale. `None` (the
    /// default) is VGA without the write, for a board whose `CAPS` lacks
    /// [`crate::regs::CAPS_QVGA`]: there the write is an error.
    pub fn set_mode(&mut self, mode: Option<Mode>) {
        self.mode = mode;
    }

    /// The surface frames are drawn on.
    pub fn mode(&self) -> Mode {
        self.mode.unwrap_or_default()
    }

    /// Draw textured triangles perspective-correct (xa's `TRI` bit 6), which
    /// tang cannot: off by default, which is tang's affine picture.
    ///
    /// Through [`crate::Xa`], q comes from the engine's w
    /// ([`translate_q`](Self::translate_q)). Over tang's words alone there is
    /// no w, but they carry the console's depth, and the console defines
    /// that as linear in 1/w: `gte` writes
    /// `z = 65535 − near·65536 / w`. So `65535 − z` is proportional to 1/w,
    /// and normalising it per triangle the way xa's model does
    /// (`gpu_model.py`'s `tri_words`, the largest q exactly 65535) needs
    /// neither w nor the near plane. Only a triangle with Z has a depth to
    /// read; one without stays affine, and so does one whose three depths
    /// are equal, which perspective would not change.
    ///
    /// The precision is z's: far away, where `65535 − z` is a few units, the
    /// ratio between a triangle's corners is coarse — on triangles a few
    /// pixels across. From w, a frame of demo3d differs from this in a few
    /// hundred scattered pixels; the words are the same shape.
    pub fn set_perspective(&mut self, on: bool) {
        self.persp = on;
    }

    pub fn perspective(&self) -> bool {
        self.persp
    }

    /// Translates one frame. `out` is appended to.
    pub fn translate(&mut self, tang: &[u32], out: &mut Vec<u32>) -> Stats {
        self.translate_q(tang, None, out)
    }

    /// Translates one frame with each `TRI`'s q given, in the order the
    /// frame's `TRI`s come, rather than derived from its depth: the q the
    /// [`crate::Xa`] backend computed from the true w (see [`q_from_w`]).
    /// `[0; 3]` is a triangle drawn affine. With perspective off, `qs` is
    /// not read.
    pub fn translate_q(
        &mut self,
        tang: &[u32],
        qs: Option<&[[u16; 3]]>,
        out: &mut Vec<u32>,
    ) -> Stats {
        translate_with(self, tang, qs, out)
    }
}

fn translate_with(
    tr: &mut Translator,
    tang: &[u32],
    qs: Option<&[[u16; 3]]>,
    out: &mut Vec<u32>,
) -> Stats {
    let Translator {
        prims_words,
        prims,
        parts,
        mode: mode_write,
        persp,
    } = tr;
    let (mode_write, persp) = (*mode_write, *persp);
    prims_words.clear();
    prims.clear();
    let start = out.len();
    let mut st = Stats::default();
    let mode = mode_write.unwrap_or_default();
    let scale = mode.scale();
    if let Some(m) = mode_write {
        out.push(REG_WRITE << 24 | REG_MODE << 16 | (m == Mode::Qvga) as u32);
    }
    // Primitives are encoded into `prims_words` and emitted at SWAP, so that
    // the overlay can join the scene and the scene can be split knowing what
    // comes after.
    let mut scene: Option<u32> = None; // the scene's BEGIN_SCENE word
    let mut nth_tri = 0; // which TRI of the frame, for `qs`
    let mut bound: Option<Binding> = None;

    let mut i = 0;
    while i < tang.len() {
        let w = tang[i];
        let op = w >> 24;
        match op {
            UPLOAD => {
                let n = (w & 0xFF_FFFF) as usize;
                let Some(&addr) = tang.get(i + 1) else { break };
                let data = tang.get(i + 2..i + 2 + n).unwrap_or(&[]);
                if TANG_TEX.contains(&addr) && data.len() == n {
                    out.push(w);
                    out.push(addr + TEX_OFFSET);
                    out.extend_from_slice(data);
                } else {
                    st.unknown += 1;
                }
                i += 2 + n;
            }
            CLUT_WRITE => {
                let n = (w & 0x1FF) as usize;
                let end = (i + 1 + n.div_ceil(2)).min(tang.len());
                out.extend_from_slice(&tang[i..end]);
                i = end;
            }
            BEGIN_SCENE => {
                scene = Some(w);
                bound = None;
                i += 1;
            }
            SET_TEX => {
                if let Some(&w1) = tang.get(i + 1) {
                    bound = Some(Binding { w0: w, w1 });
                }
                i += 2;
            }
            TRI => {
                let flags = w >> 16 & 0xFF;
                let per = 1
                    + (flags & F_GOURAUD != 0) as usize
                    + (flags & F_Z != 0) as usize
                    + (flags & F_TEX != 0) as usize;
                let n = 1 + 3 * per;
                let Some(words) = tang.get(i..i + n) else {
                    break;
                };
                i += n;
                let at = prims_words.len();
                let q = if persp && flags & F_TEX != 0 && flags & F_Z != 0 {
                    match qs {
                        Some(qs) => qs
                            .get(nth_tri)
                            .filter(|q| **q != [0; 3])
                            .map(|q| q.map(u32::from)),
                        None => {
                            let z_at = 1 + (flags & F_GOURAUD != 0) as usize;
                            persp_q(core::array::from_fn(|v| words[1 + v * per + z_at] & 0xFFFF))
                        }
                    }
                } else {
                    None
                };
                nth_tri += 1;
                match tri(words, flags, per, mode, q, prims_words) {
                    Some((tiles, corrected)) => {
                        st.persp += corrected as u32;
                        prims.push(Prim {
                            at: at as u32,
                            len: (prims_words.len() - at) as u16,
                            tex: if flags & F_TEX != 0 { bound } else { None },
                            tiles,
                        });
                        st.tris += 1;
                    }
                    None => {
                        prims_words.truncate(at);
                        st.guard_dropped += 1;
                    }
                }
            }
            END_SCENE => i += 1,
            T_FILL_RECT => {
                let (Some(&xy), Some(&wh)) = (tang.get(i + 1), tang.get(i + 2)) else {
                    break;
                };
                i += 3;
                let (x, y) = ((xy & 0xFFFF) as i32, (xy >> 16) as i32);
                let (rw, rh) = ((wh & 0xFFFF) as i32, (wh >> 16) as i32);
                if rw == 0 || rh == 0 {
                    continue;
                }
                let (x0, y0) = (x * scale, y * scale);
                let (x1, y1) = ((x + rw) * scale - 1, (y + rh) * scale - 1);
                let at = prims_words.len();
                prims_words.push(X_RECT << 24 | (w & 0xFFFF));
                prims_words.push((y0 as u32) << 16 | x0 as u32);
                prims_words.push((y1 as u32) << 16 | x1 as u32);
                prims.push(Prim {
                    at: at as u32,
                    len: 3,
                    tex: None,
                    tiles: clamp_tiles(mode, x0, y0, x1, y1),
                });
                st.rects += 1;
            }
            SWAP => {
                emit_scene(scene.take(), prims, prims_words, parts, out, &mut st);
                prims.clear();
                prims_words.clear();
                out.push(SWAP << 24);
                i += 1;
            }
            _ => {
                st.unknown += 1;
                i += 1;
            }
        }
    }
    // A frame cut short of its SWAP still draws what it had.
    if !prims.is_empty() || scene.is_some() {
        emit_scene(scene, prims, prims_words, parts, out, &mut st);
    }
    st.words = (out.len() - start) as u32;
    st
}

/// One tang `TRI` in xa's words: coordinates scaled, colour gains an alpha,
/// Z gains a (zero) q. Returns the tiles it covers, or `None` (and writes a
/// partial primitive the caller truncates) when a vertex is past the band.
fn tri(
    words: &[u32],
    flags: u32,
    per: usize,
    mode: Mode,
    // q per vertex, when the triangle is drawn perspective-correct.
    q: Option<[u32; 3]>,
    out: &mut Vec<u32>,
) -> Option<(Option<Tiles>, bool)> {
    let scale = mode.scale();
    out.push(words[0] | if q.is_some() { F_PERSP << 16 } else { 0 });
    let (mut lx, mut ly, mut hx, mut hy) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
    for v in 0..3 {
        let base = 1 + v * per;
        let xy = words[base];
        let x = (xy & 0xFFFF) as u16 as i16 as i32 * scale;
        let y = (xy >> 16) as u16 as i16 as i32 * scale;
        if x < GUARD_X.0 || x > GUARD_X.1 || y < GUARD_Y.0 || y > GUARD_Y.1 {
            return None;
        }
        lx = lx.min(x);
        ly = ly.min(y);
        hx = hx.max(x);
        hy = hy.max(y);
        out.push((y as u16 as u32) << 16 | x as u16 as u32);
        let mut k = base + 1;
        if flags & F_GOURAUD != 0 {
            out.push(0xFF00_0000 | (words[k] & 0xFF_FFFF));
            k += 1;
        }
        let qv = q.map_or(0, |q| q[v]);
        if flags & F_Z != 0 {
            out.push(qv << 16 | words[k] & 0xFFFF);
            k += 1;
        }
        if flags & F_TEX != 0 {
            let uv = words[k];
            out.push(match q {
                Some(_) => {
                    let s = |t: u32| (t * qv + 32768) >> 16;
                    s(uv >> 16) << 16 | s(uv & 0xFFFF)
                }
                None => uv,
            });
        }
    }
    let tiles = clamp_tiles(mode, lx >> 4, ly >> 4, hx >> 4, hy >> 4);
    Some((tiles, q.is_some()))
}

/// xa's q for three tang depths: `r = 65535 − z` is proportional to 1/w,
/// and `q = max(1, round(65535 · r / max r))` — `gpu_model.py`'s rule,
/// rounding half to even as Python's `round` does. `None` when the three
/// are equal: the triangle is affine already.
fn persp_q(z: [u32; 3]) -> Option<[u32; 3]> {
    if z[0] == z[1] && z[1] == z[2] {
        return None;
    }
    // ≥ 1: gte clamps z to 0..=65534.
    let r = z.map(|z| 65535 - z.min(65534));
    let max = r[0].max(r[1]).max(r[2]);
    Some(r.map(|r| q_of(65535 * r as u64, max as u64)))
}

/// xa's q for a triangle's three w: `q = max(1, round(65535 · w_min / w))`,
/// which is `gpu_model.py`'s `round(65535 · (1/w) / max(1/w))` in integers
/// (half to even, as Python rounds). `[0; 3]`, affine, when the three are
/// equal and perspective would change nothing.
pub fn q_from_w(w: [u32; 3]) -> [u16; 3] {
    if w[0] == w[1] && w[1] == w[2] {
        return [0; 3];
    }
    let w = w.map(|w| w.max(1) as u64);
    let min = w[0].min(w[1]).min(w[2]);
    w.map(|w| q_of(65535 * min, w) as u16)
}

/// `max(1, round(n / d))`, half to even.
fn q_of(n: u64, d: u64) -> u32 {
    let (q, rem) = (n / d, n % d);
    let up = 2 * rem > d || (2 * rem == d && q & 1 == 1);
    (q + up as u64).max(1) as u32
}

fn clamp_tiles(mode: Mode, x0: i32, y0: i32, x1: i32, y1: i32) -> Option<Tiles> {
    let (w, h) = mode.size();
    if x1 < 0 || y1 < 0 || x0 >= w || y0 >= h {
        return None;
    }
    let c = |v: i32, hi: i32| (v.clamp(0, hi - 1) / 32) as u8;
    Some((c(x0, w), c(y0, h), c(x1, w), c(y1, h)))
}

/// Emits the scene, split where a limit would be passed.
fn emit_scene(
    begin: Option<u32>,
    prims: &[Prim],
    words: &[u32],
    parts: &mut Vec<usize>,
    out: &mut Vec<u32>,
    st: &mut Stats,
) {
    // A frame without a scene (it has none in Kessel3D, but a word stream
    // could) still needs one to draw its rectangles in.
    let begin = begin.unwrap_or(BEGIN_SCENE << 24);

    // Plan the parts first: each part's flags depend on whether one follows.
    parts.clear(); // start index of each part
    {
        let mut count = 0u32;
        let mut table: Vec<Binding> = Vec::new();
        let mut tiles = [0u16; TILES_X * TILES_Y];
        parts.push(0);
        for (k, p) in prims.iter().enumerate() {
            let new_binding = p.tex.is_some_and(|b| !table.contains(&b));
            let tile_full = p.tiles.is_some_and(|(x0, y0, x1, y1)| {
                (y0 as usize..=y1 as usize).any(|ty| {
                    (x0 as usize..=x1 as usize).any(|tx| tiles[ty * TILES_X + tx] >= TILE_MAX)
                })
            });
            if count == SCENE_MAX || (new_binding && table.len() == TABLE) || tile_full {
                parts.push(k);
                count = 0;
                table.clear();
                tiles = [0; TILES_X * TILES_Y];
            }
            count += 1;
            if let Some(b) = p.tex {
                if !table.contains(&b) {
                    table.push(b);
                }
            }
            if let Some((x0, y0, x1, y1)) = p.tiles {
                for ty in y0 as usize..=y1 as usize {
                    for tx in x0 as usize..=x1 as usize {
                        tiles[ty * TILES_X + tx] += 1;
                    }
                }
            }
        }
    }

    for (n, &first) in parts.iter().enumerate() {
        let last = n + 1 == parts.len();
        let end = parts.get(n + 1).copied().unwrap_or(prims.len());
        // The first part keeps the frame's clear; later ones start from the
        // picture and Z so far. Every part but the last writes its Z back.
        let mut b = if n == 0 { begin } else { BEGIN_SCENE << 24 };
        if !last {
            b |= SCENE_WRITE_Z << 16;
        }
        out.push(b);
        let mut table: Vec<Binding> = Vec::new();
        let mut current: Option<usize> = None;
        for p in &prims[first..end] {
            if let Some(binding) = p.tex {
                let idx = match table.iter().position(|t| *t == binding) {
                    Some(i) => i,
                    None => {
                        table.push(binding);
                        table.len() - 1
                    }
                };
                if current != Some(idx) {
                    binding.xa(idx, out);
                    current = Some(idx);
                }
            }
            let at = p.at as usize;
            out.extend_from_slice(&words[at..at + p.len as usize]);
        }
        out.push(END_SCENE << 24);
        st.scenes += 1;
    }
}
