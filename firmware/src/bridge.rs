//! The command line over USB: one command a line, one JSON line back.
//!
//! The probing commands are tang-verilog's C bridge (`harness/firmware`,
//! version 3) command for command, reply for reply, so `harness.py` and
//! xa-pico-gpu's `hostlink.py` / `scenario.py` drive this firmware unchanged:
//!
//! ```text
//! ping  status  spi <hex>  spib <n>  stream <n> <port> <free>  freq <hz>
//! reset [ms]  irqwait [ms]  wiretest  bootsel
//! hstx <sys|usb> <div> | off   hstxw <n> <free>   hstxprobe [words] [pattern]
//! hstxload <n> [p]   hstxrep <reps> <free>
//! ```
//!
//! Lines starting with `#` are comments to those tools, so nothing here
//! prints anything else unprompted. Two differences: `stream` and `hstxrep`
//! move data with the CPU rather than DMA, and `hstx` reports the clk_hstx it
//! set rather than one it measured.
//!
//! Added for the game ([`crate::app`]):
//!
//! ```text
//! demo [name]        list the built-in ROMs, or load one and run it
//! rom <n> <mode>     the next n bytes are a ROM (mode: VideoMode code); run it
//! run | stop         resume / pause the game
//! input <buttons>    the buttons held from the next frame on (0..255)
//! surface [vga|qvga] the surface xa draws on: QVGA (320×240, doubled to
//!                    HDMI) by default where `CAPS` has it, VGA (640×480)
//! persp [on|off]     perspective-correct textures (on by default)
//! vsync [on|off|<n>] a frame per VSYNC, shown (on, the default); or back to
//!                    back, never shown (off) or every nth shown: the
//!                    board's own rate, past the display's 60 Hz
//! game               the game's state and its last frame's numbers
//! diag [log]         why the board last reset (fault, panic or hang), with
//!                    the USB state and events before it; `log` adds this
//!                    life's USB events
//! diag fault|panic|hang|stack|reboot
//!                    die on purpose, to check the record (the board resets)
//! ```
//!
//! Every command that drives the FPGA pauses the game first: a probe and a
//! frame must not share the wires.

use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use core::fmt::Write;

use kessel_vm::device::VideoMode;
use kessel_xa::hstx;

use crate::app::App;
use crate::demos;
use crate::diag;
use crate::link::{self, CIPO, COPI, CS, HSTX_CLK, HSTX_D0, IRQ, RESET, SCK, VSYNC};
use crate::rp::{self, edges, gpio, timer};
use crate::usb::Usb;
use crate::HEAP;

pub const FW_VERSION: u32 = 3;
const MAX_SPI_BYTES: usize = 4096;
pub const LINE_MAX: usize = 16 + 2 * MAX_SPI_BYTES;
const NOT_READY: &str = "not ready: VSYNC is not toggling, nothing was driven";
const STREAM_CHUNK: usize = 2048;
const REP_WORDS: usize = 48 * 1024;
const MAX_ROM: usize = 0x1_0000 - 0x100;

pub struct Bridge {
    pub usb: Usb,
    pub spi_hz: u32,
    pub hstx_hz: u32,
    spi_ok: u32,
    spi_refused: u32,
    rep: Vec<u32>,
    rep_payload: u32,
    pub app: App,
}

impl Write for Usb {
    fn write_str(&mut self, s: &str) -> core::fmt::Result {
        self.write(s.as_bytes());
        Ok(())
    }
}

macro_rules! out {
    ($b:expr, $($t:tt)*) => {{ let _ = write!($b.usb, $($t)*); }};
}

fn atol(s: Option<&str>) -> i64 {
    let Some(s) = s else { return 0 };
    let (neg, s) = match s.strip_prefix('-') {
        Some(r) => (true, r),
        None => (false, s),
    };
    let mut v: i64 = 0;
    for c in s.bytes() {
        if !c.is_ascii_digit() {
            break;
        }
        v = v.saturating_mul(10).saturating_add((c - b'0') as i64);
    }
    if neg {
        -v
    } else {
        v
    }
}

/// `strtol(s, NULL, 0)`: decimal, `0x` hex, or a leading `0` octal.
fn strtol0(s: Option<&str>) -> i64 {
    let Some(s) = s else { return 0 };
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        i64::from_str_radix(
            h.split(|c: char| !c.is_ascii_hexdigit())
                .next()
                .unwrap_or(""),
            16,
        )
        .unwrap_or(0)
    } else if s.len() > 1 && s.starts_with('0') {
        i64::from_str_radix(
            s.split(|c: char| !('0'..='7').contains(&c))
                .next()
                .unwrap_or(""),
            8,
        )
        .unwrap_or(0)
    } else {
        atol(Some(s))
    }
}

