//! ELF to UF2 for the RP2350, and the check that the boot ROM will run it.
//!
//! A Pico 2 held in BOOTSEL appears as a drive, and a `.uf2` copied to it is
//! written to flash (or RAM) block by block. The format is simple: 512-byte
//! blocks of 256 payload bytes each, with a target address and a family id.
//! What this crate adds over the format is the **boot check**. The RP2350 boot
//! ROM runs an image only when it finds a well-formed block holding an
//! IMAGE_DEF in the image's first 4 KB. Without one the copy succeeds, the
//! drive comes back, and nothing ran. That is the failure this refuses to
//! produce: [`pack`] fails rather than write a UF2 that would not boot.
//!
//! Dependency-free, like the firmware it packs, so `make firmware` needs no
//! Pico SDK and no picotool.

use std::collections::BTreeMap;
use std::fmt;

/// The RP2350 family ids the boot ROM accepts.
pub const FAMILY_RP2350_ARM_S: u32 = 0xe48b_ff59;
pub const FAMILY_RP2350_RISCV: u32 = 0xe48b_ff5a;
pub const FAMILY_RP2350_ARM_NS: u32 = 0xe48b_ff5b;
pub const FAMILY_ABSOLUTE: u32 = 0xe48b_ff57;
pub const FAMILY_DATA: u32 = 0xe48b_ff58;

pub const FLASH: Region = Region {
    name: "flash",
    start: 0x1000_0000,
    end: 0x1200_0000,
};
pub const SRAM: Region = Region {
    name: "SRAM",
    start: 0x2000_0000,
    end: 0x2008_2000,
};

const PAGE: u32 = 256;
const BLOCK_SCAN: u32 = 4096;

const UF2_MAGIC0: u32 = 0x0a32_4655;
const UF2_MAGIC1: u32 = 0x9e5d_5157;
const UF2_MAGIC_END: u32 = 0x0ab1_6f30;
const UF2_FLAG_FAMILY: u32 = 0x0000_2000;

const BLOCK_START: u32 = 0xffff_ded3;
const BLOCK_END: u32 = 0xab12_3579;
const ITEM_IMAGE_TYPE: u32 = 0x42;
const ITEM_LAST: u32 = 0xff;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Region {
    pub name: &'static str,
    pub start: u32,
    pub end: u32,
}

impl Region {
    fn holds(&self, addr: u32, len: u32) -> bool {
        addr >= self.start && (addr as u64 + len as u64) <= self.end as u64
    }
}

/// Bytes to place at an address: one loaded ELF segment.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Segment<'a> {
    pub addr: u32,
    pub data: &'a [u8],
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    NotElf(&'static str),
    Empty,
    /// A segment outside flash and SRAM, or crossing out of one.
    Outside {
        addr: u32,
        len: u32,
    },
    /// A flash image with a segment loaded into RAM (or the reverse). The
    /// boot ROM writes each block where it says, so `.data` linked without
    /// `AT > FLASH` lands in RAM, is lost at reset, and the image runs with
    /// its initial values missing.
    Mixed {
        region: &'static str,
        addr: u32,
    },
    Overlap {
        addr: u32,
    },
    /// No well-formed block in the first 4 KB: the boot ROM would not run it.
    NoBlock {
        start: u32,
    },
    /// A block was found, but it does not describe what the family says.
    WrongImage {
        addr: u32,
        why: String,
    },
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        match self {
            Error::NotElf(why) => write!(f, "not a 32-bit little-endian ELF: {why}"),
            Error::Empty => write!(f, "the ELF loads no bytes"),
            Error::Outside { addr, len } => write!(
                f,
                "segment 0x{addr:08x}+0x{len:x} is outside flash (0x{:08x}..) and SRAM (0x{:08x}..)",
                FLASH.start, SRAM.start
            ),
            Error::Mixed { region, addr } => write!(
                f,
                "segment at 0x{addr:08x} loads into {region}, but the image starts in the other region; \
                 is .data missing `AT > FLASH` in the linker script?"
            ),
            Error::Overlap { addr } => write!(f, "two segments both write 0x{addr:08x}"),
            Error::NoBlock { start } => write!(
                f,
                "no IMAGE_DEF block in the first 4 KB (0x{start:08x}..0x{:08x}); \
                 the RP2350 boot ROM would not run this image",
                start + BLOCK_SCAN
            ),
            Error::WrongImage { addr, why } => write!(f, "the block at 0x{addr:08x} {why}"),
        }
    }
}

impl std::error::Error for Error {}

/// What the boot block said, for the summary line.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Packed {
    pub uf2: Vec<u8>,
    pub blocks: u32,
    pub region: Region,
    pub start: u32,
    pub end: u32,
    pub block_at: u32,
    pub image: ImageType,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ImageType {
    pub flags: u16,
}

