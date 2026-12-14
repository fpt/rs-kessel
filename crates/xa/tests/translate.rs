//! The translation over tang words built with kessel-3d's own encoders, so
//! each case is a frame the engine could have produced.

use kessel_3d::cmd::{self, TexState, TriVertex};
use kessel_xa::{translate, Mode, Translator, TEX_OFFSET};

fn v(x: i16, y: i16) -> TriVertex {
    TriVertex {
        x: x * 16,
        y: y * 16,
        rgb: [10, 20, 30],
        z: 0x1234,
        u: 64,
        v: 128,
    }
}

fn frame(body: impl FnOnce(&mut Vec<u32>)) -> Vec<u32> {
    let mut t = vec![];
    cmd::begin_scene(&mut t, cmd::SCENE_CLEAR | cmd::SCENE_CLEAR_Z, 0x1111);
    body(&mut t);
    cmd::end_scene(&mut t);
    t
}

fn ops(words: &[u32]) -> Vec<u32> {
    // Walk xa words by opcode, for structure checks.
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        let op = w >> 24;
        out.push(op);
        i += match op {
            0x04 => 2 + (w & 0xFF_FFFF) as usize,
            0x28 => 1 + ((w & 0x1FF) as usize).div_ceil(2),
            0x21 => 3,
            0x24 => 3,
            0x20 => {
                let f = w >> 16;
                1 + 3 * (1 + (f & 1) + (f >> 3 & 1) + (f >> 1 & 1)) as usize
            }
            _ => 1,
        };
    }
    out
}

#[test]
fn a_frame_keeps_its_shape_with_the_overlay_inside_the_scene() {
    let tex = TexState {
        fmt: cmd::TEX_4BPP,
        clut_off: 0x30,
        wl: 4,
        hl: 3,
        base: 0xA_0000 + 0x2000,
    };
    let mut t = vec![];
    cmd::upload(&mut t, tex.base, &[0xDEAD_BEEF; 16]);
    cmd::clut_write(&mut t, 0, &[0x1234; 256]);
    t.extend(frame(|t| {
        cmd::set_tex(t, &tex);
        cmd::tri(
            t,
            cmd::FLAG_TEX | cmd::FLAG_Z | cmd::FLAG_GOURAUD,
            0,
            &[v(0, 0), v(10, 0), v(0, 10)],
        );
        cmd::tri(t, cmd::FLAG_Z, 0xF800, &[v(5, 5), v(20, 5), v(5, 20)]);
    }));
    cmd::fill_rect(&mut t, 3, 4, 5, 1, 0x07E0);
    cmd::swap(&mut t);

    let mut x = vec![];
    let st = translate(&t, &mut x);
    assert_eq!(
        (st.tris, st.rects, st.scenes, st.guard_dropped, st.unknown),
        (2, 1, 1, 0, 0)
    );
    assert_eq!(
        ops(&x),
        [0x04, 0x28, 0x25, 0x21, 0x20, 0x20, 0x24, 0x26, 0x03]
    );
    assert_eq!(st.words as usize, x.len());

    // UPLOAD lands in xa's texture memory, data unchanged.
    assert_eq!(x[1], tex.base + TEX_OFFSET);
    assert_eq!(x[2], 0xDEAD_BEEF);
    // BEGIN_SCENE keeps the clear (one scene: nothing to write back).
    let b = x.iter().position(|w| w >> 24 == 0x25).unwrap();
    assert_eq!(x[b], 0x25 << 24 | 3 << 16 | 0x1111);
    // SET_TEX: entry 0, CLUT offset and base in word 1, 4bpp 16×8 in word 2.
    assert_eq!(
        &x[b + 1..b + 4],
        &[
            0x21 << 24,
            0x30 << 24 | (tex.base + TEX_OFFSET),
            2 | 4 << 8 | 3 << 12
        ]
    );
    // TRI: coordinates doubled (12.4), colour gains alpha, Z gains q = 0.
    let tri = &x[b + 4..b + 4 + 13];
    assert_eq!(tri[1], 0 << 16 | 0);
    assert_eq!(tri[2], 0xFF0A_141E);
    assert_eq!(tri[3], 0x1234);
    assert_eq!(tri[4], 128 << 16 | 64);
    assert_eq!(tri[5], (0u32) << 16 | (20 * 16));
    // RECT: integer corners, doubled and inclusive.
    let r = x.iter().position(|w| w >> 24 == 0x24).unwrap();
    assert_eq!(
        &x[r..r + 3],
        &[0x24 << 24 | 0x07E0, 8 << 16 | 6, 9 << 16 | 15]
    );
}

#[test]
fn a_triangle_past_xas_guard_band_is_dropped_and_counted() {
    // tang allows −480..+800 logical; xa at 2× allows −320..+639 × −240..+479.
    let t = frame(|t| {
        cmd::tri(t, 0, 0xFFFF, &[v(-400, 0), v(10, 0), v(0, 10)]);
        cmd::tri(t, 0, 0xFFFF, &[v(-300, -200), v(639, 0), v(0, 479)]);
    });
    let mut x = vec![];
    let st = translate(&t, &mut x);
    assert_eq!((st.tris, st.guard_dropped), (1, 1));
}