fn hexval(c: u8) -> Option<u8> {
    match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        b'A'..=b'F' => Some(c - b'A' + 10),
        _ => None,
    }
}

impl Bridge {
    pub fn handle_overflow(&mut self) {
        self.error("line too long");
    }

    pub const fn new() -> Bridge {
        Bridge {
            usb: Usb::new(),
            spi_hz: 0,
            hstx_hz: 0,
            spi_ok: 0,
            spi_refused: 0,
            rep: Vec::new(),
            rep_payload: 0,
            app: App::new(),
        }
    }

    fn error(&mut self, msg: &str) {
        out!(self, "{{\"ok\":false,\"error\":\"{}\"}}\n", msg);
    }

    /// `n` raw bytes that follow the command line, within `timeout_us`.
    fn in_bytes(&mut self, dst: &mut [u8], timeout_us: u64) -> bool {
        let until = timer::now_us() + timeout_us;
        let mut got = 0;
        while got < dst.len() {
            match self.usb.read_byte() {
                Some(b) => {
                    dst[got] = b;
                    got += 1;
                }
                None => {
                    if timer::now_us() > until {
                        return false;
                    }
                    self.usb.poll();
                }
            }
        }
        true
    }

    fn in_words(&mut self, dst: &mut [u32], timeout_us: u64) -> bool {
        let mut bytes = vec![0u8; dst.len() * 4];
        if !self.in_bytes(&mut bytes, timeout_us) {
            return false;
        }
        for (w, b) in dst.iter_mut().zip(bytes.chunks_exact(4)) {
            *w = u32::from_le_bytes([b[0], b[1], b[2], b[3]]);
        }
        true
    }

    pub fn handle(&mut self, line: &str) {
        let mut it = line.split_ascii_whitespace();
        let Some(cmd) = it.next() else { return };
        let arg = it.next();
        let rest: Vec<&str> = it.collect();
        let drives = matches!(
            cmd,
            "spi"
                | "spib"
                | "stream"
                | "reset"
                | "wiretest"
                | "bootsel"
                | "hstx"
                | "hstxw"
                | "hstxprobe"
                | "hstxrep"
        );
        if drives {
            self.app.pause();
        }
        match cmd {
            "ping" => out!(
                self,
                "{{\"ok\":true,\"fw\":\"kessel-firmware\",\"version\":{FW_VERSION},\"board\":\"pico2\",\"harness\":\"v2\",\"game\":\"{}\"}}\n",
                self.app.name
            ),
            "status" => self.status(),
            "spi" => self.spi(arg.unwrap_or("")),
            "spib" => self.spib(arg),
            "stream" => self.stream(arg, rest.first().copied(), rest.get(1).copied()),
            "freq" => {
                let hz = atol(arg);
                if !(10_000..=16_000_000).contains(&hz) {
                    return self.error("freq: 10000..16000000");
                }
                self.spi_hz = link::spi_baud(hz as u32);
                out!(self, "{{\"ok\":true,\"spi_hz\":{}}}\n", self.spi_hz);
            }
            "reset" => {
                let ms = if arg.is_some() { atol(arg) } else { 10 };
                if !(1..=5000).contains(&ms) {
                    return self.error("reset: 1..5000 ms");
                }
                gpio::put(RESET, true);
                gpio::output(RESET);
                timer::delay_ms(ms as u64);
                link::release(RESET);
                out!(self, "{{\"ok\":true,\"ms\":{ms}}}\n");
            }
            "irqwait" => {
                let ms = if arg.is_some() { atol(arg) } else { 100 };
                if !(1..=10_000).contains(&ms) {
                    return self.error("irqwait: 1..10000 ms");
                }
                let start_rises = edges::get(edges::IRQ).rises;
                let start = timer::now_us();
                let deadline = start + ms as u64 * 1000;
                while edges::get(edges::IRQ).rises == start_rises && timer::now_us() < deadline {
                    self.usb.poll();
                }
                let e = edges::get(edges::IRQ);
                if e.rises == start_rises {
                    return self.error("irqwait: timeout");
                }
                out!(self, "{{\"ok\":true,\"waited_us\":{}}}\n", e.last_us.saturating_sub(start));
            }
            "wiretest" => self.wiretest(),
            "hstx" => self.hstx(arg, rest.first().copied()),
            "hstxw" => self.hstxw(arg, rest.first().copied()),
            "hstxprobe" => self.hstxprobe(arg, rest.first().copied()),
            "hstxload" => self.hstxload(arg, rest.first().copied()),
            "hstxrep" => self.hstxrep(arg, rest.first().copied()),
            "bootsel" => {
                out!(self, "{{\"ok\":true}}\n");
                self.usb.flush();
                timer::delay_ms(100);
                link::release_all();
                rp::reboot_to_bootsel();
            }
            "demo" => self.demo(arg),
            "rom" => self.rom(arg, rest.first().copied()),
            "run" => {
                if !self.app.loaded() {
                    return self.error("run: nothing loaded (demo or rom)");
                }
                self.rep = Vec::new();
                self.app.resume();
                out!(self, "{{\"ok\":true,\"game\":\"{}\"}}\n", self.app.name);
            }
            "stop" => {
                self.app.pause();
                if self.app.owns_hstx {
                    link::hstx_off();
                    self.hstx_hz = 0;
                    self.app.owns_hstx = false;
                }
                out!(self, "{{\"ok\":true}}\n");
            }
            "input" => {
                let b = strtol0(arg);
                if !(0..=255).contains(&b) || arg.is_none() {
                    return self.error("input: <buttons 0..255>");
                }
                self.app.input = b as u8;
                out!(self, "{{\"ok\":true,\"buttons\":{b}}}\n");
            }
            "game" => self.game(),
            "persp" => {
                match arg {
                    None => {}
                    Some("on") => self.app.set_persp(true),
                    Some("off") => self.app.set_persp(false),
                    Some(_) => return self.error("persp: on | off"),
                }
                let on = self.app.persp;
                out!(self, "{{\"ok\":true,\"persp\":{on}}}\n");
            }
            "vsync" => {
                match arg {
                    None => {}
                    Some("on") => self.app.swap_every = 1,
                    Some("off") => self.app.swap_every = 0,
                    Some(n) => match n.parse::<u32>() {
                        Ok(n) if n >= 1 => self.app.swap_every = n,
                        _ => return self.error("vsync: on | off | <frames between swaps>"),
                    },
                }
                let n = self.app.swap_every;
                out!(self, "{{\"ok\":true,\"vsync\":{n}}}\n");
            }
            "surface" => {
                use kessel_xa::Mode;
                match arg {
                    None => {}
                    Some("vga") => self.app.set_surface(Mode::Vga),
                    Some("qvga") => self.app.set_surface(Mode::Qvga),
                    Some(_) => return self.error("surface: vga | qvga"),
                }
                let name = |m: Mode| if m == Mode::Qvga { "qvga" } else { "vga" };
                let (now, want, caps) =
                    (name(self.app.surface()), name(self.app.want), self.app.caps);
                out!(
                    self,
                    "{{\"ok\":true,\"surface\":\"{now}\",\"want\":\"{want}\",\"caps\":{caps}}}\n"
                );
            }
            "diag" => self.diag(arg),
            _ => self.error("unknown command"),
        }
    }

