//! The game: a Kessel VM running a Kessel3D ROM, one frame per VSYNC, its
//! words translated for xa and streamed over HSTX.
//!
//! The ROM is a built-in demo (`demos.rs`, compiled from `games/` when the
//! firmware is built) or one the PC sent (`kessel send`, the `rom` command).
//! A frame is:
//!
//! 1. `run_frame` with the buttons `input` set — the VM and Kessel3D's
//!    engine, exactly as on the PC, minus the software rasterizer;
//! 2. [`kessel_xa::translate`] of the frame's tang words;
//! 3. packets of at most [`PACKET`] words, each sent once `GPU_FREE` (read
//!    over SPI) has room for it, so the GPU's FIFO never overflows.
//!
//! The GPU paces the frames: its `SWAP` waits for the display, and a frame
//! starts only after VSYNC rose again. Whatever drives the FPGA from the
//! bridge (`spi`, `reset`, `hstx`, …) pauses the game first; `run` resumes
//! it, re-sending every texture, since a reset GPU has lost them.

use alloc::boxed::Box;
use alloc::string::{String, ToString};
use alloc::vec::Vec;

use kessel_vm::device::VideoMode;
use kessel_vm::vm::{RunOutcome, Vm};
use kessel_xa::{hstx, regs};

use crate::diag;
use crate::link;
use crate::rp::{edges, timer};

/// Words per HSTX packet: half the GPU's FIFO, so one can be in flight while
/// the GPU drains the other.
const PACKET: usize = 1024;

/// The translated frame's buffer, and the translator's own, reserved once at
/// load: about twice what a demo3d frame takes (4.6k words, 330 triangles).
/// Grown a frame at a time instead, a doubling came due after an hour of
/// play, when the heap no longer had a gap that size, and the board
/// panicked out of memory with 60 KB free.
const XA_RESERVE: usize = 8192;
const PRIMS_RESERVE: usize = 1024;

/// HSTX's default when the game starts it: clk_sys / 2, 37.5 MB/s — the
/// fastest setting both boards were measured clean at.
const HSTX_DIV: u32 = 2;

#[derive(Default, Clone, Copy)]
pub struct FrameStats {
    pub tang_words: u32,
    pub xa: kessel_xa::Stats,
    pub packets: u32,
    pub waits: u32,
    /// The most xa words any frame of this run has taken: how close the
    /// game comes to `XA_RESERVE`.
    pub max_words: u32,
    /// Microseconds for the VM's frame, and for sending it.
    pub run_us: u32,
    pub send_us: u32,
}

pub struct App {
    vm: Option<Box<Vm>>,
    pub name: String,
    pub running: bool,
    /// Why the game stopped, when it was not asked to.
    pub error: Option<String>,
    pub input: u8,
    pub frame: u64,
    /// The board has been set up for this run (CONTROL, HSTX, textures).
    started: bool,
    /// The game turned HSTX on, so `stop` turns it off again: a stopped game
    /// leaves the link as the C bridge would have it.
    pub owns_hstx: bool,
    last_vsync: u32,
    pub last: FrameStats,
    /// Frames sent in the last second, measured.
    pub fps: u32,
    fps_count: u32,
    fps_since: u64,
    xa: Vec<u32>,
    pkt: Vec<u32>,
    tr: kessel_xa::Translator,
    /// The board's `CAPS`, read when the game starts.
    pub caps: u8,
    /// The surface to draw on when the board has a choice: QVGA unless
    /// asked otherwise (`surface vga`), being a quarter of the pixels for
    /// the same picture.
    pub want: kessel_xa::Mode,
    /// Textured faces perspective-correct (`persp on|off`), which tang's
    /// picture is not. On: it costs no words on a Z-buffered face.
    pub persp: bool,
}

