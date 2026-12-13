//! A USB CDC-ACM device on the RP2350's USB controller: the serial port the
//! bridge's commands arrive on.
//!
//! Polled, not interrupt-driven: [`Usb::poll`] is called from every loop that
//! can wait, and the controller NAKs the host until it is. Endpoints:
//!
//! - EP0, control: enumeration and the CDC line-coding requests.
//! - EP1 IN, interrupt: the CDC notification endpoint (never sent on).
//! - EP2 OUT / IN, bulk, 64 bytes: the data, through two ring buffers.
//!
//! The controller's registers and its DPRAM (endpoint control, buffer
//! control, buffers) are the RP2350 datasheet's §12.7, the same block as the
//! RP2040's with `MAIN_CTRL.PHY_ISO` added. A buffer control word is written
//! in two steps, AVAILABLE last, because the controller runs on clk_usb.

use crate::rp::{self, rd, resets, wr};

const DPRAM: usize = 0x5010_0000;
const REGS: usize = 0x5011_0000;

const ADDR_ENDP: usize = REGS;
const MAIN_CTRL: usize = REGS + 0x40;
const SIE_CTRL: usize = REGS + 0x4c;
const SIE_STATUS: usize = REGS + 0x50;
const BUFF_STATUS: usize = REGS + 0x58;
const EP_STALL_ARM: usize = REGS + 0x68;
const USB_MUXING: usize = REGS + 0x74;
const USB_PWR: usize = REGS + 0x78;

const SIE_SETUP_REC: u32 = 1 << 17;
const SIE_BUS_RESET: u32 = 1 << 19;

// Endpoint control (DPRAM): EPn IN at 8n, OUT at 8n + 4.
const EP_ENABLE: u32 = 1 << 31;
const EP_INT_1BUF: u32 = 1 << 29;
const EP_BULK: u32 = 2 << 26;
const EP_INTERRUPT: u32 = 3 << 26;

// Buffer control (DPRAM): EPn IN at 0x80 + 8n, OUT at 0x84 + 8n.
const BUF_FULL: u32 = 1 << 15;
const BUF_LAST: u32 = 1 << 14;
const BUF_DATA1: u32 = 1 << 13;
const BUF_STALL: u32 = 1 << 11;
const BUF_AVAILABLE: u32 = 1 << 10;

const EP0_BUF: usize = 0x100;
const EP1_IN_BUF: usize = 0x180;
const EP2_OUT_BUF: usize = 0x1c0;
const EP2_IN_BUF: usize = 0x200;

const RX_SIZE: usize = 16 * 1024;
const TX_SIZE: usize = 16 * 1024;

const DEVICE: [u8; 18] = [
    18, 1, 0x00, 0x02, // USB 2.0
    0xEF, 0x02, 0x01, // miscellaneous, IAD
    64,   // EP0
    0x8A, 0x2E, 0x0A, 0x00, // Raspberry Pi, Pico CDC (what the Pico SDK reports)
    0x00, 0x01, // 1.00
    1, 2, 0, // strings: maker, product, no serial
    1,
];

const CONFIG: [u8; 75] = [
    9, 2, 75, 0, 2, 1, 0, 0x80, 50, // 2 interfaces, bus powered, 100 mA
    8, 0x0B, 0, 2, 2, 2, 0, 0, // IAD: interfaces 0..1, CDC ACM
    9, 4, 0, 0, 1, 2, 2, 0, 0, // interface 0: CDC control
    5, 0x24, 0x00, 0x10, 0x01, // header, CDC 1.10
    5, 0x24, 0x01, 0x00, 0x01, // call management
    4, 0x24, 0x02, 0x02, // ACM: line coding and serial state
    5, 0x24, 0x06, 0, 1, // union: 0 controls 1
    7, 5, 0x81, 3, 8, 0, 16, // EP1 IN, interrupt, 8 bytes
    9, 4, 1, 0, 2, 0x0A, 0, 0, 0, // interface 1: CDC data
    7, 5, 0x02, 2, 64, 0, 0, // EP2 OUT, bulk
    7, 5, 0x82, 2, 64, 0, 0, // EP2 IN, bulk
];

const LANGS: [u8; 4] = [4, 3, 0x09, 0x04];

