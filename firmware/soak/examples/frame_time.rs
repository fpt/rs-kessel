//! `cargo run --release --example frame_time` (in `firmware/soak`)
//!
//! Where a demo3d frame's time goes, scene by scene, with the VM built as
//! the board builds it and xa's backend in the scene (QVGA, perspective):
//! the VM itself, `draw3d` (the engine's transform/light/clip), `submit`,
//! the overlay scan, and the backend's `end` (the translation).
//!
//! The PC is not the RP2350 — no flash cache to miss, and 64-bit division
//! in hardware rather than a library call — so these are proportions to
//! compare with the board's own (`game`'s `timing`), not its numbers.

use std::sync::OnceLock;
use std::time::Instant;

use kessel_vm::device::VideoMode;
use kessel_vm::vm::{cap, Vm};
use kessel_xa::{Mode, Xa};

static START: OnceLock<Instant> = OnceLock::new();

/// Nanoseconds, wrapping at 32 bits (4 s: far more than a frame).
fn clock() -> u32 {
    START.get_or_init(Instant::now).elapsed().as_nanos() as u32
}

fn main() {
    let mut vm = Box::new(Vm::new());
    vm.load_rom(kessel_firmware_soak::DEMO3D, VideoMode::Kessel3D);
    let scene = vm.devices.scene3d_mut().unwrap();
    scene.set_backend(Box::new(Xa::with_capacity(1024, 8192)));
    let tr = scene.backend_mut::<Xa>().unwrap().translator_mut();
    tr.set_mode(Some(Mode::Qvga));
    tr.set_perspective(true);
    scene.set_clock(Some(clock));

    const SCENE: u32 = 600;
    // Skip each scene's first 60 frames: its fade-in.
    const SKIP: u32 = 60;
    let names = ["logo", "tunnel", "room", "city"];
    println!(
        "{:<7} {:>5} {:>5} {:>6} {:>8} {:>8} {:>8} {:>8} {:>8} {:>8}   µs a frame, mean",
        "scene", "tris", "draws", "ops", "total", "vm", "draw3d", "submit", "overlay", "end"
    );
    for name in names {
        // tris, draws, total, vm, draw3d, submit, overlay, end, VM instructions
        let mut sum = [0u64; 9];
        for f in 0..SCENE {
            let ops0 = vm.cycle;
            let t0 = clock();
            vm.run_frame(0u8, cap());
            let total = clock().wrapping_sub(t0);
            assert!(vm.fault.is_none(), "{:?}", vm.fault);
            if f < SKIP {
                continue;
            }
            let sc = vm.devices.scene3d().unwrap();
            let t = sc.timing();
            let tris = sc.backend::<Xa>().unwrap().stats().tris;
            let parts = t.draw + t.submit + t.overlay + t.end;
            let row = [
                tris,
                t.draws,
                total,
                total.saturating_sub(parts),
                t.draw,
                t.submit,
                t.overlay,
                t.end,
                (vm.cycle - ops0) as u32,
            ];
            for (acc, v) in sum.iter_mut().zip(row) {
                *acc += v as u64;
            }
        }
        let n = (SCENE - SKIP) as u64;
        let us = |ns: u64| ns as f64 / n as f64 / 1000.0;
        println!(
            "{:<7} {:>5} {:>5} {:>6} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1} {:>8.1}",
            name,
            sum[0] / n,
            sum[1] / n,
            sum[8] / n,
            us(sum[2]),
            us(sum[3]),
            us(sum[4]),
            us(sum[5]),
            us(sum[6]),
            us(sum[7]),
        );
    }
}
