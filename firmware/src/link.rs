//! The wires to the FPGA (rp-harness v2; `docs/WIRING.md` in xa-pico-gpu):
//! SPI for registers, HSTX for command words, and the lines around them.
//!
//! The rules are the C bridge's, kept so the two firmwares can be swapped on
//! the same board:
//!
//! - A harness pin is an **input with its idle pull** except while it is being
//!   driven ([`release`]). Lines the FPGA side pulls up idle pulled up.
//! - Nothing is driven unless VSYNC rose in the last 100 ms ([`fpga_ready`]):
//!   an FPGA with no design in it is never driven into.

use core::sync::atomic::{AtomicU32, Ordering};

use crate::diag;
use crate::rp::{clocks, edges, gpio, rd, resets, timer, wr, SYS_HZ};

pub const HSTX_D0: u32 = 12;
pub const HSTX_CLK: u32 = 16;
pub const SCK: u32 = 10;
pub const COPI: u32 = 11;
pub const CIPO: u32 = 8;
pub const CS: u32 = 9;
pub const IRQ: u32 = 20;
pub const VSYNC: u32 = 22;
pub const RESET: u32 = 21;

/// The harness pins in the C bridge's order (its `pins_v2.json`): name,
/// GPIO, driven by the FPGA, idles high.
pub const PINS: [(&str, u32, bool, bool); 12] = [
    ("HSTX_D0", 12, false, false),
    ("HSTX_D1", 13, false, false),
    ("HSTX_D2", 14, false, false),
    ("HSTX_D3", 15, false, false),
    ("HSTX_CLK", 16, false, true),
    ("SCK", 10, false, true),
    ("COPI", 11, false, true),
    ("CIPO", 8, true, false),
    ("CS", 9, false, false),
    ("IRQ", 20, true, false),
    ("VSYNC", 22, true, false),
    ("RESET", 21, false, false),
];

pub fn idle_high(g: u32) -> bool {
    PINS.iter().any(|p| p.1 == g && p.3)
}

pub fn pin_name(g: u32) -> &'static str {
    PINS.iter().find(|p| p.1 == g).map(|p| p.0).unwrap_or("?")
}

pub fn mask(fpga_output: bool) -> u32 {
    PINS.iter()
        .filter(|p| p.2 == fpga_output)
        .fold(0, |m, p| m | 1 << p.1)
}

pub fn release(g: u32) {
    let up = idle_high(g);
    gpio::input(g, up, !up);
}

pub fn release_all() {
    for p in PINS {
        release(p.1);
    }
    release(0);
    release(1);
}

/// VSYNC rose within the last 100 ms: a design is loaded and running.
pub fn fpga_ready() -> bool {
    let e = edges::get(edges::VSYNC);
    e.last_us != 0 && timer::now_us() - e.last_us < 100_000
}

// ---------------------------------------------------------------- SPI

const SPI1: usize = 0x4008_8000;
const CR0: usize = SPI1;
const CR1: usize = SPI1 + 0x04;
const DR: usize = SPI1 + 0x08;
const SR: usize = SPI1 + 0x0c;
const CPSR: usize = SPI1 + 0x10;
const ICR: usize = SPI1 + 0x20;

const SR_TNF: u32 = 1 << 1;
const SR_RNE: u32 = 1 << 2;
const SR_BSY: u32 = 1 << 4;

pub fn spi_init(hz: u32) -> u32 {
    resets::reset(resets::SPI1);
    resets::unreset(resets::SPI1);
    wr(CR0, 7); // 8 bits, mode 0, Motorola
    let got = spi_baud(hz);
    wr(CR1, 1 << 1); // SSE, master
    got
}

/// The SPI clock [`spi_baud`] last set, which bounds how long a transfer
/// may take.
static SPI_HZ: AtomicU32 = AtomicU32::new(1_000_000);