struct Ring<const N: usize> {
    buf: [u8; N],
    head: usize,
    len: usize,
}

impl<const N: usize> Ring<N> {
    const fn new() -> Self {
        Ring {
            buf: [0; N],
            head: 0,
            len: 0,
        }
    }
    fn free(&self) -> usize {
        N - self.len
    }
    fn push(&mut self, b: u8) -> bool {
        if self.len == N {
            return false;
        }
        self.buf[(self.head + self.len) % N] = b;
        self.len += 1;
        true
    }
    fn pop(&mut self) -> Option<u8> {
        if self.len == 0 {
            return None;
        }
        let b = self.buf[self.head];
        self.head = (self.head + 1) % N;
        self.len -= 1;
        Some(b)
    }
}

pub struct Usb {
    configured: bool,
    pending_addr: Option<u8>,
    /// Next PID for EP0 IN and the bulk / interrupt endpoints.
    ep0_pid: bool,
    out_pid: bool,
    in_pid: bool,
    out_armed: bool,
    in_busy: bool,
    /// The last bulk IN packet was full, so a short one must follow.
    in_zlp: bool,
    /// EP0 IN data still to send for the current control read.
    ctl: &'static [u8],
    ctl_dyn: [u8; 64],
    ctl_dyn_len: usize,
    ctl_zlp: bool,
    /// A control read is in progress: its status stage is an OUT from the host.
    ctl_read: bool,
    /// SET_LINE_CODING's data stage is due on EP0 OUT.
    line_coding_out: bool,
    line_coding: [u8; 7],
    pub dtr: bool,
    rx: Ring<RX_SIZE>,
    tx: Ring<TX_SIZE>,
}

fn ep_ctrl(addr: usize, v: u32) {
    wr(DPRAM + addr, v);
}

/// Arms a buffer: everything but AVAILABLE first, then AVAILABLE.
fn arm(buf_ctrl: usize, v: u32) {
    wr(DPRAM + buf_ctrl, v);
    rp::spin(12);
    wr(DPRAM + buf_ctrl, v | BUF_AVAILABLE);
}

fn write_buf(at: usize, data: &[u8]) {
    for (k, chunk) in data.chunks(4).enumerate() {
        let mut w = [0u8; 4];
        w[..chunk.len()].copy_from_slice(chunk);
        wr(DPRAM + at + 4 * k, u32::from_le_bytes(w));
    }
}

fn read_buf(at: usize, out: &mut [u8]) {
    for (k, chunk) in out.chunks_mut(4).enumerate() {
        let w = rd(DPRAM + at + 4 * k).to_le_bytes();
        chunk.copy_from_slice(&w[..chunk.len()]);
    }
}

impl Usb {
    pub const fn new() -> Usb {
        Usb {
            configured: false,
            pending_addr: None,
            ep0_pid: true,
            out_pid: false,
            in_pid: false,
            out_armed: false,
            in_busy: false,
            in_zlp: false,
            ctl: &[],
            ctl_dyn: [0; 64],
            ctl_dyn_len: 0,
            ctl_zlp: false,
            ctl_read: false,
            line_coding_out: false,
            line_coding: [0x00, 0xC2, 0x01, 0x00, 0, 0, 8], // 115200 8N1
            dtr: false,
            rx: Ring::new(),
            tx: Ring::new(),
        }
    }

    pub fn init(&mut self) {
        resets::reset(resets::USBCTRL);
        resets::unreset(resets::USBCTRL);
        for k in (0..4096).step_by(4) {
            wr(DPRAM + k, 0);
        }
        wr(USB_MUXING, 1 | 1 << 3); // TO_PHY, SOFTCON
        wr(USB_PWR, 1 << 2 | 1 << 3); // VBUS_DETECT, its override
        wr(MAIN_CTRL, 1); // CONTROLLER_EN (and PHY_ISO cleared)
        wr(SIE_CTRL, 1 << 29); // EP0_INT_1BUF
        ep_ctrl(
            0x08,
            EP_ENABLE | EP_INT_1BUF | EP_INTERRUPT | EP1_IN_BUF as u32,
        );
        ep_ctrl(0x14, EP_ENABLE | EP_INT_1BUF | EP_BULK | EP2_OUT_BUF as u32);
        ep_ctrl(0x10, EP_ENABLE | EP_INT_1BUF | EP_BULK | EP2_IN_BUF as u32);
        rp::set(SIE_CTRL, 1 << 16); // PULLUP_EN: the host sees us now
    }

