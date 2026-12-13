//! The built-in ROMs: games from `games/`, compiled on the PC by `build.rs`
//! with the same compiler `kessel` uses. The first is what runs at power-on.
//!
//! Each is `(name, ROM bytes, VideoMode code)`.

include!(concat!(env!("OUT_DIR"), "/demos.rs"));
