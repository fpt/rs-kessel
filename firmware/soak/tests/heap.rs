//! The RP2350's heap under a running game, on the PC.
//!
//! The board once ran out of memory an hour into play with 60 KB free: the
//! game's per-frame buffers, each starting empty and growing by doubling,
//! had broken the 448 KB heap into gaps too small for the 33 KB block a
//! growing frame wanted. Nothing crashed on the PC, which has gigabytes, and
//! on the board it looked like a USB hang until the firmware learned to
//! record why it died.
//!
//! So this runs demo3d the way `firmware/src/app.rs` does — the VM built as
//! the board builds it, its scene's backend swapped for a reserved `Xa` at
//! load, the bench's
//! run/stop/probe pattern in between — on **the firmware's own allocator**
//! (`firmware/src/heap.rs`, first fit) over an arena of the board's heap
//! size, and checks that it neither runs out nor keeps growing.
//!
//! The PC is the stricter host: its pointers are twice as wide, so the same
//! machine fills more of the arena here than on the board. Passing here
//! leaves the board more room, not less.

#[path = "../../src/heap.rs"]
mod heap;

use std::alloc::{GlobalAlloc, Layout};
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};

use kessel_vm::device::VideoMode;
use kessel_vm::vm::{cap, Vm};
use kessel_xa::Xa;

/// The board's heap, as `game` reports it (`heap.size`): SRAM less `.bss`,
/// the stack and `link.x`'s `.ramtext`, so a hot function moved to SRAM
/// comes out of this.
const HEAP_SIZE: usize = 426_112;
/// What a frame may still allocate at the worst moment.
const HEADROOM: usize = 32 * 1024;

// The firmware's own numbers, from `firmware/src/app.rs`: keep in step.
const XA_RESERVE: usize = 8192;
const PRIMS_RESERVE: usize = 1024;
const PACKET: usize = 1024;

/// Runs of the bench's loop, and frames in each: two seconds at 35 fps.
const RUNS: usize = 300;
const FRAMES_PER_RUN: usize = 70;

static mut ARENA: [u64; HEAP_SIZE / 8] = [0; HEAP_SIZE / 8];

/// The firmware's heap over the arena. Everything in this test binary
/// allocates from it, the harness included; that is a few KB, and on the
/// strict side.
struct Board {
    heap: heap::Heap,
    ready: AtomicBool,
}

unsafe impl GlobalAlloc for Board {
    unsafe fn alloc(&self, l: Layout) -> *mut u8 {
        if !self.ready.swap(true, Relaxed) {
            let at = &raw mut ARENA as usize;
            self.heap.init(at, at + HEAP_SIZE);
        }
        // Null is out of memory: std reports the request's size and aborts,
        // which is what the board's panic handler records.
        self.heap.alloc(l)
    }

    unsafe fn dealloc(&self, p: *mut u8, l: Layout) {
        self.heap.dealloc(p, l)
    }
}

#[global_allocator]
static BOARD: Board = Board {
    heap: heap::Heap::empty(),
    ready: AtomicBool::new(false),
};

fn used() -> (usize, usize) {
    let (used, peak, _) = BOARD.heap.stats();
    (used, peak)
}

#[test]
fn demo3d_runs_without_breaking_up_the_heap() {
    // App::load.
    let mut vm = Box::new(Vm::new());
    vm.load_rom(kessel_firmware_soak::DEMO3D, VideoMode::Kessel3D);
    assert!(vm.fault.is_none(), "init faulted: {:?}", vm.fault);
    // App::install_xa: the load's tang backend goes first, then the
    // reserved one takes its place.
    let scene = vm.devices.scene3d_mut().expect("a Kessel3D screen");
    scene.set_backend(Box::new(Xa::new()));
    scene.set_backend(Box::new(Xa::with_capacity(PRIMS_RESERVE, XA_RESERVE)));
    let mut pkt: Vec<u32> = Vec::with_capacity(PACKET + kessel_xa::hstx::OVERHEAD);
    // App::apply: the board's defaults, on a board whose CAPS has QVGA.
    let tr = scene.backend_mut::<Xa>().unwrap().translator_mut();
    tr.set_mode(Some(kessel_xa::Mode::Qvga));
    tr.set_perspective(true);

    let mut halfway = 0;
    let mut max_words = 0;
    for run in 0..RUNS {
        // `run` after a probe re-sends every texture.
        vm.devices.invalidate_gpu_textures();
        for _ in 0..FRAMES_PER_RUN {
            // App::frame_once and App::send.
            vm.run_frame(0u8, cap());
            assert!(vm.fault.is_none(), "run {run}: {:?}", vm.fault);
            let scene = vm.devices.scene3d().expect("a Kessel3D screen");
            let xa = scene.backend::<Xa>().expect("xa's backend");
            assert_eq!(xa.stats().words as usize, scene.words().len());
            max_words = max_words.max(scene.words().len());
            pkt.resize(PACKET + kessel_xa::hstx::OVERHEAD, 0);
        }
        // Between runs the bench probes over SPI: hex lines of up to 4 KB,
        // each a transmit and a receive buffer.
        for k in 0..40 {
            let n = 64 + (k * 997) % 4096;
            let tx = vec![0u8; n];
            let rx = vec![0u8; n];
            std::hint::black_box((&tx, &rx));
        }
        if run == RUNS / 2 {
            halfway = used().0;
        }
    }

    let (end, peak) = used();
    eprintln!(
        "heap: used {end} at the end, {halfway} halfway, peak {peak} of {HEAP_SIZE}; \
         largest frame {max_words} words (reserve {XA_RESERVE})"
    );
    // Buffers kept between frames grow to the largest frame and stop. Still
    // growing in the second half is a leak, or a buffer rebuilt per frame.
    assert!(
        end <= halfway + 1024,
        "the heap kept growing: {halfway} halfway, {end} at the end"
    );
    assert!(
        HEAP_SIZE - peak >= HEADROOM,
        "peak {peak} leaves {} of {HEAP_SIZE}, under the {HEADROOM} a frame may need",
        HEAP_SIZE - peak
    );
    assert!(
        max_words <= XA_RESERVE,
        "a frame took {max_words} words, past the {XA_RESERVE} reserved: \
         the buffer would grow mid-game, which is what broke the heap"
    );
}
