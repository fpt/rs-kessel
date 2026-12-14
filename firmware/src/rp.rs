//! The RP2350's registers, as far as this firmware uses them: resets, clocks,
//! the microsecond timer, GPIO and pads, edge interrupts, and the boot ROM's
//! reboot. Addresses and fields are the RP2350 datasheet's (chapter 2 for the
//! map, then each block's own chapter).
//!
//! Every block has atomic aliases: `+0x1000` XORs, `+0x2000` sets bits and
//! `+0x3000` clears them, so a read-modify-write is never needed to flip one
//! field.

use core::arch::asm;
use core::ptr::{read_volatile, write_volatile};

#[inline(always)]
pub fn rd(addr: usize) -> u32 {
    unsafe { read_volatile(addr as *const u32) }
}

#[inline(always)]
pub fn wr(addr: usize, v: u32) {
    unsafe { write_volatile(addr as *mut u32, v) }
}

#[inline(always)]
pub fn set(addr: usize, bits: u32) {
    wr(addr + 0x2000, bits)
}

#[inline(always)]
pub fn clr(addr: usize, bits: u32) {
    wr(addr + 0x3000, bits)
}

/// Spins for about `n` cycles.
#[inline(always)]
pub fn spin(n: u32) {
    for _ in 0..n {
        unsafe { asm!("nop", options(nomem, nostack, preserves_flags)) };
    }
}

// ---------------------------------------------------------------- resets

pub mod resets {
    use super::*;
    const BASE: usize = 0x4002_0000;
    const DONE: usize = BASE + 0x08;

    pub const HSTX: u32 = 1 << 3;
    pub const IO_BANK0: u32 = 1 << 6;
    pub const PADS_BANK0: u32 = 1 << 9;
    pub const PLL_SYS: u32 = 1 << 14;
    pub const PLL_USB: u32 = 1 << 15;
    pub const SPI1: u32 = 1 << 19;
    pub const TIMER0: u32 = 1 << 23;
    pub const USBCTRL: u32 = 1 << 28;

    pub fn reset(bits: u32) {
        set(BASE, bits);
    }

    pub fn unreset(bits: u32) {
        clr(BASE, bits);
        while rd(DONE) & bits != bits {}
    }
}

// ---------------------------------------------------------------- clocks

/// clk_sys after [`clocks::init`]: PLL_SYS, 12 MHz × 125 / 5 / 2.
pub const SYS_HZ: u32 = 150_000_000;
/// clk_usb: PLL_USB, 12 MHz × 100 / 5 / 5.
pub const USB_HZ: u32 = 48_000_000;

pub mod clocks {
    use super::*;

    const XOSC: usize = 0x4004_8000;
    const CLOCKS: usize = 0x4001_0000;
    const PLL_SYS: usize = 0x4005_0000;
    const PLL_USB: usize = 0x4005_8000;

    // Each clock is CTRL, DIV, SELECTED.
    const REF: usize = CLOCKS + 0x30;
    const SYS: usize = CLOCKS + 0x3c;
    const PERI: usize = CLOCKS + 0x48;
    pub(crate) const HSTX: usize = CLOCKS + 0x54;
    const USB: usize = CLOCKS + 0x60;

    pub(crate) const ENABLE: u32 = 1 << 11;

    fn pll(base: usize, fbdiv: u32, post1: u32, post2: u32) {
        let bit = if base == PLL_SYS {
            resets::PLL_SYS
        } else {
            resets::PLL_USB
        };
        resets::reset(bit);
        resets::unreset(bit);
        wr(base, 1); // CS: REFDIV 1
        wr(base + 0x08, fbdiv); // FBDIV_INT
        clr(base + 0x04, 1 | 1 << 5); // PWR: PD, VCOPD off
        while rd(base) & 1 << 31 == 0 {} // CS.LOCK
        wr(base + 0x0c, post1 << 16 | post2 << 12); // PRIM
        clr(base + 0x04, 1 << 3); // PWR: POSTDIVPD off
    }

