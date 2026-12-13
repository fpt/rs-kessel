//! Two jobs:
//!
//! - Puts `link.x` on the linker's search path and rebuilds when it changes.
//!   Cargo does not track a file named only in a `-T` flag, so without this
//!   an edit to the memory map links against the stale one.
//! - Compiles the built-in demos from `games/` with kessel-vm's own compiler
//!   (the host build of the crate the firmware links without `std`), so the
//!   ROM in flash is byte for byte what `kessel run` would load.

use std::{env, fs, path::PathBuf};

use kessel_vm::VmConsole;

/// The built-in ROMs; the first runs at power-on.
const DEMOS: [&str; 2] = ["demo3d", "gates"];

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("link.x", out.join("link.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=link.x");

    let games = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../games");
    let games = games.canonicalize().expect("games/ next to firmware/");
    println!("cargo:rerun-if-changed={}", games.display());

    let mut console = VmConsole::new();
    console.set_root(Some(games.clone()));
    let mut table = String::from("pub static DEMOS: &[(&str, &[u8], u8)] = &[\n");
    for name in DEMOS {
        let file = format!("{name}.lua");
        let built = console
            .assemble(&file)
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        if !built.ok() {
            panic!("{file} does not compile: {:?}", built.diagnostics);
        }
        console
            .load_rom(&file)
            .unwrap_or_else(|e| panic!("{file}: {e}"));
        let mode = console.video_mode().code();
        let rom = out.join(format!("{name}.rom"));
        fs::write(&rom, &built.rom).unwrap();
        table += &format!(
            "    ({name:?}, include_bytes!({:?}), {mode}),\n",
            rom.display().to_string()
        );
        // Rebuild when a game or anything it includes changes.
        println!("cargo:rerun-if-changed={}", games.join(&file).display());
    }
    table += "];\n";
    fs::write(out.join("demos.rs"), table).unwrap();
}
