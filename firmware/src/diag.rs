//! What the board knows about its own last death, and the watchdog that makes
//! sure there is a next life to report it in.
//!
//! A hang on the bench used to look like nothing at all: still enumerated,
//! every command timing out, and only a BOOTSEL replug to get the board back
//! — which also wiped whatever state would have explained it. So:
//!
//! - **A record in RAM the reset vector does not clear** (`.uninit`, the first
//!   bytes of SRAM). The main loop, the game and the USB code keep it current
//!   — a breadcrumb of where the loop is, the command being handled, the USB
//!   endpoint state and its last events — so it already holds the story when
//!   something goes wrong, without the failing code having to write it.
//! - **The watchdog**, fed by every loop that is alive (USB polling, bounded
//!   delays). If nothing feeds it for [`WATCHDOG_US`], the chip resets and the
//!   record survives: a reset by the watchdog timer with no fault or panic
//!   written is a *hang*, and the breadcrumb says where.
//! - **One fault handler** for every exception the core can take, entered
//!   through `fault_entry`, which first lifts the stack limit (a stack
//!   overflow arrives here *at* the limit) and then records the stacked PC,
//!   LR and the fault status registers before forcing a watchdog reset.
//! - **`MSPLIM`** at the heap's end, set in `reset`: a stack that grows into
//!   the heap faults at the first push past it instead of quietly corrupting
//!   the free list.
//!
//! The next boot moves the record into [`last`], which the bridge's `diag`
//! command prints.

use core::arch::{asm, global_asm};
use core::fmt::Write;
use core::ptr::{addr_of, addr_of_mut, read_volatile, write_volatile};

use crate::rp::{rd, set, wr};

const MAGIC: u32 = 0x4b45_5353; // "KESS"
const MAGIC_END: u32 = 0x4449_4147; // "DIAG"

/// How long the main loop may go without feeding the watchdog. The longest
/// legitimate unfed stretch is one game frame (tens of ms); everything that
/// waits longer polls USB or sits in a bounded delay, and both feed it.
pub const WATCHDOG_US: u32 = 3_000_000;

const WATCHDOG: usize = 0x400d_8000;
const WD_CTRL: usize = WATCHDOG;
const WD_LOAD: usize = WATCHDOG + 0x04;
const WD_REASON: usize = WATCHDOG + 0x08;
/// SCRATCH0..3: a watchdog reset keeps them (4..7 are the boot ROM's). A
/// second, smaller copy of the record — where the loop was, and for a fault
/// its PC and cause — in case the boot ROM ever uses the RAM the record is in.
const WD_SCRATCH: usize = WATCHDOG + 0x0c;
const SCRATCH_TAG: u32 = 0xd1a6 << 16;
const WD_ENABLE: u32 = 1 << 30;
const WD_TRIGGER: u32 = 1 << 31;
/// Pause while a debugger holds either core, or JTAG is active.
const WD_PAUSE_DBG: u32 = 7 << 24;
const TICKS_WATCHDOG: usize = 0x4010_8000 + 0x30;
const PSM_WDSEL: usize = 0x4001_8000 + 0x08;
/// Every power-manager domain but the two oscillators, as the Pico SDK's
/// `watchdog_reboot` does: a watchdog reset is a whole-chip reset.
const PSM_WDSEL_ALL: u32 = 0x01ff_ffff & !(1 << 2 | 1 << 3);

const PAINT: u32 = 0x5741_4c4c;

// Where the main loop is. Names in [`stage_name`].
pub const S_BOOT: u32 = 1;
pub const S_POLL: u32 = 2;
pub const S_CMD: u32 = 3;
pub const S_TICK: u32 = 4;
pub const S_RUN: u32 = 5;
pub const S_XLATE: u32 = 6;
pub const S_SEND: u32 = 7;
pub const S_IDLE: u32 = 8;

// The I/O the loop is blocked in, if any. Names in [`io_name`].
pub const IO_NONE: u32 = 0;
pub const IO_SPI: u32 = 1;
pub const IO_HSTX: u32 = 2;
pub const IO_DELAY: u32 = 3;

