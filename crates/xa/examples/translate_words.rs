//! `cargo run -p kessel-xa --example translate_words -- IN.words OUT.words`
//!
//! Translates a frame dumped by `kessel shot --words` (tang's words,
//! little-endian `u32`s) into xa's, so xa's own model can draw it:
//! `tools/xa_render.py OUT.words out.ppm`.

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [input, output] = args.as_slice() else {
        eprintln!("usage: translate_words IN.words OUT.words");
        std::process::exit(2);
    };
    let bytes = std::fs::read(input).expect("read");
    let tang: Vec<u32> = bytes
        .chunks_exact(4)
        .map(|c| u32::from_le_bytes(c.try_into().unwrap()))
        .collect();
    let mut xa = Vec::new();
    let st = kessel_xa::translate(&tang, &mut xa);
    let out: Vec<u8> = xa.iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(output, out).expect("write");
    eprintln!("{output}: {st:?}");
}