impl ImageType {
    pub fn is_exe(&self) -> bool {
        self.flags & 0xf == 1
    }
    /// 0 = ARM, 1 = RISC-V.
    pub fn cpu(&self) -> u16 {
        self.flags >> 8 & 7
    }
    /// 1 = non-secure, 2 = secure.
    pub fn security(&self) -> u16 {
        self.flags >> 4 & 3
    }
    /// 0 = RP2040, 1 = RP2350.
    pub fn chip(&self) -> u16 {
        self.flags >> 12 & 7
    }
}

impl fmt::Display for ImageType {
    fn fmt(&self, f: &mut fmt::Formatter) -> fmt::Result {
        let chip = if self.chip() == 1 {
            "RP2350"
        } else {
            "RP2040?"
        };
        let cpu = if self.cpu() == 1 { "RISC-V" } else { "ARM" };
        let sec = match self.security() {
            1 => " non-secure",
            2 => " secure",
            _ => "",
        };
        let kind = if self.is_exe() {
            "executable"
        } else {
            "non-executable"
        };
        write!(f, "{chip} {cpu}{sec} {kind}")
    }
}

// ---------------------------------------------------------------- ELF

fn u16_at(b: &[u8], o: usize) -> Result<u16, Error> {
    b.get(o..o + 2)
        .map(|s| u16::from_le_bytes([s[0], s[1]]))
        .ok_or(Error::NotElf("truncated"))
}

fn u32_at(b: &[u8], o: usize) -> Result<u32, Error> {
    b.get(o..o + 4)
        .map(|s| u32::from_le_bytes([s[0], s[1], s[2], s[3]]))
        .ok_or(Error::NotElf("truncated"))
}

/// The bytes an ELF loads, at their **load** addresses (`p_paddr`), which is
/// where `.data`'s initial values sit in flash rather than where it runs.
/// Segments with no file bytes (`.bss`) are left out.
pub fn segments(elf: &[u8]) -> Result<Vec<Segment<'_>>, Error> {
    if elf.get(..4) != Some(b"\x7fELF") {
        return Err(Error::NotElf("bad magic"));
    }
    if elf[4] != 1 {
        return Err(Error::NotElf("not 32-bit"));
    }
    if elf[5] != 1 {
        return Err(Error::NotElf("not little-endian"));
    }
    let phoff = u32_at(elf, 0x1c)? as usize;
    let phentsize = u16_at(elf, 0x2a)? as usize;
    let phnum = u16_at(elf, 0x2c)? as usize;
    if phnum > 0 && phentsize < 32 {
        return Err(Error::NotElf("program header too small"));
    }
    let mut out = Vec::new();
    for i in 0..phnum {
        let ph = phoff + i * phentsize;
        if u32_at(elf, ph)? != 1 {
            continue; // not PT_LOAD
        }
        let offset = u32_at(elf, ph + 4)? as usize;
        let paddr = u32_at(elf, ph + 12)?;
        let filesz = u32_at(elf, ph + 16)? as usize;
        if filesz == 0 {
            continue;
        }
        let data = elf
            .get(offset..offset + filesz)
            .ok_or(Error::NotElf("segment past the end of the file"))?;
        out.push(Segment { addr: paddr, data });
    }
    Ok(out)
}

// ---------------------------------------------------------------- the boot block

/// Finds the first well-formed block in the 4 KB the boot ROM scans, and
/// returns its address and its IMAGE_TYPE. `read` gives the word at an
/// address, or `None` where the image has no bytes.
fn find_block(start: u32, read: impl Fn(u32) -> Option<u32>) -> Option<(u32, Option<ImageType>)> {
    let mut at = start;
    while at < start + BLOCK_SCAN {
        if read(at) == Some(BLOCK_START) {
            if let Some(found) = parse_block(at, &read) {
                return Some(found);
            }
        }
        at += 4;
    }
    None
}

fn parse_block(at: u32, read: &impl Fn(u32) -> Option<u32>) -> Option<(u32, Option<ImageType>)> {
    let mut p = at + 4;
    let mut words = 0u32;
    let mut image = None;
    loop {
        let w = read(p)?;
        let ty = w & 0xff;
        let size = if ty & 0x80 != 0 {
            w >> 8 & 0xffff
        } else {
            w >> 8 & 0xff
        };
        if ty == ITEM_LAST {
            // LAST's size is the length of the items before it.
            if size != words {
                return None;
            }
            // Then the link word, then the end marker.
            return (read(p + 8)? == BLOCK_END).then_some((at, image));
        }
        if size == 0 || words + size > 256 {
            return None;
        }
        if ty & 0x7f == ITEM_IMAGE_TYPE {
            image = Some(ImageType {
                flags: (w >> 16) as u16,
            });
        }
        words += size;
        p += 4 * size;
    }
}

// ---------------------------------------------------------------- packing