    // ------------------------------------------------------------ status

    fn edge(&mut self, name: &str, e: edges::Edge) {
        let age = if e.last_us != 0 {
            timer::now_us() - e.last_us
        } else {
            0
        };
        let hz = if e.last_us != 0 && age < 1_000_000 && e.period_us != 0 {
            1e6 / e.period_us as f64
        } else {
            0.0
        };
        let age_ms: i64 = if e.last_us != 0 {
            (age / 1000) as i64
        } else {
            -1
        };
        out!(
            self,
            "\"{name}\":{{\"hz\":{hz:.2},\"rises\":{},\"age_ms\":{age_ms}}}",
            e.rises
        );
    }

    fn status(&mut self) {
        out!(
            self,
            "{{\"ok\":true,\"ready\":{},\"uptime_ms\":{},\"spi_hz\":{},\"spi_ok\":{},\"spi_refused\":{},\"pins\":{{",
            link::fpga_ready(),
            timer::now_us() / 1000,
            self.spi_hz,
            self.spi_ok,
            self.spi_refused
        );
        for (i, p) in link::PINS.iter().enumerate() {
            out!(
                self,
                "{}\"{}\":{}",
                if i > 0 { "," } else { "" },
                p.0,
                gpio::get(p.1) as u8
            );
        }
        out!(self, "}},");
        self.edge("vsync", edges::get(edges::VSYNC));
        out!(self, ",");
        self.edge("irq", edges::get(edges::IRQ));
        out!(self, "}}\n");
    }