#[test]
fn a_scene_past_4096_primitives_is_split_and_keeps_its_z() {
    let t = frame(|t| {
        for k in 0..5000 {
            let o = (k % 300) as i16;
            cmd::tri(t, cmd::FLAG_Z, 0xFFFF, &[v(o, 0), v(o + 1, 0), v(o, 1)]);
        }
    });
    let mut x = vec![];
    let st = translate(&t, &mut x);
    assert_eq!((st.tris, st.scenes), (5000, 2));
    let begins: Vec<u32> = x.iter().copied().filter(|w| w >> 24 == 0x25).collect();
    // First: clear, Z from far, write Z back. Second: neither clears, Z read.
    assert_eq!(begins, [0x25 << 24 | 7 << 16 | 0x1111, 0x25 << 24]);
    assert_eq!(x.iter().filter(|w| *w >> 24 == 0x26).count(), 2);
}

#[test]
fn more_than_64_textures_split_the_scene() {
    let t = frame(|t| {
        for k in 0..70u32 {
            let tex = TexState {
                fmt: cmd::TEX_4BPP,
                clut_off: 0,
                wl: 3,
                hl: 3,
                base: 0xA_0000 + 8 * k,
            };
            cmd::set_tex(t, &tex);
            cmd::tri(t, cmd::FLAG_TEX, 0, &[v(0, 0), v(8, 0), v(0, 8)]);
        }
    });
    let mut x = vec![];
    let st = translate(&t, &mut x);
    assert_eq!(st.scenes, 2);
    // Each part numbers its table from 0.
    let idx: Vec<u32> = x
        .iter()
        .copied()
        .filter(|w| w >> 24 == 0x21)
        .map(|w| w >> 16 & 63)
        .collect();
    assert_eq!(idx.len(), 70);
    assert_eq!(idx[63], 63);
    assert_eq!(idx[64], 0);
}

#[test]
fn a_crowded_tile_splits_the_scene() {
    let mut t = frame(|_| {});
    for _ in 0..1100 {
        cmd::fill_rect(&mut t, 0, 0, 2, 2, 0xFFFF); // all in tile (0, 0)
    }
    cmd::swap(&mut t);
    let mut x = vec![];
    let st = translate(&t, &mut x);
    assert_eq!((st.rects, st.scenes), (1100, 2));
}

fn translate_in(mode: Option<Mode>, t: &[u32]) -> (Vec<u32>, kessel_xa::Stats) {
    let mut tr = Translator::new();
    tr.set_mode(mode);
    let mut x = vec![];
    let st = tr.translate(t, &mut x);
    (x, st)
}

#[test]
fn qvga_writes_its_mode_first_and_draws_at_one_to_one() {
    let mut t = frame(|t| {
        cmd::tri(t, cmd::FLAG_Z, 0xF800, &[v(5, 5), v(319, 5), v(5, 239)]);
    });
    cmd::fill_rect(&mut t, 3, 4, 5, 1, 0x07E0);
    cmd::swap(&mut t);

    let (x, st) = translate_in(Some(Mode::Qvga), &t);
    assert_eq!((st.tris, st.rects, st.scenes), (1, 1, 1));
    assert_eq!(st.words as usize, x.len());
    // REG_WRITE 28 = 1, before anything else: outside the scene.
    assert_eq!(x[0], 0x09 << 24 | 28 << 16 | 1);
    assert_eq!(ops(&x), [0x09, 0x25, 0x20, 0x24, 0x26, 0x03]);
    // TRI: tang's 12.4 coordinates, unscaled.
    let tri = &x[2..2 + 7];
    assert_eq!(tri[1], ((5 * 16) << 16) | (5 * 16));
    assert_eq!(tri[3], ((5 * 16) << 16) | (319 * 16));
    assert_eq!(tri[5], ((239 * 16) << 16) | (5 * 16));
    // RECT: integer corners, inclusive, unscaled.
    let r = x.iter().position(|w| w >> 24 == 0x24).unwrap();
    assert_eq!(
        &x[r..r + 3],
        &[0x24 << 24 | 0x07E0, 4 << 16 | 3, 4 << 16 | 7]
    );
}

#[test]
fn vga_is_unchanged_and_writes_its_mode_only_when_asked() {
    let mut t = frame(|t| {
        cmd::tri(t, cmd::FLAG_Z, 0xF800, &[v(5, 5), v(20, 5), v(5, 20)]);
    });
    cmd::swap(&mut t);
    let mut plain = vec![];
    translate(&t, &mut plain);
    // No mode: the words every board has drawn, no REG_WRITE.
    assert_eq!(translate_in(None, &t).0, plain);
    // Vga on a board with the register: MODE = 0, then the same words.
    let (x, _) = translate_in(Some(Mode::Vga), &t);
    assert_eq!(x[0], 0x09 << 24 | 28 << 16);
    assert_eq!(&x[1..], &plain[..]);
}