    // ------------------------------------------------------------ data

    pub fn read_byte(&mut self) -> Option<u8> {
        self.rx.pop()
    }

    /// Queues bytes; waits (polling) while the queue is full. Drops them if
    /// no host is configured, rather than blocking forever.
    pub fn write(&mut self, data: &[u8]) {
        for &b in data {
            while !self.tx.push(b) {
                if !self.configured {
                    return;
                }
                self.poll();
            }
        }
    }

    /// Waits until everything queued has gone, or the host stopped reading.
    pub fn flush(&mut self) {
        let start = rp::timer::now_us();
        while self.configured && (self.tx.len > 0 || self.in_busy) {
            self.poll();
            if rp::timer::now_us() - start > 500_000 {
                break;
            }
        }
    }

    fn send_bulk(&mut self) {
        if !self.configured || self.in_busy {
            return;
        }
        let n = self.tx.len.min(64);
        if n == 0 && !self.in_zlp {
            return;
        }
        let mut pkt = [0u8; 64];
        for b in pkt.iter_mut().take(n) {
            *b = self.tx.pop().unwrap_or(0);
        }
        write_buf(EP2_IN_BUF, &pkt[..n]);
        let pid = if self.in_pid { BUF_DATA1 } else { 0 };
        self.in_pid = !self.in_pid;
        arm(0x90, n as u32 | BUF_FULL | BUF_LAST | pid);
        self.in_busy = true;
        self.in_zlp = n == 64 && self.tx.len == 0;
    }

    fn arm_out(&mut self) {
        if self.configured && !self.out_armed && self.rx.free() >= 64 {
            let pid = if self.out_pid { BUF_DATA1 } else { 0 };
            arm(0x94, 64 | BUF_LAST | pid);
            self.out_armed = true;
        }
    }

    // ------------------------------------------------------------ events

    pub fn poll(&mut self) {
        let st = rd(SIE_STATUS);
        if st & SIE_BUS_RESET != 0 {
            wr(SIE_STATUS, SIE_BUS_RESET);
            wr(ADDR_ENDP, 0);
            self.configured = false;
            self.pending_addr = None;
            self.out_armed = false;
            self.in_busy = false;
        }
        if st & SIE_SETUP_REC != 0 {
            wr(SIE_STATUS, SIE_SETUP_REC);
            self.setup();
        }
        let bs = rd(BUFF_STATUS);
        if bs != 0 {
            wr(BUFF_STATUS, bs);
            if bs & 1 != 0 {
                self.ep0_in_done();
            }
            if bs & 2 != 0 {
                self.ep0_out_done();
            }
            if bs & 1 << 4 != 0 {
                self.in_busy = false;
            }
            if bs & 1 << 5 != 0 {
                let n = (rd(DPRAM + 0x94) & 0x3ff) as usize;
                let mut pkt = [0u8; 64];
                read_buf(EP2_OUT_BUF, &mut pkt[..n.min(64)]);
                for &b in &pkt[..n.min(64)] {
                    self.rx.push(b);
                }
                self.out_pid = !self.out_pid;
                self.out_armed = false;
            }
        }
        self.arm_out();
        self.send_bulk();
    }