    /// XOSC 12 MHz → clk_ref; PLL_SYS 150 MHz → clk_sys and clk_peri;
    /// PLL_USB 48 MHz → clk_usb. clk_hstx is set by [`hstx`] when needed.
    pub fn init() {
        // XOSC: 1–15 MHz range, about 16 ms to settle, then enable.
        wr(XOSC, 0xaa0);
        wr(XOSC + 0x0c, 3008);
        set(XOSC, 0xfab << 12);
        while rd(XOSC + 0x04) & 1 << 31 == 0 {}

        // Park clk_sys on clk_ref and clk_ref on the ring oscillator while
        // the PLLs come up.
        clr(SYS, 1);
        while rd(SYS + 8) != 1 {}
        clr(REF, 3);
        while rd(REF + 8) != 1 {}

        pll(PLL_SYS, 125, 5, 2);
        pll(PLL_USB, 100, 5, 5);

        // clk_ref ← XOSC (SRC 2), ÷1.
        wr(REF + 4, 1 << 16);
        wr(REF, 2);
        while rd(REF + 8) != 1 << 2 {}

        // clk_sys ← aux PLL_SYS (AUXSRC 0, SRC 1), ÷1.
        wr(SYS + 4, 1 << 16);
        wr(SYS, 0);
        set(SYS, 1);
        while rd(SYS + 8) != 1 << 1 {}

        // clk_peri ← clk_sys (AUXSRC 0): SPI's clock.
        wr(PERI, 0);
        spin(100);
        wr(PERI + 4, 1 << 16);
        wr(PERI, ENABLE);

        // clk_usb ← PLL_USB (AUXSRC 0), ÷1.
        wr(USB, 0);
        spin(100);
        wr(USB + 4, 1 << 16);
        wr(USB, ENABLE);
    }

    /// clk_hstx from clk_sys (`from_usb` false) or PLL_USB, divided by
    /// `div` (1..=4; the field is two bits and 0 means 4). Returns its Hz.
    pub fn hstx(from_usb: bool, div: u32) -> u32 {
        wr(HSTX, 0);
        spin(100);
        wr(HSTX + 4, (div & 3) << 16);
        wr(HSTX, (if from_usb { 2 } else { 0 }) << 5);
        set(HSTX, ENABLE);
        (if from_usb { USB_HZ } else { SYS_HZ }) / div
    }
}

// ---------------------------------------------------------------- timer

pub mod timer {
    use super::*;
    const TICKS_TIMER0: usize = 0x4010_8000 + 0x18;
    const TIMER0: usize = 0x400b_0000;

    /// TIMER0 counts microseconds from the 12 MHz clk_ref.
    pub fn init() {
        resets::unreset(resets::TIMER0);
        wr(TICKS_TIMER0 + 4, 12);
        wr(TICKS_TIMER0, 1);
    }

    pub fn now_us() -> u64 {
        loop {
            let hi = rd(TIMER0 + 0x24);
            let lo = rd(TIMER0 + 0x28);
            if rd(TIMER0 + 0x24) == hi {
                return (hi as u64) << 32 | lo as u64;
            }
        }
    }

    /// A bounded wait, so it feeds the watchdog: `reset 5000` is a
    /// legitimate five seconds of nothing else.
    pub fn delay_us(us: u64) {
        let end = now_us() + us;
        crate::diag::io(crate::diag::IO_DELAY);
        while now_us() < end {
            crate::diag::feed();
        }
        crate::diag::io(crate::diag::IO_NONE);
    }

    pub fn delay_ms(ms: u64) {
        delay_us(ms * 1000)
    }
}

// ---------------------------------------------------------------- GPIO

pub mod gpio {
    use super::*;
    const IO_BANK0: usize = 0x4002_8000;
    const PADS_BANK0: usize = 0x4003_8000;
    const SIO: usize = 0xd000_0000;

    pub const F_HSTX: u32 = 0;
    pub const F_SPI: u32 = 1;
    pub const F_SIO: u32 = 5;

    const PDE: u32 = 1 << 2;
    const PUE: u32 = 1 << 3;
    const IE: u32 = 1 << 6;
    const OD: u32 = 1 << 7;
    const ISO: u32 = 1 << 8;

    pub fn init() {
        resets::unreset(resets::IO_BANK0 | resets::PADS_BANK0);
    }

    fn pad(n: u32) -> usize {
        PADS_BANK0 + 4 + 4 * n as usize
    }

    /// Selects a function, with the input enabled and the pad out of isolation.
    pub fn function(n: u32, f: u32) {
        let v = rd(pad(n));
        wr(pad(n), (v & !(OD | ISO)) | IE);
        wr(IO_BANK0 + 8 * n as usize + 4, f);
    }

    pub fn pulls(n: u32, up: bool, down: bool) {
        let v = rd(pad(n)) & !(PUE | PDE);
        wr(
            pad(n),
            v | if up { PUE } else { 0 } | if down { PDE } else { 0 },
        );
    }

    /// SIO input, output value 0, with the given pulls: `gpio_init` +
    /// `gpio_set_pulls` in the Pico SDK.
    pub fn input(n: u32, up: bool, down: bool) {
        wr(SIO + 0x040, 1 << n); // GPIO_OE_CLR
        wr(SIO + 0x020, 1 << n); // GPIO_OUT_CLR
        function(n, F_SIO);
        pulls(n, up, down);
    }

