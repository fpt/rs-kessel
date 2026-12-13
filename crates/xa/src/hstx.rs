//! The HSTX packet (specification §2): `55 AA 5A A5`, the length in words
//! (16-bit), the words (little-endian), then a CRC-16/CCITT (initial `FFFF`)
//! over the words' bytes.
//!
//! The length and the CRC are 16 bits each, so every word after the magic
//! straddles two command words. [`pack`] is tang-verilog's `hstx_pack` (the C
//! bridge) word for word, so the two firmwares send identical bytes.

/// The magic as one little-endian word.
pub const MAGIC: u32 = 0xA55A_AA55;

/// Words a packet adds to its payload.
pub const OVERHEAD: usize = 2;

/// The largest payload, in words, a 16-bit length allows.
pub const MAX_WORDS: usize = 0xFFFF;

const fn crc_table() -> [u16; 256] {
    let mut t = [0u16; 256];
    let mut i = 0;
    while i < 256 {
        let mut c = (i as u16) << 8;
        let mut k = 0;
        while k < 8 {
            c = if c & 0x8000 != 0 {
                (c << 1) ^ 0x1021
            } else {
                c << 1
            };
            k += 1;
        }
        t[i] = c;
        i += 1;
    }
    t
}

static CRC_TABLE: [u16; 256] = crc_table();

/// CRC-16/CCITT over `words`' bytes, low byte first.
pub fn crc16(words: &[u32]) -> u16 {
    let mut c = 0xFFFFu16;
    for &w in words {
        let mut w = w;
        for _ in 0..4 {
            c = (c << 8) ^ CRC_TABLE[((c >> 8) ^ (w & 0xFF) as u16) as usize];
            w >>= 8;
        }
    }
    c
}

/// Packs `p` into `dst` and returns the words written, `p.len() + 2`.
///
/// # Panics
/// If `dst` is shorter than that or `p` is longer than [`MAX_WORDS`].
pub fn pack(dst: &mut [u32], p: &[u32]) -> usize {
    assert!(p.len() <= MAX_WORDS && dst.len() >= p.len() + OVERHEAD);
    let n = p.len();
    let crc = crc16(p) as u32;
    dst[0] = MAGIC;
    if n == 0 {
        dst[1] = crc << 16;
        return 2;
    }
    dst[1] = n as u32 | p[0] << 16;
    for i in 1..n {
        dst[i + 1] = p[i - 1] >> 16 | p[i] << 16;
    }
    dst[n + 1] = p[n - 1] >> 16 | crc << 16;
    n + 2
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The packet's bytes are the specification's, read in order.
    #[test]
    fn a_packet_reads_as_magic_length_words_crc() {
        let p = [0x1122_3344, 0x5566_7788];
        let mut dst = [0u32; 4];
        assert_eq!(pack(&mut dst, &p), 4);
        let bytes: [u8; 16] = unsafe { core::mem::transmute(dst.map(u32::to_le)) };
        assert_eq!(&bytes[..4], &[0x55, 0xAA, 0x5A, 0xA5]);
        assert_eq!(&bytes[4..6], &[2, 0]);
        assert_eq!(
            &bytes[6..14],
            &[0x44, 0x33, 0x22, 0x11, 0x88, 0x77, 0x66, 0x55]
        );
        assert_eq!(u16::from_le_bytes([bytes[14], bytes[15]]), crc16(&p));
    }

    #[test]
    fn crc_is_ccitt_false() {
        // CRC-16/CCITT-FALSE of "123456789" is 0x29B1; as words, low byte first.
        let w = [u32::from_le_bytes(*b"1234"), u32::from_le_bytes(*b"5678")];
        let mut c = crc16(&w);
        // Fold the ninth byte by hand.
        c = (c << 8) ^ CRC_TABLE[((c >> 8) ^ b'9' as u16) as usize];
        assert_eq!(c, 0x29B1);
    }

    #[test]
    fn an_empty_packet_is_two_words() {
        let mut dst = [0u32; 2];
        assert_eq!(pack(&mut dst, &[]), 2);
        assert_eq!(dst, [MAGIC, 0xFFFF << 16]);
    }
}