/// The Pico SDK's `spi_set_baudrate`, so `freq` reports the same Hz.
pub fn spi_baud(hz: u32) -> u32 {
    let f = SYS_HZ as u64;
    let hz = hz as u64;
    let mut pre = 2u64;
    while pre <= 254 {
        if f < (pre + 2) * 256 * hz {
            break;
        }
        pre += 2;
    }
    let mut post = 256u64;
    while post > 1 {
        if f / (pre * (post - 1)) > hz {
            break;
        }
        post -= 1;
    }
    wr(CPSR, pre as u32);
    let cr0 = rd(CR0) & !(0xFF << 8);
    wr(CR0, cr0 | ((post - 1) as u32) << 8);
    let got = (f / (pre * post)) as u32;
    SPI_HZ.store(got.max(1), Ordering::Relaxed);
    got
}

pub fn spi_pins_on() {
    gpio::put(CS, false);
    gpio::output(CS);
    gpio::function(SCK, gpio::F_SPI);
    gpio::function(COPI, gpio::F_SPI);
    gpio::function(CIPO, gpio::F_SPI);
}

pub fn spi_pins_off() {
    release(SCK);
    release(COPI);
    release(CIPO);
    release(CS);
}

/// Exchanges bytes with CS left as it is.
pub fn spi_exchange(tx: &[u8], rx: &mut [u8]) {
    spi_rw(tx, rx)
}

/// Twice the transfer's time on the wire, plus 10 ms. Past it the SPI block is
/// not clocking; the transfer is abandoned and counted rather than spun on
/// forever with USB unpolled.
fn spi_deadline(n: usize) -> u64 {
    let hz = SPI_HZ.load(Ordering::Relaxed) as u64;
    timer::now_us() + 2 * n as u64 * 8 * 1_000_000 / hz + 10_000
}

fn spi_rw(tx: &[u8], rx: &mut [u8]) {
    let n = tx.len();
    let (mut sent, mut got) = (0, 0);
    let until = spi_deadline(n);
    diag::io(diag::IO_SPI);
    let mut spins = 0u32;
    while got < n {
        // The clock is read every 256 turns, not every byte, so a 16 MHz
        // `stream` runs as fast as it did. Bounded by `until`, so it may
        // feed: a slow `freq` makes a 4 KB transfer take seconds.
        spins = spins.wrapping_add(1);
        if spins & 0xff == 0 {
            diag::feed();
            if timer::now_us() > until {
                diag::count(diag::C_SPI_TIMEOUT);
                break;
            }
        }
        // Keep the 8-deep FIFOs busy without overrunning receive.
        if sent < n && sent - got < 8 && rd(SR) & SR_TNF != 0 {
            wr(DR, tx[sent] as u32);
            sent += 1;
        }
        if rd(SR) & SR_RNE != 0 {
            let b = rd(DR) as u8;
            if let Some(slot) = rx.get_mut(got) {
                *slot = b;
            }
            got += 1;
        }
    }
    diag::io(diag::IO_NONE);
}

/// One transaction with CS high (it is active-high), pins already on.
pub fn spi_txn(tx: &[u8], rx: &mut [u8]) {
    gpio::put(CS, true);
    spi_rw(tx, rx);
    gpio::put(CS, false);
}

/// Sends without keeping what comes back.
pub fn spi_send(tx: &[u8]) {
    spi_rw(tx, &mut []);
    let until = timer::now_us() + 10_000;
    while rd(SR) & SR_BSY != 0 {
        if timer::now_us() > until {
            diag::count(diag::C_SPI_TIMEOUT);
            break;
        }
    }
    while rd(SR) & SR_RNE != 0 {
        let _ = rd(DR);
    }
    wr(ICR, 1); // RORIC
}

/// A full transfer as the bridge's `spi` does it: pins on, CS, pins off.
pub fn spi_xfer(tx: &[u8], rx: &mut [u8]) {
    spi_pins_on();
    spi_txn(tx, rx);
    spi_pins_off();
}

/// Reads `out.len()` registers from `reg` (pins on). `false` when the sync
/// byte is wrong.
pub fn reg_read(reg: u8, out: &mut [u8]) -> bool {
    let mut tx = [0u8; 9];
    let mut rx = [0u8; 9];
    let n = out.len().min(8) + 1;
    tx[0] = 0x80 | reg;
    spi_txn(&tx[..n], &mut rx[..n]);
    out[..n - 1].copy_from_slice(&rx[1..n]);
    rx[0] == kessel_xa::regs::SYNC
}

pub fn reg_read16(reg: u8) -> Option<u16> {
    let mut b = [0u8; 2];
    reg_read(reg, &mut b).then(|| u16::from_le_bytes(b))
}