impl App {
    pub const fn new() -> App {
        App {
            vm: None,
            name: String::new(),
            running: false,
            error: None,
            input: 0,
            frame: 0,
            started: false,
            owns_hstx: false,
            last_vsync: 0,
            last: FrameStats {
                tang_words: 0,
                xa: kessel_xa::Stats {
                    tris: 0,
                    rects: 0,
                    scenes: 0,
                    guard_dropped: 0,
                    persp: 0,
                    unknown: 0,
                    words: 0,
                },
                packets: 0,
                waits: 0,
                max_words: 0,
                run_us: 0,
                send_us: 0,
            },
            fps: 0,
            fps_count: 0,
            fps_since: 0,
            xa: Vec::new(),
            pkt: Vec::new(),
            tr: kessel_xa::Translator::new(),
            caps: 0,
            want: kessel_xa::Mode::Qvga,
            persp: true,
        }
    }

    /// The surface frames are drawn on: what was asked for if the board's
    /// `CAPS` offers it, VGA otherwise. Takes effect from the next frame.
    pub fn set_surface(&mut self, want: kessel_xa::Mode) {
        self.want = want;
        let has = self.caps & regs::CAPS_QVGA != 0;
        self.tr.set_mode(has.then_some(want));
    }

    /// Perspective-correct textures from the next frame.
    pub fn set_persp(&mut self, on: bool) {
        self.persp = on;
        self.tr.set_perspective(on);
    }

    pub fn surface(&self) -> kessel_xa::Mode {
        self.tr.mode()
    }

    pub fn loaded(&self) -> bool {
        self.vm.is_some()
    }

    /// Loads a ROM, runs its reset vector, and starts it.
    pub fn load(&mut self, name: &str, rom: &[u8], mode: VideoMode) -> Result<(), String> {
        if mode != VideoMode::Kessel3D {
            return Err(alloc::format!(
                "{mode:?}: only Kessel3D ROMs are drawn on xa so far (2D screens need the 2D-as-primitives step)"
            ));
        }
        // Drop the old machine before building the new one: two would not fit.
        self.vm = None;
        let mut vm = Box::new(Vm::new());
        let out = vm.load_rom(rom, mode);
        if let Some(f) = &vm.fault {
            return Err(alloc::format!("init faulted: {f}"));
        }
        if out == RunOutcome::Halted {
            return Err("init halted".to_string());
        }
        self.vm = Some(vm);
        // Before the first frame breaks the heap up: see XA_RESERVE.
        self.xa = Vec::with_capacity(XA_RESERVE);
        self.tr = kessel_xa::Translator::with_capacity(PRIMS_RESERVE, XA_RESERVE);
        self.pkt = Vec::with_capacity(PACKET + hstx::OVERHEAD);
        self.name = name.to_string();
        self.frame = 0;
        self.last = FrameStats::default();
        self.error = None;
        self.resume();
        Ok(())
    }

    pub fn pause(&mut self) {
        self.running = false;
    }

    pub fn resume(&mut self) {
        if self.vm.is_some() {
            self.running = true;
            self.started = false;
            self.error = None;
        }
    }

    pub fn heap_frees(&mut self) {
        self.xa = Vec::new();
        self.pkt = Vec::new();
        self.tr = kessel_xa::Translator::new();
    }

    fn stop(&mut self, why: String) {
        self.running = false;
        self.error = Some(why);
    }

    /// Runs and sends one frame if one is due. `hstx_hz` is the link's
    /// state, which the bridge shares; starting turns it on if it is off.
    pub fn tick(&mut self, hstx_hz: &mut u32) {
        if !self.running || !link::fpga_ready() {
            return;
        }
        diag::stage(diag::S_TICK);
        let vs = edges::get(edges::VSYNC).rises;
        if self.started && vs == self.last_vsync {
            return;
        }
        self.last_vsync = vs;
        if !self.started {
            if let Err(e) = self.start(hstx_hz) {
                self.stop(e);
                return;
            }
        }
        self.frame_once();
    }

