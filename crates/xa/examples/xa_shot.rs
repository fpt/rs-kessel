//! `cargo run -p kessel-xa --example xa_shot -- GAME.lua FRAMES OUT.words [--vga] [--affine]`
//!
//! Runs a Kessel3D game the way the RP2350 firmware does — the scene's
//! backend is [`kessel_xa::Xa`], so the textured faces get their q from the
//! engine's w — and writes the last frame's xa words (little-endian `u32`s,
//! textures re-sent so the frame stands alone) for xa's own model:
//! `tools/xa_render.py OUT.words out.ppm`. QVGA with perspective, the
//! firmware's defaults, unless told otherwise.

use std::path::Path;

use kessel_vm::device::VideoMode;
use kessel_vm::vm::{cap, Vm};
use kessel_vm::VmConsole;
use kessel_xa::{Mode, Xa};

fn main() {
    let mut args: Vec<String> = std::env::args().skip(1).collect();
    let mut flag = |name: &str| {
        let at = args.iter().position(|a| a == name);
        at.map(|i| args.remove(i)).is_some()
    };
    let (vga, affine) = (flag("--vga"), flag("--affine"));
    let [game, frames, output] = args.as_slice() else {
        eprintln!("usage: xa_shot GAME.lua FRAMES OUT.words [--vga] [--affine]");
        std::process::exit(2);
    };
    let frames: u32 = frames.parse().expect("FRAMES");
    let game = Path::new(game).canonicalize().expect("GAME.lua");

    let mut console = VmConsole::new();
    console.set_root(game.parent().map(Path::to_path_buf));
    let name = game.file_name().unwrap().to_str().unwrap();
    let built = console.assemble(name).expect("read");
    assert!(built.ok(), "{name}: {:?}", built.diagnostics);

    let mut vm = Box::new(Vm::new());
    vm.load_rom(&built.rom, VideoMode::Kessel3D);
    let scene = vm.devices.scene3d_mut().expect("a Kessel3D game");
    scene.set_backend(Box::new(Xa::new()));
    let tr = scene.backend_mut::<Xa>().unwrap().translator_mut();
    tr.set_mode(Some(if vga { Mode::Vga } else { Mode::Qvga }));
    tr.set_perspective(!affine);

    for n in 0..frames {
        if n + 1 == frames {
            vm.devices.invalidate_gpu_textures();
        }
        vm.run_frame(0u8, cap());
        if let Some(f) = &vm.fault {
            panic!("frame {n}: {f}");
        }
    }
    let scene = vm.devices.scene3d().unwrap();
    let out: Vec<u8> = scene.words().iter().flat_map(|w| w.to_le_bytes()).collect();
    std::fs::write(output, out).expect("write");
    eprintln!("{output}: {:?}", scene.backend::<Xa>().unwrap().stats());
}
