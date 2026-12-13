//! `elf2uf2 [--family NAME|0xID] IN.elf OUT.uf2`
//!
//! Packs an RP2350 ELF into a UF2 for the BOOTSEL drive, refusing an image the
//! boot ROM would not run. The family defaults to `rp2350-arm-s`.

use std::process::ExitCode;

fn main() -> ExitCode {
    let mut family = kessel_uf2::FAMILY_RP2350_ARM_S;
    let mut paths = Vec::new();
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        if a == "--family" {
            let Some(f) = args.next().as_deref().and_then(kessel_uf2::family_by_name) else {
                eprintln!("elf2uf2: --family takes rp2350-arm-s, rp2350-arm-ns, rp2350-riscv, absolute, data or 0xID");
                return ExitCode::from(2);
            };
            family = f;
        } else {
            paths.push(a);
        }
    }
    let [input, output] = paths.as_slice() else {
        eprintln!("usage: elf2uf2 [--family NAME|0xID] IN.elf OUT.uf2");
        return ExitCode::from(2);
    };

    let elf = match std::fs::read(input) {
        Ok(b) => b,
        Err(e) => {
            eprintln!("elf2uf2: {input}: {e}");
            return ExitCode::FAILURE;
        }
    };
    let packed = match kessel_uf2::elf_to_uf2(&elf, family) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("elf2uf2: {input}: {e}");
            return ExitCode::FAILURE;
        }
    };
    if let Err(e) = std::fs::write(output, &packed.uf2) {
        eprintln!("elf2uf2: {output}: {e}");
        return ExitCode::FAILURE;
    }
    let boot = if packed.image.flags != 0 {
        format!(", {} (block at 0x{:08x})", packed.image, packed.block_at)
    } else {
        String::new()
    };
    println!(
        "{output}: {} blocks, {} 0x{:08x}..0x{:08x} ({} bytes){boot}",
        packed.blocks,
        packed.region.name,
        packed.start,
        packed.end,
        packed.end - packed.start,
    );
    ExitCode::SUCCESS
}