    fn game(&mut self) {
        let (used, peak, size) = HEAP.stats();
        let a = &self.app;
        let s = a.last;
        let err = a.error.clone().unwrap_or_default();
        let (name, running, frame, fps, input, vsync) = (
            a.name.clone(),
            a.running,
            a.frame,
            a.fps,
            a.input,
            a.swap_every,
        );
        let surface = if a.surface() == kessel_xa::Mode::Qvga {
            "qvga"
        } else {
            "vga"
        };
        out!(
            self,
            "{{\"ok\":true,\"game\":\"{name}\",\"running\":{running},\"frame\":{frame},\"fps\":{fps},\"buttons\":{input},\
\"surface\":\"{surface}\",\"vsync\":{vsync},\"error\":\"{}\",\"last\":{{\"tang_words\":{},\"words\":{},\"tris\":{},\"rects\":{},\"scenes\":{},\"guard_dropped\":{},\"persp\":{},\
\"packets\":{},\"waits\":{},\"max_words\":{},\"run_us\":{},\"send_us\":{},\
\"timing\":{{\"draws\":{},\"draw_us\":{},\"submit_us\":{},\"overlay_us\":{},\"end_us\":{}}}}},\"heap\":{{\"used\":{used},\"peak\":{peak},\"size\":{size}}}}}\n",
            json_escape(&err),
            s.tang_words,
            s.xa.words,
            s.xa.tris,
            s.xa.rects,
            s.xa.scenes,
            s.xa.guard_dropped,
            s.xa.persp,
            s.packets,
            s.waits,
            s.max_words,
            s.run_us,
            s.send_us,
            s.timing.draws,
            s.timing.draw,
            s.timing.submit,
            s.timing.overlay,
            s.timing.end
        );
    }

    fn diag(&mut self, arg: Option<&str>) {
        let die = |what: &str| matches!(what, "fault" | "panic" | "hang" | "stack" | "reboot");
        match arg {
            None | Some("log") => diag::report(&mut self.usb, arg.is_some()),
            Some(what) if die(what) => {
                out!(self, "{{\"ok\":true,\"dying\":\"{what}\"}}\n");
                self.usb.flush();
                link::release_all();
                match what {
                    // An undefined instruction: a UsageFault, escalated.
                    "fault" => unsafe {
                        core::arch::asm!("udf #0");
                    },
                    "panic" => panic!("diag panic"),
                    // Spin without feeding the watchdog.
                    "hang" => loop {
                        core::hint::spin_loop();
                    },
                    "stack" => {
                        let _ = recurse(0);
                    }
                    _ => diag::requested_reboot(),
                }
                diag::requested_reboot();
            }
            _ => self.error("diag: [log | fault | panic | hang | stack | reboot]"),
        }
    }

    fn demo(&mut self, name: Option<&str>) {
        let Some(name) = name else {
            out!(self, "{{\"ok\":true,\"demos\":[");
            for (i, d) in demos::DEMOS.iter().enumerate() {
                out!(self, "{}\"{}\"", if i > 0 { "," } else { "" }, d.0);
            }
            out!(self, "],\"game\":\"{}\"}}\n", self.app.name);
            return;
        };
        let Some(&(n, rom, mode)) = demos::DEMOS.iter().find(|d| d.0 == name) else {
            return self.error("demo: no such demo (demo lists them)");
        };
        self.load(n, rom, mode);
    }

    fn load(&mut self, name: &str, rom: &[u8], mode: u8) {
        let Some(mode) = VideoMode::from_code(mode) else {
            return self.error("rom: bad mode");
        };
        self.rep = Vec::new();
        self.app.heap_frees();
        match self.app.load(name, rom, mode) {
            Ok(()) => out!(
                self,
                "{{\"ok\":true,\"game\":\"{name}\",\"bytes\":{},\"mode\":\"{mode:?}\"}}\n",
                rom.len()
            ),
            Err(e) => {
                let e = json_escape(&e);
                out!(self, "{{\"ok\":false,\"error\":\"{e}\"}}\n");
            }
        }
    }

    fn rom(&mut self, n: Option<&str>, mode: Option<&str>) {
        let n = atol(n);
        if !(1..=MAX_ROM as i64).contains(&n) || mode.is_none() {
            return self.error("rom: <n 1..65280> <mode>");
        }
        let mode = atol(mode);
        // Free the running game first: its machine and this ROM may not fit
        // side by side.
        self.app = App::new();
        let mut rom = vec![0u8; n as usize];
        if !self.in_bytes(&mut rom, 5_000_000) {
            return self.error("rom: timeout waiting for data");
        }
        self.load("rom", &rom, mode as u8);
    }

    // ------------------------------------------------------------ SPI