// Counters.
pub const C_SPI_TIMEOUT: usize = 0;
pub const C_HSTX_TIMEOUT: usize = 1;
pub const C_SEQ_ERROR: usize = 2;
pub const C_USB_ERROR: usize = 3;
pub const C_USB_RECOVER: usize = 4;
pub const C_BUS_RESET: usize = 5;
pub const C_SETUP: usize = 6;
pub const C_OUT: usize = 7;
pub const C_IN: usize = 8;
const COUNTERS: usize = 9;
const COUNTER_NAMES: [&str; COUNTERS] = [
    "spi_timeout",
    "hstx_timeout",
    "usb_seq_error",
    "usb_other_error",
    "usb_recover",
    "usb_bus_reset",
    "usb_setup",
    "usb_out",
    "usb_in",
];

// The USB mirror, written by `Usb::poll`.
pub const U_FLAGS: usize = 0;
pub const U_RX: usize = 1;
pub const U_TX: usize = 2;
pub const U_SIE: usize = 3;
pub const U_BC_EP0_IN: usize = 4;
pub const U_BC_EP0_OUT: usize = 5;
pub const U_BC_EP2_IN: usize = 6;
pub const U_BC_EP2_OUT: usize = 7;
pub const U_LAST_OUT_MS: usize = 8;
pub const U_LAST_IN_MS: usize = 9;
pub const U_IN_BUSY_MS: usize = 10;
const USB_WORDS: usize = 11;
/// Bits of `U_FLAGS`.
pub const F_CONFIGURED: u32 = 1;
pub const F_OUT_ARMED: u32 = 2;
pub const F_IN_BUSY: u32 = 4;
pub const F_IN_ZLP: u32 = 8;
pub const F_OUT_PID: u32 = 16;
pub const F_IN_PID: u32 = 32;
pub const F_DTR: u32 = 64;
pub const F_CTL_READ: u32 = 128;
const FLAG_NAMES: [&str; 8] = [
    "configured",
    "out_armed",
    "in_busy",
    "in_zlp",
    "out_pid1",
    "in_pid1",
    "dtr",
    "ctl_read",
];

// USB events, logged by `Usb`. Names in [`event_name`].
pub const E_SETUP: u32 = 1;
pub const E_OUT: u32 = 2;
pub const E_IN: u32 = 3;
pub const E_BUS_RESET: u32 = 4;
pub const E_SIE_ERROR: u32 = 5;
pub const E_ARM_OUT: u32 = 6;
pub const E_ARM_IN: u32 = 7;
pub const E_RECOVER: u32 = 8;
pub const E_EP0_IN: u32 = 9;
pub const E_EP0_OUT: u32 = 10;
pub const E_CMD: u32 = 11;

const LOG: usize = 64;

/// Why the record was closed. None of these (0) at a watchdog reset means a
/// hang: nothing got the chance to write one.
const K_FAULT: u32 = 1;
const K_PANIC: u32 = 2;
const K_REBOOT: u32 = 3;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct Record {
    magic: u32,
    boots: u32,
    kind: u32,
    stage: u32,
    io: u32,
    cmd: [u8; 12],
    uptime_ms: u32,
    heap_used: u32,
    heap_peak: u32,
    // The fault: stacked registers and the SCB's status.
    pc: u32,
    lr: u32,
    xpsr: u32,
    sp: u32,
    exc_return: u32,
    ipsr: u32,
    cfsr: u32,
    hfsr: u32,
    mmfar: u32,
    bfar: u32,
    stack_peak: u32,
    msg: [u8; 96],
    counters: [u32; COUNTERS],
    usb: [u32; USB_WORDS],
    log_head: u32,
    /// `[time_us, kind << 24 | data]` pairs.
    log: [[u32; 2]; LOG],
    magic_end: u32,
}

impl Record {
    const ZERO: Record = Record {
        magic: 0,
        boots: 0,
        kind: 0,
        stage: 0,
        io: 0,
        cmd: [0; 12],
        uptime_ms: 0,
        heap_used: 0,
        heap_peak: 0,
        pc: 0,
        lr: 0,
        xpsr: 0,
        sp: 0,
        exc_return: 0,
        ipsr: 0,
        cfsr: 0,
        hfsr: 0,
        mmfar: 0,
        bfar: 0,
        stack_peak: 0,
        msg: [0; 96],
        counters: [0; COUNTERS],
        usb: [0; USB_WORDS],
        log_head: 0,
        log: [[0; 2]; LOG],
        magic_end: 0,
    };
}

#[link_section = ".uninit"]
static mut REC: Record = Record::ZERO;

