//! Puts `link.x` on the linker's search path and rebuilds when it changes.
//! Cargo does not track a file named only in a `-T` flag, so without this an
//! edit to the memory map links against the stale one.

use std::{env, fs, path::PathBuf};

fn main() {
    let out = PathBuf::from(env::var_os("OUT_DIR").unwrap());
    fs::copy("link.x", out.join("link.x")).unwrap();
    println!("cargo:rustc-link-search={}", out.display());
    println!("cargo:rerun-if-changed=link.x");
}
