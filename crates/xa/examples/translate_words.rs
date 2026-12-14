//! `cargo run -p kessel-xa --example translate_words -- [--qvga] IN.words OUT.words`
//!
//! Translates a frame dumped by `kessel shot --words` (tang's words,
//! little-endian `u32`s) into xa's, so xa's own model can draw it:
//! `tools/xa_render.py OUT.words out.ppm`. `--qvga` draws on xa's 320×240
//! surface (`REG_WRITE` 28 first) instead of 640×480.

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let qvga = args.first().is_some_and(|a| a == "--qvga");
    if qvga {
        args.remove(0);
    }
    let [input, output] = args.as_slice() else {
        eprintln!("usage: translate_words [--qvga] IN.words OUT.words");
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
    let st = tr.translate(&tang, &mut xa);
    let out: Vec<u8> = xa.iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(output, out).expect("write");
    eprintln!("{output}: {st:?}");
}