    fn spi(&mut self, hex: &str) {
        let h = hex.as_bytes();
        if h.is_empty() || !h.len().is_multiple_of(2) || h.len() / 2 > MAX_SPI_BYTES {
            return self.error("spi: need 1..4096 bytes of hex");
        }
        let mut tx = vec![0u8; h.len() / 2];
        for (i, b) in tx.iter_mut().enumerate() {
            match (hexval(h[2 * i]), hexval(h[2 * i + 1])) {
                (Some(hi), Some(lo)) => *b = hi << 4 | lo,
                _ => return self.error("spi: bad hex"),
            }
        }
        if !link::fpga_ready() {
            self.spi_refused += 1;
            return self.error(NOT_READY);
        }
        let mut rx = vec![0u8; tx.len()];
        link::spi_xfer(&tx, &mut rx);
        self.spi_ok += 1;
        out!(self, "{{\"ok\":true,\"rx\":\"");
        for b in rx {
            out!(self, "{b:02x}");
        }
        out!(self, "\"}}\n");
    }

    fn spib(&mut self, arg: Option<&str>) {
        let n = atol(arg);
        if !(1..=MAX_SPI_BYTES as i64).contains(&n) {
            return self.error("spib: 1..4096 bytes");
        }
        let mut tx = vec![0u8; n as usize];
        if !self.in_bytes(&mut tx, 2_000_000) {
            return self.error("spib: timeout waiting for data");
        }
        if !link::fpga_ready() {
            self.spi_refused += 1;
            return self.error(NOT_READY);
        }
        let mut rx = vec![0u8; tx.len()];
        link::spi_xfer(&tx, &mut rx);
        self.spi_ok += 1;
        out!(
            self,
            "{{\"ok\":true,\"n\":{n},\"rx0\":\"{:02x}\"}}\n",
            rx[0]
        );
    }

    fn stream(&mut self, arg: Option<&str>, a_port: Option<&str>, a_free: Option<&str>) {
        let n = atol(arg);
        if n < 4 || n % 4 != 0 || a_port.is_none() || a_free.is_none() {
            return self.error("stream: <n (multiple of 4)> <port> <free>");
        }
        let port = strtol0(a_port) as u8;
        let free_reg = strtol0(a_free) as u8;
        let mut left = n as usize;
        let mut buf = vec![0u8; STREAM_CHUNK];
        let have = left.min(STREAM_CHUNK);
        if !self.in_bytes(&mut buf[..have], 2_000_000) {
            return self.error("stream: timeout waiting for data");
        }
        if !link::fpga_ready() {
            let mut rest = left - have;
            while rest > 0 {
                let k = rest.min(STREAM_CHUNK);
                if !self.in_bytes(&mut buf[..k], 2_000_000) {
                    break;
                }
                rest -= k;
            }
            self.spi_refused += 1;
            return self.error(NOT_READY);
        }
        link::spi_pins_on();
        let (mut xfers, mut waits) = (0u32, 0u32);
        let mut err: Option<&str> = None;
        let (mut have, mut off) = (have, 0usize);
        let mut until = timer::now_us() + 2_000_000;
        while left > 0 {
            let Some(fr) = link::reg_read16(free_reg) else {
                err = Some("stream: bad sync byte");
                break;
            };
            let room = fr as usize * 4;
            if room == 0 {
                waits += 1;
                if timer::now_us() > until {
                    err = Some("stream: FIFO stays full");
                    break;
                }
                continue;
            }
            until = timer::now_us() + 2_000_000;
            let k = (have - off).min(room);
            gpio::put(CS, true);
            let mut rx0 = [0u8; 1];
            link::spi_exchange(&[port & 0x7F], &mut rx0);
            if rx0[0] != kessel_xa::regs::SYNC {
                gpio::put(CS, false);
                err = Some("stream: bad sync byte");
                break;
            }
            link::spi_send(&buf[off..off + k]);
            gpio::put(CS, false);
            xfers += 1;
            off += k;
            left -= k;
            if off == have && left > 0 {
                have = left.min(STREAM_CHUNK);
                off = 0;
                if !self.in_bytes(&mut buf[..have], 2_000_000) {
                    err = Some("stream: timeout waiting for data");
                    break;
                }
            }
        }
        link::spi_pins_off();
        if let Some(e) = err {
            return self.error(e);
        }
        self.spi_ok += xfers;
        out!(
            self,
            "{{\"ok\":true,\"n\":{n},\"xfers\":{xfers},\"waits\":{waits}}}\n"
        );
    }

    // ------------------------------------------------------------ wiretest