static mut LAST: Record = Record::ZERO;
static mut LAST_VALID: bool = false;
static mut REASON: u32 = 0;
static mut SCRATCH: [u32; 4] = [0; 4];

extern "C" {
    static __heap_end: u32;
}
const STACK_TOP: usize = 0x2008_0000;

#[inline(always)]
fn rec() -> *mut Record {
    addr_of_mut!(REC)
}

/// Called once from `reset`, after `.bss` is zeroed and before anything else
/// writes the record: keeps the previous life's record and starts a new one.
pub fn boot() {
    unsafe {
        REASON = rd(WD_REASON);
        for (i, v) in (*addr_of_mut!(SCRATCH)).iter_mut().enumerate() {
            *v = rd(WD_SCRATCH + 4 * i);
            wr(WD_SCRATCH + 4 * i, 0);
        }
        let r = read_volatile(rec());
        let valid = r.magic == MAGIC && r.magic_end == MAGIC_END;
        if valid {
            LAST = r;
            LAST_VALID = true;
        }
        let mut n = Record::ZERO;
        n.magic = MAGIC;
        n.magic_end = MAGIC_END;
        n.boots = if valid { r.boots.wrapping_add(1) } else { 1 };
        n.stage = S_BOOT;
        write_volatile(rec(), n);
    }
    paint_stack();
}

/// Fills the unused stack with [`PAINT`], so [`stack_peak`] can tell how deep
/// it has ever been.
fn paint_stack() {
    let sp: usize;
    unsafe { asm!("mov {}, sp", out(reg) sp, options(nomem, nostack)) };
    let mut p = addr_of!(__heap_end) as usize;
    let end = sp - 256;
    while p < end {
        unsafe { write_volatile(p as *mut u32, PAINT) };
        p += 4;
    }
}

/// The deepest the stack has been, in bytes from its top.
pub fn stack_peak() -> u32 {
    let mut p = addr_of!(__heap_end) as usize;
    while p < STACK_TOP && unsafe { read_volatile(p as *const u32) } == PAINT {
        p += 4;
    }
    (STACK_TOP - p) as u32
}

pub fn stack_size() -> u32 {
    (STACK_TOP - addr_of!(__heap_end) as usize) as u32
}

/// Starts the watchdog. Its tick is clk_ref (the 12 MHz crystal) / 12, so
/// [`init`](crate::rp::clocks::init) must have run.
pub fn watchdog_start() {
    wr(TICKS_WATCHDOG + 4, 12);
    wr(TICKS_WATCHDOG, 1);
    set(PSM_WDSEL, PSM_WDSEL_ALL);
    wr(WD_LOAD, WATCHDOG_US);
    wr(WD_CTRL, WD_ENABLE | WD_PAUSE_DBG);
}

/// Stops a watchdog the previous life left running: it must not fire while
/// the crystal and PLLs come up, before [`watchdog_start`]. `reset` calls it
/// first thing; REASON is unaffected and still read by [`boot`].
pub fn watchdog_stop() {
    crate::rp::clr(WD_CTRL, WD_ENABLE);
}

#[inline(always)]
pub fn feed() {
    wr(WD_LOAD, WATCHDOG_US);
}

/// Resets the chip now, through the watchdog, so the record survives.
pub fn reboot() -> ! {
    unsafe { asm!("cpsid i", options(nomem, nostack)) };
    set(PSM_WDSEL, PSM_WDSEL_ALL);
    wr(WD_LOAD, 0);
    wr(WD_CTRL, WD_TRIGGER);
    loop {
        unsafe { asm!("nop", options(nomem, nostack)) };
    }
}

// ------------------------------------------------------------ breadcrumbs

/// SCRATCH0: the tag, the I/O and the stage.
#[inline(always)]
fn scratch_where() {
    unsafe {
        let r = rec();
        let st = read_volatile(addr_of!((*r).stage));
        let io = read_volatile(addr_of!((*r).io));
        wr(WD_SCRATCH, SCRATCH_TAG | (io & 0xff) << 8 | st & 0xff);
    }
}

#[inline(always)]
pub fn stage(s: u32) {
    unsafe { write_volatile(addr_of_mut!((*rec()).stage), s) };
    scratch_where();
}

#[inline(always)]
pub fn io(s: u32) {
    unsafe { write_volatile(addr_of_mut!((*rec()).io), s) };
    scratch_where();
}

