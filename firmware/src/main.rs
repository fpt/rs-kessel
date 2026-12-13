//! Kessel's host firmware for the RP2350 (Pico 2 on the rp-harness).
//!
//! What it does today is prove that the image boots: it blinks the Pico 2's
//! LED (GP25). Everything a boot needs is in this file and `link.x`, with no
//! crates, no Pico SDK and no picotool:
//!
//! - the vector table, first in flash;
//! - the IMAGE_DEF block, which the boot ROM must find before it runs anything;
//! - `reset`: FPU on, `.data` copied, `.bss` zeroed, then `main`.
//!
//! `make firmware` builds it and packs the ELF with `kessel-uf2`, which also
//! checks that the block is there. A Pico 2 held in BOOTSEL takes the `.uf2`
//! as a file copy.
//!
//! Clocks are left as the boot ROM set them (the ring oscillator), so the
//! blink rate is approximate. XOSC + PLL, then HSTX to the GPU, come next.

#![no_std]
#![no_main]

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr::{read_volatile, write_volatile};

mod reg {
    //! The few RP2350 registers this firmware touches (datasheet section 2.2).
    //! Each block has atomic aliases: +0x2000 sets bits, +0x3000 clears them.

    pub const RESETS: usize = 0x4002_0000;
    pub const RESETS_RESET: usize = RESETS;
    pub const RESETS_RESET_DONE: usize = RESETS + 0x08;
    pub const RESET_IO_BANK0: u32 = 1 << 6;
    pub const RESET_PADS_BANK0: u32 = 1 << 9;

    pub const IO_BANK0: usize = 0x4002_8000;
    pub const PADS_BANK0: usize = 0x4003_8000;
    pub const SIO: usize = 0xd000_0000;
    pub const SIO_GPIO_OUT_XOR: usize = SIO + 0x028;
    pub const SIO_GPIO_OE_SET: usize = SIO + 0x038;

    pub const FUNCSEL_SIO: u32 = 5;
    pub const PAD_IE: u32 = 1 << 6;
    pub const PAD_OD: u32 = 1 << 7;
    /// RP2350 pads come out of reset isolated; nothing reaches the pin until
    /// this is cleared.
    pub const PAD_ISO: u32 = 1 << 8;

    pub const CLEAR: usize = 0x3000;

    /// Cortex-M33 coprocessor access control (CP10/CP11 are the FPU).
    pub const SCB_CPACR: usize = 0xe000_ed88;
}

const LED: usize = 25;

// ---------------------------------------------------------------- boot

/// The IMAGE_DEF the boot ROM scans for (RP2350 datasheet 5.9.3):
/// an executable, ARM, secure, for the RP2350, with no other items. The last
/// word before the end marker links the block to itself, so it is a loop of one.
#[link_section = ".start_block"]
#[no_mangle]
#[used]
pub static IMAGE_DEF: [u32; 5] = [
    0xffff_ded3, // PICOBIN_BLOCK_MARKER_START
    0x1021_0142, // IMAGE_TYPE item: EXE | SECURE | ARM | RP2350, one word
    0x0000_01ff, // LAST item: the items before it are one word long
    0x0000_0000, // link: this block
    0xab12_3579, // PICOBIN_BLOCK_MARKER_END
];

type Handler = unsafe extern "C" fn() -> !;

/// Entries 1..15 of the vector table; `link.x` writes entry 0 (the stack top).
/// The external interrupts are left out until something enables one.
#[link_section = ".vector_table"]
#[no_mangle]
#[used]
pub static VECTORS: [Option<Handler>; 15] = [
    Some(reset), // 1  Reset
    Some(trap),  // 2  NMI
    Some(trap),  // 3  HardFault
    Some(trap),  // 4  MemManage
    Some(trap),  // 5  BusFault
    Some(trap),  // 6  UsageFault
    Some(trap),  // 7  SecureFault
    None,        // 8
    None,        // 9
    None,        // 10
    Some(trap),  // 11 SVCall
    Some(trap),  // 12 DebugMonitor
    None,        // 13
    Some(trap),  // 14 PendSV
    Some(trap),  // 15 SysTick
];

extern "C" {
    static mut __sdata: u32;
    static mut __edata: u32;
    static __sidata: u32;
    static mut __sbss: u32;
    static mut __ebss: u32;
}

/// # Safety
/// Only the boot ROM calls this, once, with the stack set from the table.
#[no_mangle]
pub unsafe extern "C" fn reset() -> ! {
    // The FPU first: the target is eabihf, so any later code may use it.
    let cpacr = read_volatile(reg::SCB_CPACR as *const u32);
    write_volatile(reg::SCB_CPACR as *mut u32, cpacr | 0xf << 20);
    asm!("dsb", "isb", options(nostack, preserves_flags));

    let mut src = &raw const __sidata;
    let mut dst = &raw mut __sdata;
    while dst < &raw mut __edata {
        write_volatile(dst, read_volatile(src));
        dst = dst.add(1);
        src = src.add(1);
    }
    let mut dst = &raw mut __sbss;
    while dst < &raw mut __ebss {
        write_volatile(dst, 0);
        dst = dst.add(1);
    }
    main()
}

/// Parks the core. Not `bkpt`: with no debugger attached that escalates to
/// HardFault, which is this handler, and a fault inside it locks the core up.
unsafe extern "C" fn trap() -> ! {
    loop {
        asm!("wfi", options(nomem, nostack, preserves_flags));
    }
}

#[panic_handler]
fn panic(_: &PanicInfo) -> ! {
    loop {
        unsafe { asm!("wfi", options(nomem, nostack, preserves_flags)) };
    }
}

// ---------------------------------------------------------------- main

fn main() -> ! {
    unsafe {
        unreset(reg::RESET_IO_BANK0 | reg::RESET_PADS_BANK0);
        sio_output(LED);
    }
    loop {
        unsafe { write_volatile(reg::SIO_GPIO_OUT_XOR as *mut u32, 1 << LED) };
        delay(1_000_000);
    }
}

unsafe fn unreset(bits: u32) {
    write_volatile((reg::RESETS_RESET + reg::CLEAR) as *mut u32, bits);
    while read_volatile(reg::RESETS_RESET_DONE as *const u32) & bits != bits {}
}

/// Hands GPIO `n` to SIO as an output.
unsafe fn sio_output(n: usize) {
    let pad = (reg::PADS_BANK0 + 4 + 4 * n) as *mut u32;
    let v = read_volatile(pad);
    write_volatile(pad, (v & !(reg::PAD_OD | reg::PAD_ISO)) | reg::PAD_IE);
    write_volatile((reg::IO_BANK0 + 8 * n + 4) as *mut u32, reg::FUNCSEL_SIO);
    write_volatile(reg::SIO_GPIO_OE_SET as *mut u32, 1 << n);
}

fn delay(cycles: u32) {
    for _ in 0..cycles {
        unsafe { asm!("nop", options(nomem, nostack, preserves_flags)) };
    }
}
