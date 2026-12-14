//! Compiles demo3d from `games/`, as `firmware/build.rs` does for the board.

use std::{env, fs, path::PathBuf};

use kessel_vm::VmConsole;

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    let games = PathBuf::from(env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("../../games");
    let games = games.canonicalize().expect("games/ two levels up");
    println!("cargo:rerun-if-changed={}", games.display());
    let mut console = VmConsole::new();
    console.set_root(Some(games));
    let built = console.assemble("demo3d.lua").expect("demo3d.lua");
    assert!(
        built.ok(),
        "demo3d.lua does not compile: {:?}",
        built.diagnostics
    );
    fs::write(out.join("demo3d.rom"), &built.rom).unwrap();
}