/// The command line being handled: its first 12 bytes.
pub fn cmd(line: &str) {
    let mut c = [0u8; 12];
    let b = line.as_bytes();
    let n = b.len().min(12);
    c[..n].copy_from_slice(&b[..n]);
    unsafe { write_volatile(addr_of_mut!((*rec()).cmd), c) };
    log(E_CMD, u32::from_le_bytes([c[0], c[1], c[2], 0]));
}

pub fn alive(uptime_ms: u32, heap_used: u32, heap_peak: u32) {
    unsafe {
        let r = rec();
        write_volatile(addr_of_mut!((*r).uptime_ms), uptime_ms);
        write_volatile(addr_of_mut!((*r).heap_used), heap_used);
        write_volatile(addr_of_mut!((*r).heap_peak), heap_peak);
    }
}

#[inline(always)]
pub fn count(c: usize) {
    unsafe {
        let p = addr_of_mut!((*rec()).counters[c]);
        write_volatile(p, read_volatile(p).wrapping_add(1));
    }
}

#[inline(always)]
pub fn usb(i: usize, v: u32) {
    unsafe { write_volatile(addr_of_mut!((*rec()).usb[i]), v) };
}

pub fn log(kind: u32, data: u32) {
    unsafe {
        let r = rec();
        let h = read_volatile(addr_of!((*r).log_head));
        let t = crate::rp::timer::now_us() as u32;
        write_volatile(
            addr_of_mut!((*r).log[h as usize % LOG]),
            [t, kind << 24 | (data & 0xff_ffff)],
        );
        write_volatile(addr_of_mut!((*r).log_head), h.wrapping_add(1));
    }
}

// ------------------------------------------------------------ faults

// Every exception lands here. Lift MSPLIM first: a stack overflow is taken
// with SP at the limit, and the handler's own pushes would fault again and
// lock the core up. Then pass the stacked frame and EXC_RETURN on.
global_asm!(
    ".section .text.fault_entry,\"ax\",%progbits",
    ".global fault_entry",
    ".type fault_entry,%function",
    ".thumb_func",
    "fault_entry:",
    "movs r0, #0",
    "msr MSPLIM, r0",
    "tst lr, #4",
    "ite eq",
    "mrseq r0, msp",
    "mrsne r0, psp",
    "mov r1, lr",
    "b {handler}",
    handler = sym fault,
);

extern "C" {
    pub fn fault_entry();
}

const SCB_CFSR: usize = 0xe000_ed28;
const SCB_HFSR: usize = 0xe000_ed2c;
const SCB_MMFAR: usize = 0xe000_ed34;
const SCB_BFAR: usize = 0xe000_ed38;

unsafe extern "C" fn fault(frame: *const u32, exc_return: u32) -> ! {
    let r = rec();
    let ipsr: u32;
    asm!("mrs {}, ipsr", out(reg) ipsr, options(nomem, nostack));
    let f = frame as usize;
    // Only read the frame if it is in RAM: a garbage SP would fault again.
    if (0x2000_0000..0x2008_0000 - 32).contains(&f) {
        (*r).lr = read_volatile(frame.add(5));
        (*r).pc = read_volatile(frame.add(6));
        (*r).xpsr = read_volatile(frame.add(7));
    }
    (*r).sp = f as u32;
    (*r).exc_return = exc_return;
    (*r).ipsr = ipsr;
    (*r).cfsr = rd(SCB_CFSR);
    (*r).hfsr = rd(SCB_HFSR);
    (*r).mmfar = rd(SCB_MMFAR);
    (*r).bfar = rd(SCB_BFAR);
    (*r).stack_peak = stack_peak();
    (*r).kind = K_FAULT;
    wr(WD_SCRATCH + 4, (*r).pc);
    wr(WD_SCRATCH + 8, (*r).cfsr);
    wr(WD_SCRATCH + 12, K_FAULT);
    reboot()
}

struct Msg<'a> {
    buf: &'a mut [u8; 96],
    len: usize,
}

impl Write for Msg<'_> {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        for &b in s.as_bytes() {
            if self.len < self.buf.len() {
                self.buf[self.len] = if b == b'"' || b == b'\\' || b < 0x20 {
                    b' '
                } else {
                    b
                };
                self.len += 1;
            }
        }
        Ok(())
    }
}

