//! The packer over ELFs built here, so every case states its own layout.
//!
//! The cases that matter most are the refusals: each is an image that would
//! copy to the BOOTSEL drive without complaint and then not run.

use kessel_uf2::*;

/// A minimal ELF32 LE with one PT_LOAD per `(paddr, bytes)`.
fn elf(segs: &[(u32, &[u8])]) -> Vec<u8> {
    let phoff = 52u32;
    let mut data_off = phoff + 32 * segs.len() as u32;
    let mut out = vec![0u8; 52];
    out[..4].copy_from_slice(b"\x7fELF");
    out[4] = 1; // 32-bit
    out[5] = 1; // little-endian
    out[6] = 1;
    out[0x10..0x12].copy_from_slice(&2u16.to_le_bytes()); // ET_EXEC
    out[0x12..0x14].copy_from_slice(&40u16.to_le_bytes()); // EM_ARM
    out[0x1c..0x20].copy_from_slice(&phoff.to_le_bytes());
    out[0x2a..0x2c].copy_from_slice(&32u16.to_le_bytes());
    out[0x2c..0x2e].copy_from_slice(&(segs.len() as u16).to_le_bytes());
    for (addr, bytes) in segs {
        for w in [
            1,
            data_off,
            *addr,
            *addr,
            bytes.len() as u32,
            bytes.len() as u32,
            5,
            4,
        ] {
            out.extend_from_slice(&u32::to_le_bytes(w));
        }
        data_off += bytes.len() as u32;
    }
    for (_, bytes) in segs {
        out.extend_from_slice(bytes);
    }
    out
}

fn words(w: &[u32]) -> Vec<u8> {
    w.iter().flat_map(|w| w.to_le_bytes()).collect()
}

/// The firmware's own IMAGE_DEF (firmware/src/main.rs).
const ARM_S: [u32; 5] = [0xffff_ded3, 0x1021_0142, 0x0000_01ff, 0, 0xab12_3579];

/// A vector table (16 words) and then the block, as `link.x` lays it out.
fn image(block: &[u32]) -> Vec<u8> {
    let mut v = vec![0x2008_0000, 0x1000_0101];
    v.resize(16, 0);
    v.extend_from_slice(block);
    words(&v)
}

fn word(uf2: &[u8], block: usize, i: usize) -> u32 {
    let o = block * 512 + i * 4;
    u32::from_le_bytes(uf2[o..o + 4].try_into().unwrap())
}

#[test]
fn a_flash_image_packs_into_page_blocks() {
    let mut code = image(&ARM_S);
    code.resize(300, 0xaa); // reaches into a second page
    let p = elf_to_uf2(&elf(&[(0x1000_0000, &code)]), FAMILY_RP2350_ARM_S).unwrap();

    assert_eq!(p.blocks, 2);
    assert_eq!(p.uf2.len(), 2 * 512);
    assert_eq!(p.region, FLASH);
    assert_eq!((p.start, p.end), (0x1000_0000, 0x1000_012c));
    assert_eq!(p.block_at, 0x1000_0040);
    assert_eq!(p.image.to_string(), "RP2350 ARM secure executable");
    for b in 0..2 {
        assert_eq!(word(&p.uf2, b, 0), 0x0a32_4655);
        assert_eq!(word(&p.uf2, b, 1), 0x9e5d_5157);
        assert_eq!(word(&p.uf2, b, 2), 0x2000, "familyID present");
        assert_eq!(word(&p.uf2, b, 3), 0x1000_0000 + 256 * b as u32);
        assert_eq!(word(&p.uf2, b, 4), 256);
        assert_eq!(word(&p.uf2, b, 5), b as u32);
        assert_eq!(word(&p.uf2, b, 6), 2);
        assert_eq!(word(&p.uf2, b, 7), FAMILY_RP2350_ARM_S);
        assert_eq!(word(&p.uf2, b, 127), 0x0ab1_6f30);
    }
    assert_eq!(&p.uf2[32..32 + 256], &code[..256]);
    // The second page holds 44 image bytes and is zero past them.
    assert_eq!(&p.uf2[512 + 32..512 + 32 + 44], &code[256..]);
    assert!(p.uf2[512 + 32 + 44..512 + 32 + 476].iter().all(|&b| b == 0));
}

#[test]
fn data_initial_values_are_packed_at_their_load_address() {
    // .data runs in RAM but its bytes sit after .text in flash (p_paddr).
    let code = image(&ARM_S);
    let data = [1u8, 2, 3, 4];
    let p = elf_to_uf2(
        &elf(&[(0x1000_0000, &code), (0x1000_0100, &data)]),
        FAMILY_RP2350_ARM_S,
    )
    .unwrap();
    assert_eq!(p.blocks, 2);
    assert_eq!(word(&p.uf2, 1, 3), 0x1000_0100);
    assert_eq!(&p.uf2[512 + 32..512 + 36], &data);
}