#[test]
fn qvgas_guard_band_keeps_what_vgas_drops() {
    // −400 logical is −800 device px at 2× (past −640) but −400 at 1×.
    let t = frame(|t| {
        cmd::tri(t, 0, 0xFFFF, &[v(-400, 0), v(10, 0), v(0, 10)]);
    });
    assert_eq!(translate_in(None, &t).1.guard_dropped, 1);
    let st = translate_in(Some(Mode::Qvga), &t).1;
    assert_eq!((st.tris, st.guard_dropped), (1, 0));
}

#[test]
fn qvgas_tiles_are_its_own_ten_by_eight() {
    // Two rects, 550 of each: both in QVGA tile (9, 7), so 1,100 there and
    // the scene splits; at 2× they are in VGA tiles (18, 14) and (19, 14),
    // 550 each, under the limit.
    let mut t = frame(|_| {});
    for _ in 0..550 {
        cmd::fill_rect(&mut t, 290, 228, 2, 2, 0xFFFF);
        cmd::fill_rect(&mut t, 310, 228, 2, 2, 0xFFFF);
    }
    cmd::swap(&mut t);
    assert_eq!(translate_in(Some(Mode::Qvga), &t).1.scenes, 2);
    assert_eq!(translate_in(None, &t).1.scenes, 1);
}

fn persp_frame(z: [u16; 3], uv: [(u16, u16); 3]) -> Vec<u32> {
    let mut t = frame(|t| {
        let vs: Vec<TriVertex> = (0..3)
            .map(|k| TriVertex {
                z: z[k],
                u: uv[k].0,
                v: uv[k].1,
                ..v([0, 100, 0][k], [0, 0, 100][k])
            })
            .collect();
        cmd::tri(t, cmd::FLAG_TEX | cmd::FLAG_Z, 0, &[vs[0], vs[1], vs[2]]);
    });
    cmd::swap(&mut t);
    t
}

fn translate_persp(t: &[u32]) -> (Vec<u32>, kessel_xa::Stats) {
    let mut tr = Translator::new();
    tr.set_mode(Some(Mode::Qvga));
    tr.set_perspective(true);
    let mut x = vec![];
    let st = tr.translate(t, &mut x);
    (x, st)
}

#[test]
fn perspective_takes_q_from_the_depth_and_scales_the_texels_by_it() {
    // r = 65535 − z = 1000, 500, 250: 1/w halves twice. The nearest corner
    // gets q = 65535, the others half and a quarter of it, rounded.
    let t = persp_frame([64535, 65035, 65285], [(640, 64), (1280, 64), (640, 1280)]);
    let (x, st) = translate_persp(&t);
    assert_eq!((st.tris, st.persp), (1, 1));
    let b = x.iter().position(|w| w >> 24 == 0x20).unwrap();
    let tri = &x[b..b + 10];
    assert_eq!(tri[0] >> 16 & 0xFF, 0x40 | 0x08 | 0x02);
    let qz: Vec<(u32, u32)> = [2, 5, 8]
        .iter()
        .map(|&k| (tri[k] >> 16, tri[k] & 0xFFFF))
        .collect();
    // 65535/2 = 32767.5 and 65535/4 = 16383.75: half to even, then nearest.
    assert_eq!(qz, [(65535, 64535), (32768, 65035), (16384, 65285)]);
    // {t', s'} = ({v, u} q + 2^15) >> 16.
    let st_ = |k: usize| (tri[k] >> 16, tri[k] & 0xFFFF);
    assert_eq!(
        st_(3),
        ((64 * 65535 + 32768) >> 16, (640 * 65535 + 32768) >> 16)
    );
    assert_eq!(
        st_(6),
        ((64 * 32768 + 32768) >> 16, (1280 * 32768 + 32768) >> 16)
    );
    assert_eq!(
        st_(9),
        ((1280 * 16384 + 32768) >> 16, (640 * 16384 + 32768) >> 16)
    );
}

#[test]
fn perspective_leaves_a_flat_on_triangle_and_the_word_count_alone() {
    // Equal depths: perspective would change nothing, so it stays affine and
    // its words are the affine translation's.
    let t = persp_frame([40000; 3], [(640, 64), (1280, 64), (640, 1280)]);
    let (x, st) = translate_persp(&t);
    assert_eq!(st.persp, 0);
    assert_eq!(x, translate_in(Some(Mode::Qvga), &t).0);
    // A corrected triangle is no longer: {q, z} replaces {0, z}.
    let t = persp_frame([100, 200, 300], [(0, 0); 3]);
    assert_eq!(
        translate_persp(&t).0.len(),
        translate_in(Some(Mode::Qvga), &t).0.len()
    );
}

#[test]
fn perspective_needs_a_depth_to_read() {
    // Textured without Z: no depth, so affine.
    let mut t = frame(|t| {
        cmd::tri(t, cmd::FLAG_TEX, 0, &[v(0, 0), v(10, 0), v(0, 10)]);
    });
    cmd::swap(&mut t);
    let (x, st) = translate_persp(&t);
    assert_eq!(st.persp, 0);
    assert_eq!(x, translate_in(Some(Mode::Qvga), &t).0);
}