pub fn panic(info: &core::panic::PanicInfo) -> ! {
    unsafe {
        asm!("cpsid i", options(nomem, nostack));
        let r = rec();
        let mut m = Msg {
            buf: &mut (*r).msg,
            len: 0,
        };
        if let Some(l) = info.location() {
            let _ = write!(m, "{}:{}: ", l.file(), l.line());
        }
        let _ = write!(m, "{}", info.message());
        (*r).stack_peak = stack_peak();
        (*r).kind = K_PANIC;
        wr(WD_SCRATCH + 12, K_PANIC);
    }
    reboot()
}

/// For `diag reboot`: a reset that is not a hang.
pub fn requested_reboot() -> ! {
    unsafe { (*rec()).kind = K_REBOOT };
    wr(WD_SCRATCH + 12, K_REBOOT);
    reboot()
}

// ------------------------------------------------------------ report

fn stage_name(s: u32) -> &'static str {
    match s {
        S_BOOT => "boot",
        S_POLL => "poll",
        S_CMD => "command",
        S_TICK => "game_tick",
        S_RUN => "game_run_frame",
        S_XLATE => "game_translate",
        S_SEND => "game_send",
        S_IDLE => "idle",
        _ => "?",
    }
}

fn io_name(s: u32) -> &'static str {
    match s {
        IO_NONE => "none",
        IO_SPI => "spi",
        IO_HSTX => "hstx",
        IO_DELAY => "delay",
        _ => "?",
    }
}

fn event_name(k: u32) -> &'static str {
    match k {
        E_SETUP => "setup",
        E_OUT => "out",
        E_IN => "in",
        E_BUS_RESET => "bus_reset",
        E_SIE_ERROR => "sie_error",
        E_ARM_OUT => "arm_out",
        E_ARM_IN => "arm_in",
        E_RECOVER => "recover",
        E_EP0_IN => "ep0_in",
        E_EP0_OUT => "ep0_out",
        E_CMD => "cmd",
        _ => "?",
    }
}

fn kind_name(r: &Record, last: bool) -> &'static str {
    match r.kind {
        _ if !last => "running",
        K_FAULT => "fault",
        K_PANIC => "panic",
        K_REBOOT => "reboot",
        // No handler ran: a watchdog reset with nothing written is a hang;
        // anything else is a power cycle or a reset from outside.
        _ if unsafe { REASON } & 1 != 0 => "hang",
        _ => "reset",
    }
}

fn reason_name() -> &'static str {
    let r = unsafe { REASON };
    if r & 1 != 0 {
        "watchdog_timer"
    } else if r & 2 != 0 {
        "watchdog_force"
    } else {
        "power_on_or_run"
    }
}

fn text(b: &[u8]) -> &str {
    let n = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    let s = &b[..n];
    if s.iter()
        .all(|&c| (0x20..0x7f).contains(&c) && c != b'"' && c != b'\\')
    {
        core::str::from_utf8(s).unwrap_or("")
    } else {
        "?"
    }
}

/// The scratch copy the last reset left, or `null`.
struct Scratch;

impl core::fmt::Display for Scratch {
    fn fmt(&self, f: &mut core::fmt::Formatter) -> core::fmt::Result {
        let [w, pc, cfsr, kind] = unsafe { *addr_of!(SCRATCH) };
        if w >> 16 != SCRATCH_TAG >> 16 {
            return write!(f, "null");
        }
        write!(
            f,
            "{{\"kind\":{kind},\"stage\":\"{}\",\"io\":\"{}\",\"pc\":\"0x{pc:08x}\",\"cfsr\":\"0x{cfsr:08x}\"}}",
            stage_name(w & 0xff),
            io_name(w >> 8 & 0xff)
        )
    }
}

