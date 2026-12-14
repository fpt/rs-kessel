//! `cargo run -p kessel-xa --example translate_words -- [--qvga] [--persp] IN.words OUT.words`
//!
//! Translates a frame dumped by `kessel shot --words` (tang's words,
//! little-endian `u32`s) into xa's, so xa's own model can draw it:
//! `tools/xa_render.py OUT.words out.ppm`. `--qvga` draws on xa's 320×240
//! surface (`REG_WRITE` 28 first) instead of 640×480; `--persp` draws
//! textured faces perspective-correct.

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| {
        let at = args.iter().position(|a| a == name);
        at.map(|i| args.remove(i)).is_some()
    };
    let (qvga, persp) = (flag("--qvga"), flag("--persp"));
    let [input, output] = args.as_slice() else {
        eprintln!("usage: translate_words [--qvga] [--persp] IN.words OUT.words");
        std::process::exit(2);
    };
    let bytes = std::fs::read(input).expect("read");
    let tang: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let mut xa = Vec::new();
    let mut tr = kessel_xa::Translator::new();
    tr.set_mode(qvga.then_some(kessel_xa::Mode::Qvga));
    tr.set_perspective(persp);
    let st = tr.translate(&tang, &mut xa);
    let out: Vec<u8> = xa.iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(output, out).expect("write");
    eprintln!("{output}: {st:?}");
}
