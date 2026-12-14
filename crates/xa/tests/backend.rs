//! The xa backend driven through the trait, as the engine drives it.

use kessel_3d::{Accelerator, Material, TexKey, Vertex};
use kessel_xa::{q_from_w, Mode, Xa};

fn vert(x: i16, y: i16, w: u32) -> Vertex {
    Vertex {
        x: x * 16,
        y: y * 16,
        z: 1000,
        w,
        rgb: [128; 3],
        u: 640,
        v: 1280,
    }
}

const KEY: TexKey = TexKey {
    tile: 0,
    wl: 3,
    hl: 3,
    bank: 0,
};

/// The TRIs of an xa frame: (flags, words).
fn tris(words: &[u32]) -> Vec<(u32, Vec<u32>)> {
    let mut out = vec![];
    let mut i = 0;
    while i < words.len() {
        let w = words[i];
        let n = match w >> 24 {
            0x04 => 2 + (w & 0xFF_FFFF) as usize,
            0x28 => 1 + ((w & 0x1FF) as usize).div_ceil(2),
            0x21 | 0x24 => 3,
            0x20 => {
                let f = w >> 16;
                let n = 1 + 3 * (1 + (f & 1) + (f >> 3 & 1) + (f >> 1 & 1)) as usize;
                out.push((f & 0xFF, words[i..i + n].to_vec()));
                n
            }
            _ => 1,
        };
        i += n;
    }
    out
}

#[test]
fn q_from_w_is_the_models_rounding() {
    // q = round(65535 · w_min / w), half to even; the nearest is 65535.
    assert_eq!(q_from_w([100, 200, 400]), [65535, 32768, 16384]);
    assert_eq!(q_from_w([300, 100, 300]), [21845, 65535, 21845]);
    // Equal w: affine.
    assert_eq!(q_from_w([500; 3]), [0; 3]);
    // Never 0, however far.
    assert_eq!(q_from_w([1, 1, u32::MAX])[2], 1);
}

#[test]
fn each_tri_gets_its_own_q_past_untextured_ones() {
    let mut xa = Xa::with_capacity(16, 1024);
    xa.translator_mut().set_mode(Some(Mode::Qvga));
    xa.translator_mut().set_perspective(true);
    xa.palette(&[(10, 20, 30); 256]);
    xa.texture(KEY, &|_| [0x12; 32]);
    xa.begin(0);
    let flat = Material::default();
    let tex = Material {
        tex: Some(KEY),
        blend: None,
    };
    xa.tri(&[vert(0, 0, 50), vert(9, 0, 90), vert(0, 9, 70)], flat);
    xa.tri(&[vert(0, 0, 100), vert(9, 0, 200), vert(0, 9, 400)], tex);
    xa.tri(&[vert(0, 0, 60), vert(9, 0, 60), vert(0, 9, 60)], flat);
    xa.tri(&[vert(0, 0, 300), vert(9, 0, 100), vert(0, 9, 300)], tex);
    let st = xa.end();
    assert_eq!(st.words as usize, xa.words().len());
    assert_eq!(xa.stats().persp, 2);

    let t = tris(xa.words());
    assert_eq!(t.len(), 4);
    // Untextured: no perspective bit.
    assert_eq!(t[0].0 & 0x40, 0);
    assert_eq!(t[2].0 & 0x40, 0);
    // Textured: bit 6, and each its own triangle's q in {q, z}.
    let q = |tri: &(u32, Vec<u32>)| -> Vec<u32> {
        assert_eq!(tri.0 & 0x40, 0x40);
        // {y,x}, {q,z}, {t',s'} per vertex (neutral colour: no Gouraud).
        [2, 5, 8].iter().map(|&k| tri.1[k] >> 16).collect()
    };
    assert_eq!(q(&t[1]), [65535, 32768, 16384]);
    assert_eq!(q(&t[3]), [21845, 65535, 21845]);
    // {t', s'} = ({v, u} q + 2^15) >> 16.
    assert_eq!(
        t[1].1[3],
        ((1280 * 65535 + 32768) >> 16) << 16 | ((640 * 65535 + 32768) >> 16)
    );
}

#[test]
fn affine_xa_is_the_translation_of_tangs_words() {
    use kessel_3d::Tang;
    let frame = |a: &mut dyn Accelerator| {
        a.palette(&[(200, 100, 50); 256]);
        a.texture(KEY, &|_| [0x34; 32]);
        a.begin(3);
        a.tri(
            &[vert(0, 0, 100), vert(50, 0, 300), vert(0, 50, 200)],
            Material {
                tex: Some(KEY),
                blend: Some(1),
            },
        );
        a.fill(1, 2, 3, 1, 7);
        a.end();
    };
    let mut tang = Tang::new();
    frame(&mut tang);
    let mut xa = Xa::new();
    frame(&mut xa);
    let mut want = vec![];
    kessel_xa::translate(tang.words(), &mut want);
    assert_eq!(xa.words(), &want[..]);
    assert_eq!(xa.tang_words(), tang.words());
}