fn write_usb(w: &mut impl Write, u: &[u32; USB_WORDS]) {
    let _ = write!(w, "{{\"flags\":[");
    let mut first = true;
    for (i, n) in FLAG_NAMES.iter().enumerate() {
        if u[U_FLAGS] & 1 << i != 0 {
            let _ = write!(w, "{}\"{n}\"", if first { "" } else { "," });
            first = false;
        }
    }
    let _ = write!(
        w,
        "],\"rx\":{},\"tx\":{},\"sie_status\":\"0x{:08x}\",\"bc_ep0_in\":\"0x{:04x}\",\"bc_ep0_out\":\"0x{:04x}\",\
\"bc_ep2_in\":\"0x{:04x}\",\"bc_ep2_out\":\"0x{:04x}\",\"last_out_ms\":{},\"last_in_ms\":{},\"in_busy_since_ms\":{}}}",
        u[U_RX],
        u[U_TX],
        u[U_SIE],
        u[U_BC_EP0_IN] & 0xffff,
        u[U_BC_EP0_OUT] & 0xffff,
        u[U_BC_EP2_IN] & 0xffff,
        u[U_BC_EP2_OUT] & 0xffff,
        u[U_LAST_OUT_MS],
        u[U_LAST_IN_MS],
        u[U_IN_BUSY_MS],
    );
}

fn write_counters(w: &mut impl Write, c: &[u32; COUNTERS]) {
    let _ = write!(w, "{{");
    for (i, n) in COUNTER_NAMES.iter().enumerate() {
        let _ = write!(w, "{}\"{n}\":{}", if i > 0 { "," } else { "" }, c[i]);
    }
    let _ = write!(w, "}}");
}

fn write_log(w: &mut impl Write, r: &Record) {
    let _ = write!(w, "[");
    let n = (r.log_head as usize).min(LOG);
    for k in 0..n {
        let i = (r.log_head as usize + LOG - n + k) % LOG;
        let [t, e] = r.log[i];
        let _ = write!(
            w,
            "{}[{},\"{}\",\"0x{:06x}\"]",
            if k > 0 { "," } else { "" },
            t,
            event_name(e >> 24),
            e & 0xff_ffff
        );
    }
    let _ = write!(w, "]");
}

fn write_record(w: &mut impl Write, r: &Record, last: bool, with_log: bool) {
    let _ = write!(
        w,
        "{{\"kind\":\"{}\",\"boot\":{},\"uptime_ms\":{},\"stage\":\"{}\",\"io\":\"{}\",\"cmd\":\"{}\",\
\"heap_used\":{},\"heap_peak\":{},\"stack_peak\":{},",
        kind_name(r, last),
        r.boots,
        r.uptime_ms,
        stage_name(r.stage),
        io_name(r.io),
        text(&r.cmd),
        r.heap_used,
        r.heap_peak,
        r.stack_peak,
    );
    if r.kind == K_FAULT {
        let _ = write!(
            w,
            "\"pc\":\"0x{:08x}\",\"lr\":\"0x{:08x}\",\"xpsr\":\"0x{:08x}\",\"sp\":\"0x{:08x}\",\"exc_return\":\"0x{:08x}\",\
\"ipsr\":{},\"cfsr\":\"0x{:08x}\",\"hfsr\":\"0x{:08x}\",\"mmfar\":\"0x{:08x}\",\"bfar\":\"0x{:08x}\",",
            r.pc, r.lr, r.xpsr, r.sp, r.exc_return, r.ipsr, r.cfsr, r.hfsr, r.mmfar, r.bfar
        );
    }
    if r.kind == K_PANIC {
        let _ = write!(w, "\"msg\":\"{}\",", text(&r.msg));
    }
    let _ = write!(w, "\"counters\":");
    write_counters(w, &r.counters);
    let _ = write!(w, ",\"usb\":");
    write_usb(w, &r.usb);
    if with_log {
        let _ = write!(w, ",\"log\":");
        write_log(w, r);
    }
    let _ = write!(w, "}}");
}

/// The `diag` reply: this life's numbers, and the previous life's record.
pub fn report(w: &mut impl Write, with_log: bool) {
    let now = unsafe { read_volatile(rec()) };
    let _ = write!(
        w,
        "{{\"ok\":true,\"boots\":{},\"reset_reason\":\"{}\",\"scratch\":{},\"watchdog_ms\":{},\"stack\":{{\"size\":{},\"peak\":{}}},\"now\":",
        now.boots,
        reason_name(),
        Scratch,
        WATCHDOG_US / 1000,
        stack_size(),
        stack_peak(),
    );
    write_record(w, &now, false, with_log);
    let _ = write!(w, ",\"last\":");
    if unsafe { LAST_VALID } {
        let last = unsafe { *addr_of!(LAST) };
        write_record(w, &last, true, true);
    } else {
        let _ = write!(w, "null");
    }
    let _ = writeln!(w, "}}");
}