    fn setup(&mut self) {
        let mut p = [0u8; 8];
        read_buf(0, &mut p);
        let (rt, req) = (p[0], p[1]);
        let value = u16::from_le_bytes([p[2], p[3]]);
        let length = u16::from_le_bytes([p[6], p[7]]) as usize;
        self.ep0_pid = true;
        self.ctl = &[];
        self.ctl_dyn_len = 0;
        self.ctl_read = false;
        self.line_coding_out = false;

        match (rt & 0x60, req) {
            // Standard requests.
            (0x00, 6) => {
                let idx = value as u8;
                let d: Option<&'static [u8]> = match value >> 8 {
                    1 => Some(&DEVICE),
                    2 => Some(&CONFIG),
                    3 if idx == 0 => Some(&LANGS),
                    3 if idx == 1 => Some(&MAKER),
                    3 if idx == 2 => Some(&PRODUCT),
                    _ => None,
                };
                match d {
                    Some(d) => self.control_in_static(d, length),
                    None => self.stall(),
                }
            }
            (0x00, 5) => {
                self.pending_addr = Some(value as u8);
                self.zlp_in();
            }
            (0x00, 9) => {
                self.configured = value != 0;
                self.out_pid = false;
                self.in_pid = false;
                self.out_armed = false;
                self.in_busy = false;
                self.zlp_in();
            }
            (0x00, 8) => self.control_in_dyn(&[self.configured as u8], length),
            (0x00, 0) => self.control_in_dyn(&[0, 0], length),
            (0x00, 1) | (0x00, 3) | (0x00, 11) => self.zlp_in(),
            // CDC class requests.
            (0x20, 0x20) => {
                self.line_coding_out = true;
                arm(0x84, 64 | BUF_DATA1);
            }
            (0x20, 0x21) => {
                let lc = self.line_coding;
                self.control_in_dyn(&lc, length)
            }
            (0x20, 0x22) => {
                self.dtr = value & 1 != 0;
                self.zlp_in();
            }
            (0x20, 0x23) => self.zlp_in(),
            _ => self.stall(),
        }
    }

    fn stall(&mut self) {
        wr(EP_STALL_ARM, 3);
        wr(DPRAM + 0x80, BUF_STALL);
        wr(DPRAM + 0x84, BUF_STALL);
    }

    fn zlp_in(&mut self) {
        arm(0x80, BUF_FULL | BUF_LAST | BUF_DATA1);
    }

    fn control_in_static(&mut self, d: &'static [u8], length: usize) {
        let d = &d[..d.len().min(length)];
        self.ctl = d;
        self.ctl_zlp = d.len() < length && d.len().is_multiple_of(64);
        self.ctl_read = true;
        self.ctl_next();
    }

    fn control_in_dyn(&mut self, d: &[u8], length: usize) {
        let n = d.len().min(length).min(64);
        self.ctl_dyn[..n].copy_from_slice(&d[..n]);
        self.ctl_dyn_len = n;
        let pid = if self.ep0_pid { BUF_DATA1 } else { 0 };
        self.ep0_pid = !self.ep0_pid;
        write_buf(EP0_BUF, &self.ctl_dyn[..n]);
        arm(0x80, n as u32 | BUF_FULL | BUF_LAST | pid);
        self.ctl = &[];
        self.ctl_zlp = false;
        self.ctl_read = true;
    }

    /// Sends the next packet of a control read; after the last, the host's
    /// zero-length OUT is the status stage.
    fn ctl_next(&mut self) {
        let n = self.ctl.len().min(64);
        let pid = if self.ep0_pid { BUF_DATA1 } else { 0 };
        self.ep0_pid = !self.ep0_pid;
        write_buf(EP0_BUF, &self.ctl[..n]);
        arm(0x80, n as u32 | BUF_FULL | BUF_LAST | pid);
        self.ctl = &self.ctl[n..];
    }

    fn ep0_in_done(&mut self) {
        if let Some(a) = self.pending_addr.take() {
            wr(ADDR_ENDP, a as u32);
            return;
        }
        if !self.ctl.is_empty() || self.ctl_zlp {
            if self.ctl.is_empty() {
                self.ctl_zlp = false;
            }
            self.ctl_next();
            return;
        }
        // A read's data stage is over: receive the host's status packet.
        if self.ctl_read {
            self.ctl_read = false;
            arm(0x84, BUF_DATA1);
        }
    }

    fn ep0_out_done(&mut self) {
        if self.line_coding_out {
            self.line_coding_out = false;
            let mut lc = [0u8; 8];
            read_buf(EP0_BUF, &mut lc);
            self.line_coding.copy_from_slice(&lc[..7]);
            self.zlp_in();
        }
    }
}

static MAKER: [u8; 14] = utf16(b"Kessel");
static PRODUCT: [u8; 32] = utf16(b"kessel-firmware");

/// A string descriptor from ASCII.
const fn utf16<const N: usize>(s: &[u8]) -> [u8; N] {
    let mut d = [0u8; N];
    d[0] = N as u8;
    d[1] = 3;
    let mut i = 0;
    while i < s.len() {
        d[2 + 2 * i] = s[i];
        i += 1;
    }
    d
}