    /// Reads {IRQ, CIPO} for 1 ms, split by VSYNC's level; the FPGA's probe
    /// design returns a line's number there. `-1` when it is not steady.
    fn read_code(toggle: Option<u32>) -> i32 {
        let mut count = [[0u32; 4]; 2];
        let mut prev_vs = 2u32;
        let mut changed = 0u64;
        if let Some(t) = toggle {
            let warm = timer::now_us() + 100;
            while timer::now_us() < warm {
                gpio::toggle(t);
            }
        }
        let end = timer::now_us() + 1000;
        loop {
            let now = timer::now_us();
            if now >= end {
                break;
            }
            if let Some(t) = toggle {
                gpio::toggle(t);
            }
            let v = gpio::all();
            let vs = v >> VSYNC & 1;
            if vs != prev_vs {
                prev_vs = vs;
                changed = now;
                continue;
            }
            if now - changed < 10 {
                continue;
            }
            count[vs as usize][((v >> IRQ & 1) << 1 | (v >> CIPO & 1)) as usize] += 1;
        }
        let mut code = [-1i32; 2];
        for h in 0..2 {
            let (mut total, mut best) = (0u32, 0u32);
            for k in 0..4 {
                total += count[h][k];
                if count[h][k] > best {
                    best = count[h][k];
                    code[h] = k as i32;
                }
            }
            if total < 20 || best * 10 < total * 9 {
                return -1;
            }
        }
        code[1] << 2 | code[0]
    }

    fn wiretest(&mut self) {
        const SAMPLE_US: u64 = 500_000;
        const FPGA_CLK_HZ: f64 = 27_000_000.0;
        const PROBE_BITS: [(u32, u32); 3] = [(CIPO, 10), (IRQ, 11), (VSYNC, 12)];
        const LOOPBACK: [(u32, u32); 9] = [
            (SCK, 1),
            (COPI, 2),
            (CS, 3),
            (RESET, 4),
            (HSTX_D0, 5),
            (HSTX_D0 + 1, 6),
            (HSTX_D0 + 2, 7),
            (HSTX_D0 + 3, 8),
            (HSTX_CLK, 9),
        ];
        link::hstx_off();
        self.hstx_hz = 0;
        edges::disable();
        let to_fpga = link::mask(false);
        let mut pass = true;
        link::release_all();
        timer::delay_ms(10);

        let mut rises = [0u32; 32];
        let mut prev = gpio::all();
        let (mut ever_high, mut ever_low) = (prev, !prev);
        let end = timer::now_us() + SAMPLE_US;
        while timer::now_us() < end {
            let v = gpio::all();
            let mut rise = v & !prev;
            ever_high |= v;
            ever_low |= !v;
            while rise != 0 {
                rises[rise.trailing_zeros() as usize] += 1;
                rise &= rise - 1;
            }
            prev = v;
        }
        out!(self, "{{\"phase1\":[");
        for (i, &(g, bit)) in PROBE_BITS.iter().enumerate() {
            let expect = FPGA_CLK_HZ / (1u32 << (bit + 1)) as f64 * (SAMPLE_US as f64 / 1e6);
            let tol = (expect / 10.0) as i32 + 2;
            let ok = (rises[g as usize] as i32 - (expect + 0.5) as i32).abs() <= tol;
            pass &= ok;
            out!(
                self,
                "{}{{\"sig\":\"{}\",\"rises\":{},\"expect\":{:.0},\"ok\":{ok}}}",
                if i > 0 { "," } else { "" },
                link::pin_name(g),
                rises[g as usize],
                expect
            );
        }
        for g in 0..32u32 {
            if to_fpga & 1 << g == 0 {
                continue;
            }
            let moved = if link::idle_high(g) {
                ever_low >> g & 1
            } else {
                ever_high >> g & 1
            } != 0;
            let ok = rises[g as usize] == 0 && !moved;
            pass &= ok;
            out!(
                self,
                ",{{\"sig\":\"{}\",\"rises\":{},\"high_seen\":{},\"ok\":{ok}}}",
                link::pin_name(g),
                rises[g as usize],
                ever_high & 1 << g != 0
            );
        }
        out!(self, "]");
        if pass {
            out!(self, ",\"phase2\":[");
            for (i, &(d, code_want)) in LOOPBACK.iter().enumerate() {
                gpio::put(d, !link::idle_high(d));
                gpio::output(d);
                timer::delay_us(100);
                let code = Self::read_code((d == HSTX_CLK).then_some(d));
                // RP2350-E9: a pin let go from High floats near 2 V; drive it
                // Low first.
                if !link::idle_high(d) {
                    gpio::put(d, false);
                    timer::delay_us(10);
                }
                link::release(d);
                timer::delay_us(200);
                let ok = code == code_want as i32;
                pass &= ok;
                out!(
                    self,
                    "{}{{\"drive\":\"{}\",\"expect\":{code_want},\"seen\":{code},\"ok\":{ok}}}",
                    if i > 0 { "," } else { "" },
                    link::pin_name(d)
                );
                self.usb.poll();
            }
            let idle = Self::read_code(None);
            let ok = idle < 0;
            pass &= ok;
            out!(self, ",{{\"drive\":\"none\",\"seen\":{idle},\"ok\":{ok}}}]");
        } else {
            out!(self, ",\"phase2\":\"skipped\"");
        }
        link::release_all();
        edges::enable(VSYNC, IRQ);
        out!(self, ",\"ok\":{pass}}}\n");
    }