pub fn reg_write(reg: u8, val: u8) -> bool {
    let mut rx = [0u8; 2];
    spi_txn(&[reg & 0x7F, val], &mut rx);
    rx[0] == kessel_xa::regs::SYNC
}

// ---------------------------------------------------------------- HSTX

const HSTX_CTRL: usize = 0x400c_0000;
const HSTX_FIFO: usize = 0x5060_0000;
const FIFO_FULL: u32 = 1 << 8;
const FIFO_EMPTY: u32 = 1 << 9;

/// Words sent but not yet in the GPU's FIFO: the HSTX FIFO and the FPGA's
/// byte queue. The C bridge's estimate.
pub const HSTX_GUARD: u32 = 32;

pub fn hstx_off() {
    wr(HSTX_CTRL, 0);
    for g in HSTX_D0..=HSTX_CLK {
        release(g);
    }
}

/// Starts HSTX: D0–D3 a nibble per cycle, CLK a clock with edges mid-nibble.
/// Returns clk_hstx in Hz (computed, where the C bridge measured it).
pub fn hstx_on(from_usb: bool, div: u32) -> u32 {
    let hz = clocks::hstx(from_usb, div);
    resets::unreset(resets::HSTX);
    wr(HSTX_CTRL, 0);
    for i in 0..4u32 {
        wr(HSTX_CTRL + 4 + 4 * i as usize, i | i << 8); // SEL_P, SEL_N
    }
    wr(HSTX_CTRL + 4 + 4 * (HSTX_CLK - HSTX_D0) as usize, 1 << 17); // CLK
                                                                    // EN, CLKDIV 2, CLKPHASE 1, N_SHIFTS 8, SHIFT 4.
    wr(HSTX_CTRL, 1 | 2 << 28 | 1 << 24 | 8 << 16 | 4 << 8);
    for g in HSTX_D0..=HSTX_CLK {
        gpio::function(g, gpio::F_HSTX);
    }
    hz
}

pub fn hstx_stat() -> u32 {
    rd(HSTX_FIFO)
}

/// How long the HSTX FIFO may stay full. It drains 8 words in well under a
/// microsecond while HSTX runs; full for this long means it is not running.
const HSTX_STUCK_US: u64 = 10_000;

/// Queues a word; drops it (and counts it) if HSTX has stopped draining.
#[inline(always)]
pub fn hstx_put(w: u32) {
    if rd(HSTX_FIFO) & FIFO_FULL != 0 {
        let until = timer::now_us() + HSTX_STUCK_US;
        diag::io(diag::IO_HSTX);
        while rd(HSTX_FIFO) & FIFO_FULL != 0 {
            if timer::now_us() > until {
                diag::count(diag::C_HSTX_TIMEOUT);
                diag::io(diag::IO_NONE);
                return;
            }
        }
        diag::io(diag::IO_NONE);
    }
    wr(HSTX_FIFO + 4, w);
}

pub fn hstx_try_put(w: u32) -> bool {
    if rd(HSTX_FIFO) & FIFO_FULL != 0 {
        return false;
    }
    wr(HSTX_FIFO + 4, w);
    true
}

pub fn hstx_wait_empty() {
    let until = timer::now_us() + HSTX_STUCK_US;
    while rd(HSTX_FIFO) & FIFO_EMPTY == 0 {
        if timer::now_us() > until {
            diag::count(diag::C_HSTX_TIMEOUT);
            return;
        }
    }
    timer::delay_us(1); // the shift register's last word
}

/// Waits (SPI pins on) until the GPU's FIFO has room for `need` words, up to
/// two seconds. Returns the last free count read (`-1`: bad sync byte), and
/// whether it was enough.
pub fn wait_free(free_reg: u8, need: u32, waits: &mut u32) -> (i32, bool) {
    let until = timer::now_us() + 2_000_000;
    loop {
        let fr = reg_read16(free_reg).map(|v| v as i32).unwrap_or(-1);
        if fr >= 0 && fr as u32 >= need {
            return (fr, true);
        }
        *waits += 1;
        diag::feed(); // bounded by `until`
        if timer::now_us() > until {
            return (fr, false);
        }
    }
}
