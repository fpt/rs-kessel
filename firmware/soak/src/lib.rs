//! Nothing to link: the soak test is `tests/heap.rs`. A crate needs a target,
//! and this one holds the ROM the build script compiled.

/// demo3d, compiled from `games/` by the same compiler `kessel run` uses —
/// byte for byte the ROM the firmware boots into.
pub static DEMO3D: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/demo3d.rom"));