/// Packs segments into a UF2 for `family`, after checking the image will
/// boot. The data families (`ABSOLUTE`, `DATA`) are written as they are,
/// with no boot check, because they are not images.
pub fn pack(segments: &[Segment], family: u32) -> Result<Packed, Error> {
    let mut seg: Vec<&Segment> = segments.iter().filter(|s| !s.data.is_empty()).collect();
    if seg.is_empty() {
        return Err(Error::Empty);
    }
    seg.sort_by_key(|s| s.addr);

    let region = [FLASH, SRAM]
        .into_iter()
        .find(|r| r.holds(seg[0].addr, seg[0].data.len() as u32))
        .ok_or(Error::Outside {
            addr: seg[0].addr,
            len: seg[0].data.len() as u32,
        })?;
    for s in &seg {
        let len = s.data.len() as u32;
        if !region.holds(s.addr, len) {
            let other = if region == FLASH { SRAM } else { FLASH };
            return Err(if other.holds(s.addr, len) {
                Error::Mixed {
                    region: other.name,
                    addr: s.addr,
                }
            } else {
                Error::Outside { addr: s.addr, len }
            });
        }
    }

    // Byte map first, so an overlap is caught byte by byte rather than by page.
    let mut bytes: BTreeMap<u32, u8> = BTreeMap::new();
    for s in &seg {
        for (i, &b) in s.data.iter().enumerate() {
            let a = s.addr + i as u32;
            if bytes.insert(a, b).is_some() {
                return Err(Error::Overlap { addr: a });
            }
        }
    }
    let start = seg[0].addr;
    let end = *bytes.keys().next_back().unwrap() + 1;

    let word = |a: u32| -> Option<u32> {
        let mut v = [0u8; 4];
        for (i, b) in v.iter_mut().enumerate() {
            *b = *bytes.get(&(a + i as u32))?;
        }
        Some(u32::from_le_bytes(v))
    };

    let image_family = matches!(
        family,
        FAMILY_RP2350_ARM_S | FAMILY_RP2350_ARM_NS | FAMILY_RP2350_RISCV
    );
    let (block_at, image) = if image_family {
        let (at, image) = find_block(start, word).ok_or(Error::NoBlock { start })?;
        let image = image.ok_or_else(|| Error::WrongImage {
            addr: at,
            why: "has no IMAGE_TYPE item".into(),
        })?;
        check_image(at, image, family)?;
        (at, image)
    } else {
        (0, ImageType { flags: 0 })
    };

    // Pages, zero-filled where a segment does not reach. Only pages that
    // hold image bytes are written; the boot ROM leaves the rest as it was.
    let mut pages: BTreeMap<u32, [u8; PAGE as usize]> = BTreeMap::new();
    for (&a, &b) in &bytes {
        pages.entry(a & !(PAGE - 1)).or_insert([0; PAGE as usize])[(a & (PAGE - 1)) as usize] = b;
    }

    let n = pages.len() as u32;
    let mut uf2 = Vec::with_capacity(n as usize * 512);
    for (i, (addr, data)) in pages.iter().enumerate() {
        for w in [
            UF2_MAGIC0,
            UF2_MAGIC1,
            UF2_FLAG_FAMILY,
            *addr,
            PAGE,
            i as u32,
            n,
            family,
        ] {
            uf2.extend_from_slice(&w.to_le_bytes());
        }
        uf2.extend_from_slice(data);
        uf2.resize(uf2.len() + 476 - PAGE as usize, 0);
        uf2.extend_from_slice(&UF2_MAGIC_END.to_le_bytes());
    }
    Ok(Packed {
        uf2,
        blocks: n,
        region,
        start,
        end,
        block_at,
        image,
    })
}

fn check_image(at: u32, image: ImageType, family: u32) -> Result<(), Error> {
    let wrong = |why: &str| {
        Err(Error::WrongImage {
            addr: at,
            why: why.into(),
        })
    };
    if !image.is_exe() {
        return wrong("is not an executable IMAGE_DEF");
    }
    if image.chip() != 1 {
        return wrong("is not for the RP2350");
    }
    match family {
        FAMILY_RP2350_RISCV if image.cpu() != 1 => wrong("is for ARM, but the family is RISC-V"),
        FAMILY_RP2350_ARM_S | FAMILY_RP2350_ARM_NS if image.cpu() != 0 => {
            wrong("is for RISC-V, but the family is ARM")
        }
        FAMILY_RP2350_ARM_S if image.security() != 2 => {
            wrong("is not secure, but the family is ARM secure")
        }
        FAMILY_RP2350_ARM_NS if image.security() != 1 => {
            wrong("is not non-secure, but the family is ARM non-secure")
        }
        _ => Ok(()),
    }
}

/// [`segments`] then [`pack`].
pub fn elf_to_uf2(elf: &[u8], family: u32) -> Result<Packed, Error> {
    pack(&segments(elf)?, family)
}

/// Parses a `--family` value: a name or a hex id.
pub fn family_by_name(s: &str) -> Option<u32> {
    Some(match s {
        "rp2350-arm-s" | "arm-s" => FAMILY_RP2350_ARM_S,
        "rp2350-arm-ns" | "arm-ns" => FAMILY_RP2350_ARM_NS,
        "rp2350-riscv" | "riscv" => FAMILY_RP2350_RISCV,
        "absolute" => FAMILY_ABSOLUTE,
        "data" => FAMILY_DATA,
        _ => return u32::from_str_radix(s.strip_prefix("0x")?, 16).ok(),
    })
}
