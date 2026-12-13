//! Kessel's host firmware for the RP2350 (Pico 2 on the rp-harness), driving
//! xa-pico-gpu.
//!
//! It is two things on one USB serial port:
//!
//! - **The game** ([`app`]): a Kessel VM running a Kessel3D ROM — the
//!   built-in `demo3d` from power-on — whose frames are translated for xa
//!   ([`kessel_xa`]) and streamed over HSTX. `demo <name>` switches to
//!   another built-in ROM, and `kessel send game.lua` compiles a game on the
//!   PC and sends it (`rom`).
//! - **The bridge** ([`bridge`]): tang-verilog's harness bridge, command for
//!   command, so the probing tools (`harness.py`, xa's `hostlink.py` and
//!   `scenario.py`) work against it unchanged. A probe pauses the game.
//!
//! No crates from outside this repository, no Pico SDK and no picotool:
//!
//! - [`rp`]: clocks, timer, GPIO, edge interrupts, the boot ROM's reboot.
//! - [`usb`]: a CDC-ACM device.
//! - [`link`]: SPI, HSTX and the harness pins.
//! - [`heap`]: the allocator the VM's `alloc` needs.
//!
//! `make firmware` builds it and packs the UF2 with `kessel-uf2`.

#![no_std]
#![no_main]

extern crate alloc;

mod app;
mod bridge;
mod demos;
mod heap;
mod link;
mod rp;
mod usb;

use core::arch::asm;
use core::panic::PanicInfo;
use core::ptr::{addr_of_mut, read_volatile, write_volatile};

use bridge::{Bridge, LINE_MAX};

#[global_allocator]
pub static HEAP: heap::Heap = heap::Heap::empty();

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

type Handler = unsafe extern "C" fn();

const IRQS: usize = 52;

/// Entries 1.. of the vector table; `link.x` writes entry 0 (the stack top).
#[link_section = ".vector_table"]
#[no_mangle]
#[used]
pub static VECTORS: [Option<Handler>; 15 + IRQS] = {
    let mut v: [Option<Handler>; 15 + IRQS] = [Some(trap); 15 + IRQS];
    v[0] = Some(reset);
    // Reserved core entries 7..10 and 13 (table index − 1).
    v[6] = None;
    v[7] = None;
    v[8] = None;
    v[9] = None;
    v[12] = None;
    v[15 + rp::edges::IRQ_NUM as usize] = Some(rp::edges::irq);
    v
};

extern "C" {
    static mut __sdata: u32;
    static mut __edata: u32;
    static __sidata: u32;
    static mut __sbss: u32;
    static mut __ebss: u32;
    static __heap_end: u32;
}

const SCB_VTOR: usize = 0xe000_ed08;
const SCB_CPACR: usize = 0xe000_ed88;

/// # Safety
/// Only the boot ROM calls this, once, with the stack set from the table.
#[no_mangle]
pub unsafe extern "C" fn reset() {
    // The FPU first: the target is eabihf, so any later code may use it.
    let cpacr = read_volatile(SCB_CPACR as *const u32);
    write_volatile(SCB_CPACR as *mut u32, cpacr | 0xf << 20);
    // Our table, whatever the boot ROM left in VTOR.
    write_volatile(SCB_VTOR as *mut u32, 0x1000_0000);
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
    HEAP.init(&raw const __ebss as usize, &raw const __heap_end as usize);
    main()
}

/// Parks the core. Not `bkpt`: with no debugger attached that escalates to
/// HardFault, which is this handler, and a fault inside it locks the core up.
unsafe extern "C" fn trap() {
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

const LED: u32 = 25;

/// The bridge holds the USB rings and the game; a static, not the stack.
static mut BRIDGE: Bridge = Bridge::new();
static mut LINE: [u8; LINE_MAX] = [0; LINE_MAX];

fn main() -> ! {
    rp::clocks::init();
    rp::timer::init();
    rp::gpio::init();
    link::release_all();
    rp::gpio::input(LED, false, false);
    rp::gpio::output(LED);

    // SAFETY: the only references to these statics, taken once here.
    let b = unsafe { &mut *addr_of_mut!(BRIDGE) };
    let line = unsafe { &mut *addr_of_mut!(LINE) };

    b.usb.init();
    b.spi_hz = link::spi_init(1_000_000);
    rp::edges::enable(link::VSYNC, link::IRQ);

    // The default game. It waits for VSYNC before it drives anything.
    let (name, rom, mode) = demos::DEMOS[0];
    if let Some(mode) = kessel_vm::device::VideoMode::from_code(mode) {
        let _ = b.app.load(name, rom, mode);
    }

    let mut len = 0usize;
    let mut overflow = false;
    loop {
        b.usb.poll();
        while let Some(c) = b.usb.read_byte() {
            if c == b'\n' || c == b'\r' {
                if len == 0 && !overflow {
                    continue; // an empty line, or the \n of \r\n
                }
                if overflow {
                    b.handle_overflow();
                } else if let Ok(s) = core::str::from_utf8(&line[..len]) {
                    b.handle(s);
                } else {
                    b.handle("");
                }
                len = 0;
                overflow = false;
                // A command may have read raw bytes after its line; read the
                // next line from where it stopped.
                break;
            }
            if len < LINE_MAX - 1 {
                line[len] = c;
                len += 1;
            } else {
                overflow = true;
            }
        }
        b.app.tick(&mut b.hstx_hz);
        rp::gpio::put(LED, b.app.running);
    }
}