#[test]
fn an_image_without_a_block_is_refused() {
    let code = image(&[]);
    let e = elf_to_uf2(&elf(&[(0x1000_0000, &code)]), FAMILY_RP2350_ARM_S).unwrap_err();
    assert_eq!(e, Error::NoBlock { start: 0x1000_0000 });
    assert!(e.to_string().contains("would not run"), "{e}");
}

#[test]
fn a_block_past_the_first_4k_is_refused() {
    let mut code = vec![0u8; 4096];
    code.extend(words(&ARM_S));
    let e = elf_to_uf2(&elf(&[(0x1000_0000, &code)]), FAMILY_RP2350_ARM_S).unwrap_err();
    assert_eq!(e, Error::NoBlock { start: 0x1000_0000 });
}

#[test]
fn a_block_whose_last_item_miscounts_is_not_a_block() {
    let bad = [0xffff_ded3, 0x1021_0142, 0x0000_02ff, 0, 0xab12_3579];
    let e = elf_to_uf2(&elf(&[(0x1000_0000, &image(&bad))]), FAMILY_RP2350_ARM_S).unwrap_err();
    assert_eq!(e, Error::NoBlock { start: 0x1000_0000 });
}

#[test]
fn a_block_that_disagrees_with_the_family_is_refused() {
    let code = image(&ARM_S);
    let e = elf_to_uf2(&elf(&[(0x1000_0000, &code)]), FAMILY_RP2350_RISCV).unwrap_err();
    assert!(
        matches!(
            e,
            Error::WrongImage {
                addr: 0x1000_0040,
                ..
            }
        ),
        "{e:?}"
    );
    let e = elf_to_uf2(&elf(&[(0x1000_0000, &code)]), FAMILY_RP2350_ARM_NS).unwrap_err();
    assert!(matches!(e, Error::WrongImage { .. }), "{e:?}");
}

#[test]
fn data_linked_into_ram_in_a_flash_image_is_refused() {
    // `.data` without `AT > FLASH`: its bytes would go to RAM and be gone at reset.
    let code = image(&ARM_S);
    let e = elf_to_uf2(
        &elf(&[(0x1000_0000, &code), (0x2000_0000, &[1, 2, 3, 4])]),
        FAMILY_RP2350_ARM_S,
    )
    .unwrap_err();
    assert_eq!(
        e,
        Error::Mixed {
            region: "SRAM",
            addr: 0x2000_0000
        }
    );
}

#[test]
fn a_ram_image_packs_and_is_checked_the_same_way() {
    let code = image(&ARM_S);
    let p = elf_to_uf2(&elf(&[(0x2000_0000, &code)]), FAMILY_RP2350_ARM_S).unwrap();
    assert_eq!(p.region, SRAM);
    assert_eq!(word(&p.uf2, 0, 3), 0x2000_0000);
    assert!(elf_to_uf2(&elf(&[(0x2000_0000, &image(&[]))]), FAMILY_RP2350_ARM_S).is_err());
}

#[test]
fn overlapping_and_stray_segments_are_refused() {
    let code = image(&ARM_S);
    let e = elf_to_uf2(
        &elf(&[(0x1000_0000, &code), (0x1000_0004, &[0; 4])]),
        FAMILY_RP2350_ARM_S,
    )
    .unwrap_err();
    assert_eq!(e, Error::Overlap { addr: 0x1000_0004 });
    let e = elf_to_uf2(&elf(&[(0x0000_0000, &code)]), FAMILY_RP2350_ARM_S).unwrap_err();
    assert!(matches!(e, Error::Outside { .. }), "{e:?}");
}

#[test]
fn data_families_skip_the_boot_check() {
    let p = elf_to_uf2(&elf(&[(0x1010_0000, &[7; 8])]), FAMILY_DATA).unwrap();
    assert_eq!((p.blocks, word(&p.uf2, 0, 7)), (1, FAMILY_DATA));
}

#[test]
fn non_elf_input_is_refused() {
    assert_eq!(segments(b"UF2\n"), Err(Error::NotElf("bad magic")));
    assert_eq!(segments(&[]), Err(Error::NotElf("bad magic")));
    assert_eq!(
        elf_to_uf2(&elf(&[]), FAMILY_RP2350_ARM_S),
        Err(Error::Empty)
    );
}

#[test]
fn family_names() {
    assert_eq!(family_by_name("rp2350-arm-s"), Some(FAMILY_RP2350_ARM_S));
    assert_eq!(family_by_name("riscv"), Some(FAMILY_RP2350_RISCV));
    assert_eq!(family_by_name("0xe48bff57"), Some(FAMILY_ABSOLUTE));
    assert_eq!(family_by_name("rp2040"), None);
}
