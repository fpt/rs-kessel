//! xa's SPI registers (specification §2). A read is `[0x80 | addr]` then one
//! byte per register; the first byte returned is [`SYNC`].

pub const STATUS: u8 = 0x00;
pub const CONTROL: u8 = 0x01;
pub const FRAME_COUNT: u8 = 0x04;
pub const FRAME_CRC: u8 = 0x05;
pub const CRC_FRAME: u8 = 0x0A;
pub const CMD: u8 = 0x30;
pub const GPU_STATUS: u8 = 0x40;
pub const GPU_FREE: u8 = 0x41;
pub const CAPS: u8 = 0x48;
pub const HSTX_PACKETS: u8 = 0x60;
pub const HSTX_CRC_ERRORS: u8 = 0x61;
pub const ID: u8 = 0x7E;
pub const VERSION: u8 = 0x7F;

/// What the first byte of every SPI transfer returns.
pub const SYNC: u8 = 0xA5;
/// `ID`'s value.
pub const ID_VALUE: u8 = 0x5A;
/// `VERSION`'s bit 7: a 3D GPU bitstream.
pub const VERSION_3D: u8 = 0x80;

/// `CAPS` bit 2: the board has the QVGA surface (`REG_WRITE` 28, `MODE`).
/// Every current bitstream does; it tells them from older ones, which take
/// a write of register 28 as an error.
pub const CAPS_QVGA: u8 = 4;

/// `CONTROL` bit 3: show the frame buffer (0 shows the test pattern). The
/// specification says to write it after start-up.
pub const CONTROL_SHOW_FB: u8 = 0x08;

/// `GPU_STATUS` bits; reading clears 1 and 2.
pub const GPU_BUSY: u8 = 1;
pub const GPU_ERROR: u8 = 2;
pub const GPU_OVERFLOW: u8 = 4;

/// The command FIFO, in words.
pub const FIFO_WORDS: u32 = 2048;