    pub fn put(n: u32, high: bool) {
        wr(SIO + if high { 0x018 } else { 0x020 }, 1 << n);
    }

    pub fn output(n: u32) {
        wr(SIO + 0x038, 1 << n); // GPIO_OE_SET
    }

    pub fn toggle(n: u32) {
        wr(SIO + 0x028, 1 << n);
    }

    pub fn all() -> u32 {
        rd(SIO + 0x004)
    }

    pub fn get(n: u32) -> bool {
        all() >> n & 1 != 0
    }
}

// ---------------------------------------------------------------- edges

/// Rising edges on VSYNC and IRQ, timestamped in the GPIO interrupt — what the
/// bridge's `status`, `irqwait` and the "is the FPGA running" check read.
pub mod edges {
    use super::*;
    use core::cell::UnsafeCell;

    const IO_BANK0: usize = 0x4002_8000;
    // GPIOs 16–23 are the third register of each array; 4 bits a GPIO, the
    // rising edge is bit 3.
    const INTR2: usize = IO_BANK0 + 0x230 + 8;
    const PROC0_INTE2: usize = IO_BANK0 + 0x248 + 8;
    const PROC0_INTS2: usize = IO_BANK0 + 0x278 + 8;
    const NVIC_ISER0: usize = 0xe000_e100;
    /// IO_IRQ_BANK0.
    pub const IRQ_NUM: u32 = 21;

    #[derive(Clone, Copy, Default)]
    pub struct Edge {
        pub last_us: u64,
        pub period_us: u32,
        pub rises: u32,
    }

    struct Shared(UnsafeCell<[Edge; 2]>);
    // Written only in the interrupt, read with interrupts off.
    unsafe impl Sync for Shared {}
    static EDGES: Shared = Shared(UnsafeCell::new(
        [Edge {
            last_us: 0,
            period_us: 0,
            rises: 0,
        }; 2],
    ));

    pub const VSYNC: usize = 0;
    pub const IRQ: usize = 1;
    static mut PINS: [u32; 2] = [0; 2];

    fn bit(pin: u32) -> u32 {
        1 << (4 * (pin - 16) + 3)
    }

    pub fn enable(vsync: u32, irq: u32) {
        unsafe { PINS = [vsync, irq] };
        wr(INTR2, bit(vsync) | bit(irq));
        set(PROC0_INTE2, bit(vsync) | bit(irq));
        wr(NVIC_ISER0, 1 << IRQ_NUM);
        unsafe { asm!("cpsie i", options(nomem, nostack)) };
    }

    pub fn disable() {
        let [v, i] = unsafe { PINS };
        clr(PROC0_INTE2, bit(v) | bit(i));
    }

    pub fn get(which: usize) -> Edge {
        unsafe {
            asm!("cpsid i", options(nomem, nostack));
            let e = (*EDGES.0.get())[which];
            asm!("cpsie i", options(nomem, nostack));
            e
        }
    }

    /// The IO_IRQ_BANK0 handler.
    pub unsafe extern "C" fn irq() {
        let s = rd(PROC0_INTS2);
        let now = timer::now_us();
        let pins = PINS;
        for (k, &pin) in pins.iter().enumerate() {
            if s & bit(pin) != 0 {
                wr(INTR2, bit(pin));
                let e = &mut (*EDGES.0.get())[k];
                if e.last_us != 0 {
                    e.period_us = (now - e.last_us) as u32;
                }
                e.last_us = now;
                e.rises = e.rises.wrapping_add(1);
            }
        }
    }
}

// ---------------------------------------------------------------- boot ROM

/// Reboots into BOOTSEL (the UF2 drive), through the boot ROM's `reboot`.
pub fn reboot_to_bootsel() -> ! {
    // The ROM's table lookup is a 16-bit pointer at 0x16 (ARM).
    type Lookup = unsafe extern "C" fn(u32, u32) -> usize;
    type Reboot = unsafe extern "C" fn(u32, u32, u32, u32) -> i32;
    const CODE_REBOOT: u32 = (b'B' as u32) << 8 | b'R' as u32;
    const ARM_SECURE: u32 = 0x0004;
    const BOOTSEL: u32 = 0x2;
    const NO_RETURN: u32 = 0x100;
    unsafe {
        let lookup: Lookup = core::mem::transmute(read_volatile(0x16 as *const u16) as usize);
        let f = lookup(CODE_REBOOT, ARM_SECURE);
        if f != 0 {
            let reboot: Reboot = core::mem::transmute(f);
            reboot(BOOTSEL | NO_RETURN, 10, 0, 0);
        }
    }
    loop {
        unsafe { asm!("wfi", options(nomem, nostack)) };
    }
}