    // ------------------------------------------------------------ HSTX

    fn hstx(&mut self, arg: Option<&str>, a_div: Option<&str>) {
        let div = atol(a_div);
        // The bridge's link from here on, whatever the game did with it.
        self.app.owns_hstx = false;
        match arg {
            Some("off") => {
                link::hstx_off();
                self.hstx_hz = 0;
            }
            Some(src @ ("sys" | "usb")) if (1..=4).contains(&div) => {
                if !link::fpga_ready() {
                    return self.error(NOT_READY);
                }
                self.hstx_hz = link::hstx_on(src == "usb", div as u32);
            }
            _ => return self.error("hstx: <sys|usb> <div 1..4> | off"),
        }
        out!(
            self,
            "{{\"ok\":true,\"clk_hstx\":{},\"bytes_per_s\":{}}}\n",
            self.hstx_hz,
            self.hstx_hz / 2
        );
    }

    fn hstxw(&mut self, arg: Option<&str>, a_free: Option<&str>) {
        let n = atol(arg);
        if n < 0 || n % 4 != 0 || n > MAX_SPI_BYTES as i64 || a_free.is_none() {
            return self.error("hstxw: <n (multiple of 4, <= 4096)> <free>");
        }
        let words = n as usize / 4;
        let mut buf = vec![0u32; words];
        if !self.in_words(&mut buf, 2_000_000) {
            return self.error("hstxw: timeout waiting for data");
        }
        if self.hstx_hz == 0 {
            return self.error("hstxw: hstx is off");
        }
        if !link::fpga_ready() {
            return self.error(NOT_READY);
        }
        let mut waits = 0;
        link::spi_pins_on();
        let (_, ok) = link::wait_free(
            strtol0(a_free) as u8,
            words as u32 + link::HSTX_GUARD,
            &mut waits,
        );
        link::spi_pins_off();
        if !ok {
            return self.error("hstxw: FIFO stays full");
        }
        let mut pkt = vec![0u32; words + hstx::OVERHEAD];
        let k = hstx::pack(&mut pkt, &buf);
        for &w in &pkt[..k] {
            link::hstx_put(w);
        }
        link::hstx_wait_empty();
        out!(
            self,
            "{{\"ok\":true,\"words\":{words},\"waits\":{waits}}}\n"
        );
    }

    fn hstxprobe(&mut self, arg: Option<&str>, a_pat: Option<&str>) {
        let words = if arg.is_some() { atol(arg) } else { 64 };
        let pat = a_pat.map(|p| strtol0(Some(p)) as u32);
        if !(1..=4096).contains(&words) {
            return self.error("hstxprobe: <words 1..4096> [pattern]");
        }
        if self.hstx_hz == 0 {
            return self.error("hstxprobe: hstx is off");
        }
        let mut edges_seen = [0u32; 5];
        let mut prev = gpio::all();
        let (mut pushed, mut samples, mut clk_high, mut d0_high) = (0u32, 0u32, 0u32, 0u32);
        let end = timer::now_us() + 100_000;
        while timer::now_us() < end {
            if pushed < words as u32 {
                let w = pat.unwrap_or(if pushed & 1 != 0 {
                    0x5A5A_5A5A
                } else {
                    0xA5A5_A5A5
                });
                if link::hstx_try_put(w) {
                    pushed += 1;
                }
            }
            let v = gpio::all();
            let ch = v ^ prev;
            samples += 1;
            clk_high += v >> HSTX_CLK & 1;
            d0_high += v >> HSTX_D0 & 1;
            prev = v;
            for (i, e) in edges_seen.iter_mut().enumerate() {
                *e += ch >> (HSTX_D0 + i as u32) & 1;
            }
        }
        out!(
            self,
            "{{\"ok\":true,\"pushed\":{pushed},\"edges\":{{\"D0\":{},\"D1\":{},\"D2\":{},\"D3\":{},\"CLK\":{}}},\"stat\":\"0x{:08x}\"}}\n",
            edges_seen[0],
            edges_seen[1],
            edges_seen[2],
            edges_seen[3],
            edges_seen[4],
            link::hstx_stat()
        );
        out!(
            self,
            "# samples={samples} clk_high={clk_high} d0_high={d0_high} clk_hstx={}\n",
            self.hstx_hz
        );
    }