    fn start(&mut self, hstx_hz: &mut u32) -> Result<(), String> {
        link::spi_pins_on();
        let mut idv = [0u8; 2];
        let mut caps = [0u8; 1];
        let ok = link::reg_read(regs::ID, &mut idv);
        let shown = ok && link::reg_write(regs::CONTROL, regs::CONTROL_SHOW_FB);
        let ok = ok && link::reg_read(regs::CAPS, &mut caps);
        link::spi_pins_off();
        if !ok {
            return Err("SPI: bad sync byte (is the GPU bitstream loaded?)".to_string());
        }
        if idv[0] != regs::ID_VALUE || idv[1] & regs::VERSION_3D == 0 {
            return Err(alloc::format!(
                "not xa's 3D GPU: ID 0x{:02x}, VERSION 0x{:02x}",
                idv[0],
                idv[1]
            ));
        }
        if !shown {
            return Err("SPI: CONTROL write failed".to_string());
        }
        // Read every start: the bitstream may have changed while stopped,
        // and `load` gave the translator a fresh mode.
        self.caps = caps[0];
        self.set_surface(self.want);
        self.set_persp(self.persp);
        if *hstx_hz == 0 {
            *hstx_hz = link::hstx_on(false, HSTX_DIV);
            self.owns_hstx = true;
        }
        if let Some(vm) = self.vm.as_mut() {
            vm.devices.invalidate_gpu_textures();
        }
        self.started = true;
        self.fps_since = timer::now_us();
        self.fps_count = 0;
        Ok(())
    }

    fn frame_once(&mut self) {
        let Some(vm) = self.vm.as_mut() else { return };
        let t0 = timer::now_us();
        diag::stage(diag::S_RUN);
        vm.run_frame(self.input, kessel_vm::vm::cap());
        if let Some(f) = vm.fault.clone() {
            self.stop(alloc::format!("frame {} faulted: {f}", self.frame));
            return;
        }
        let Some(scene) = vm.devices.scene3d() else {
            self.stop("not a Kessel3D screen".to_string());
            return;
        };
        let t1 = timer::now_us();
        self.xa.clear();
        diag::stage(diag::S_XLATE);
        let xa_stats = self.tr.translate(scene.words(), &mut self.xa);
        let tang_words = scene.words().len() as u32;
        diag::stage(diag::S_SEND);
        let (packets, waits) = match self.send() {
            Ok(s) => s,
            Err(e) => {
                self.stop(e);
                return;
            }
        };
        let t2 = timer::now_us();
        self.last = FrameStats {
            tang_words,
            xa: xa_stats,
            packets,
            waits,
            max_words: self.last.max_words.max(xa_stats.words),
            run_us: (t1 - t0) as u32,
            send_us: (t2 - t1) as u32,
        };
        self.frame += 1;
        self.fps_count += 1;
        if t2 - self.fps_since >= 1_000_000 {
            self.fps = self.fps_count;
            self.fps_count = 0;
            self.fps_since = t2;
        }
    }

    fn send(&mut self) -> Result<(u32, u32), String> {
        let mut waits = 0;
        let mut packets = 0;
        self.pkt.resize(PACKET + hstx::OVERHEAD, 0);
        link::spi_pins_on();
        let mut result = Ok(());
        for chunk in self.xa.chunks(PACKET) {
            let (free, ok) = link::wait_free(
                regs::GPU_FREE,
                chunk.len() as u32 + link::HSTX_GUARD,
                &mut waits,
            );
            if !ok {
                result = Err(alloc::format!("GPU FIFO stays full (last GPU_FREE {free})"));
                break;
            }
            let n = hstx::pack(&mut self.pkt, chunk);
            for &w in &self.pkt[..n] {
                link::hstx_put(w);
            }
            packets += 1;
        }
        link::hstx_wait_empty();
        link::spi_pins_off();
        result.map(|_| (packets, waits))
    }
}