    fn hstxload(&mut self, arg: Option<&str>, a_p: Option<&str>) {
        let n = atol(arg);
        let pw = if a_p.is_some() { atol(a_p) } else { 256 };
        if n < 4 || n % 4 != 0 || !(1..=1024).contains(&pw) {
            return self.error("hstxload: <n (multiple of 4)> [words per packet 1..1024]");
        }
        // The game and this buffer do not fit together.
        self.app.pause();
        self.app.heap_frees();
        let words = n as usize / 4;
        let pw = pw as usize;
        let packets = words.div_ceil(pw);
        self.rep = Vec::new();
        self.rep_payload = 0;
        // Under REP_WORDS is not enough: the paused game keeps its heap, and
        // a reservation the heap cannot give aborts — a watchdog reset
        // instead of an answer. Either way the data is still read, so the
        // link stays in step, and the reply says no.
        let fits = words + 2 * packets <= REP_WORDS
            && self.rep.try_reserve_exact(words + 2 * packets).is_ok();
        let mut chunk = vec![0u32; pw];
        let mut left = words;
        while left > 0 {
            let k = left.min(pw);
            if !self.in_words(&mut chunk[..k], 2_000_000) {
                self.rep = Vec::new();
                return self.error("hstxload: timeout waiting for data");
            }
            if fits {
                let at = self.rep.len();
                self.rep.resize(at + k + 2, 0);
                hstx::pack(&mut self.rep[at..], &chunk[..k]);
            }
            self.rep_payload += k as u32;
            left -= k;
        }
        if !fits {
            self.rep = Vec::new();
            self.rep_payload = 0;
            return self.error("hstxload: too large for the buffer");
        }
        out!(
            self,
            "{{\"ok\":true,\"words\":{},\"packets\":{packets},\"buffer_words\":{}}}\n",
            self.rep_payload,
            self.rep.len()
        );
    }

    fn hstxrep(&mut self, arg: Option<&str>, a_free: Option<&str>) {
        let reps = atol(arg);
        if reps < 1 || a_free.is_none() {
            return self.error("hstxrep: <reps> <free>");
        }
        if self.rep.is_empty() {
            return self.error("hstxrep: nothing loaded (hstxload)");
        }
        if self.hstx_hz == 0 {
            return self.error("hstxrep: hstx is off");
        }
        if !link::fpga_ready() {
            return self.error(NOT_READY);
        }
        let free_reg = strtol0(a_free) as u8;
        link::spi_pins_on();
        let (mut waits, mut packets) = (0u32, 0u32);
        let mut err: Option<(&str, i32)> = None;
        let t0 = timer::now_us();
        'outer: for _ in 0..reps {
            let mut off = 0;
            while off < self.rep.len() {
                let n = (self.rep[off + 1] & 0xFFFF) as usize;
                let k = n + 2;
                let (fr, ok) = link::wait_free(free_reg, n as u32 + link::HSTX_GUARD, &mut waits);
                if !ok {
                    err = Some(("hstxrep: FIFO stays full", fr));
                    break 'outer;
                }
                for &w in &self.rep[off..off + k] {
                    link::hstx_put(w);
                }
                off += k;
                packets += 1;
            }
        }
        link::hstx_wait_empty();
        let us = timer::now_us() - t0;
        link::spi_pins_off();
        if let Some((e, fr)) = err {
            out!(
                self,
                "{{\"ok\":false,\"error\":\"{e}\",\"last_free\":{fr},\"packets\":{packets}}}\n"
            );
            return;
        }
        let bytes = self.rep_payload as u64 * 4 * reps as u64;
        let kbps = (bytes * 1000).checked_div(us).unwrap_or(0);
        out!(
            self,
            "{{\"ok\":true,\"bytes\":{bytes},\"us\":{us},\"kb_per_s\":{kbps},\"packets\":{packets},\"waits\":{waits}}}\n"
        );
    }
}

fn json_escape(s: &str) -> String {
    let mut o = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            c if (c as u32) < 0x20 => o.push(' '),
            c => o.push(c),
        }
    }
    o
}

/// Grows the stack until `MSPLIM` stops it: `diag stack`. The depth check
/// is a formality (32 KB runs out long before it) that keeps the recursion
/// from being an unconditional one the compiler may assume never returns.
#[inline(never)]
fn recurse(n: u32) -> u32 {
    let pad = core::hint::black_box([n; 64]);
    if n > 1_000_000 {
        return pad[0];
    }
    pad[n as usize % 64].wrapping_add(recurse(n + 1))
}
