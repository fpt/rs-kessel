//! Varvara-lite device layer, reached through the VM's `DEI`/`DEO` opcodes.
//!
//! A port is a single byte: the high nibble selects the device, the low nibble
//! selects a register. Devices are deliberately tiny and deterministic so a
//! whole run can be snapshotted and replayed:
//!
//! | dev | name    | registers |
//! |-----|---------|-----------|
//! | 0x0 | system  | 0 halt · 1 pal-index (0..255, commits) · 2 pal-r · 3 pal-g · 4 pal-b |
//! | 0x1 | screen  | 0 vector · 1 x · 2 y · 3 color · 4 pixel · 5 sprite · 6 cls · 7 cam-x · 8 cam-y · 9 flags · a blit-id · b tileset-base · c glyph(code) · d hspan(x2) · e sprite-bank |
//! | 0x2 | gamepad | 0 buttons · 1 pressed (edge) · 2 released (edge) · 3 stick-x · 4 stick-y — all read |
//! | 0x3 | rng     | 0 next (read) / set-seed (write) |
//! | 0x4 | storage | 0 addr · 1 read · 2 write |
//! | 0x5 | debug   | 0 ent-x · 1 ent-y · 2 ent-commit(tag) |
//! | 0x6 | console | 0 write-byte |
//! | 0x7 | tilemap | 0 base · 1 width · 2 tx · 3 ty · 4 sx · 5 sy · 6 tw · 7 th · 8 draw |
//! | 0x8 | time    | 0 frame-count (read) |
//! | 0x9 | sound   | 0 sfx(id) · 1 music(id) · 2 music-stop · 3 frames · 4 velocity · 5 note · 6 inst→play · 7 inst · 8 chan→note-on · 9 chan→note-off |
//! | 0xa | sprn    | 0 base-id · 1 w · 2 h · 3 draw (w×h block at screen x/y) |
//! | 0xb | scale   | 0 scale (8.8 fixed, 256 = 1.0) · 1 blit-id (scaled tile at screen x/y) |
//! | 0xc | trig    | 0 angle (write, 0..255 = full turn) → sin (read) · 1 cos (read); results are signed 8.8 fixed (-256..256) |
//! | 0xd | touch   | 0 slot (write) / count (read) · 1 x · 2 y · 3 state (bit0 down, bit1 pressed, bit2 released) · 4 swipe · 5 dx · 6 dy · 7 frames held |
//! | 0xf | 3d      | Kessel3D only. 1–6 argument latches · 8 draw3d(mesh) · 9 camera3d · a light3d · b ambient3d · c fog3d · d lens3d — see `scene3d.rs` |

#[allow(unused_imports)]
use crate::prelude::*;
use crate::scene3d::Scene3d;

/// The short side of every screen: 240 px.
pub const SHORT_SIDE: usize = 240;
/// The long side of the two rectangular screens: 320 px.
pub const LONG_SIDE: usize = 320;

/// The screen a ROM asks for.
///
/// Three screens, and **only the size differs**: an 8-bit palette-index
/// framebuffer, one 256-entry palette, the same drawing ports, the same 4bpp
/// sprite sheet. A mode that also changed the colour model would double the
/// blitter, the PNG path, and every host's upload code for no gain.
///
/// The short side is 240 on all three, so a sprite, a font and a swipe are the
/// same fraction of the screen whichever a game picks. `Portrait320` is the
/// phone held upright; `Landscape320` is the same screen turned on its side.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub enum VideoMode {
    /// 240×240 — what a ROM gets if it asks for nothing.
    #[default]
    Square240,
    /// 240 wide × 320 tall.
    Portrait320,
    /// 320 wide × 240 tall.
    Landscape320,
    /// Kessel3D: the tang-verilog 3D GPU's screen — 320×240, **RGB565**, drawn
    /// by triangles. The 2D API still works, as an overlay on the scene. See
    /// `scene3d.rs` and `docs/VM_3D.md`.
    Kessel3D,
}

impl VideoMode {
    /// The mode as one byte, for a ROM sent without its metadata (the RP2350
    /// firmware's `rom` command). Declaration order; stable.
    pub fn code(self) -> u8 {
        match self {
            VideoMode::Square240 => 0,
            VideoMode::Portrait320 => 1,
            VideoMode::Landscape320 => 2,
            VideoMode::Kessel3D => 3,
        }
    }

    pub fn from_code(code: u8) -> Option<VideoMode> {
        Some(match code {
            0 => VideoMode::Square240,
            1 => VideoMode::Portrait320,
            2 => VideoMode::Landscape320,
            3 => VideoMode::Kessel3D,
            _ => return None,
        })
    }

    /// `(width, height)` in pixels.
    pub fn size(self) -> (usize, usize) {
        match self {
            VideoMode::Square240 => (SHORT_SIDE, SHORT_SIDE),
            VideoMode::Portrait320 => (SHORT_SIDE, LONG_SIDE),
            VideoMode::Landscape320 | VideoMode::Kessel3D => (LONG_SIDE, SHORT_SIDE),
        }
    }

    pub fn width(self) -> usize {
        self.size().0
    }

    pub fn height(self) -> usize {
        self.size().1
    }

    /// Total framebuffer cells (one palette index each).
    pub fn pixels(self) -> usize {
        self.width() * self.height()
    }

    /// Parse a mode name as written in a `screen { … }` block. Case-insensitive
    /// so `Square240` and `square240` both work; `240x320` and `320x240` are
    /// accepted as the plain spelling of the same thing.
    ///
    /// `Extended240` was the name of the 240×240 screen when a 128×128 one
    /// still existed. It stays accepted so the corpus written against it keeps
    /// compiling while it is moved over.
    pub fn from_name(name: &str) -> Option<VideoMode> {
        match name.to_ascii_lowercase().as_str() {
            "square240" | "square" | "240" | "240x240" | "extended240" => {
                Some(VideoMode::Square240)
            }
            "portrait320" | "portrait" | "240x320" => Some(VideoMode::Portrait320),
            "landscape320" | "landscape" | "320x240" => Some(VideoMode::Landscape320),
            "kessel3d" | "3d" => Some(VideoMode::Kessel3D),
            _ => None,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            VideoMode::Square240 => "Square240",
            VideoMode::Portrait320 => "Portrait320",
            VideoMode::Landscape320 => "Landscape320",
            VideoMode::Kessel3D => "Kessel3D",
        }
    }
}

/// Gamepad button bits, matching the values the host pushes.
pub const BTN_LEFT: u8 = 0x01;
pub const BTN_RIGHT: u8 = 0x02;
pub const BTN_UP: u8 = 0x04;
pub const BTN_DOWN: u8 = 0x08;
pub const BTN_A: u8 = 0x10;
pub const BTN_B: u8 = 0x20;
pub const BTN_START: u8 = 0x40;
pub const BTN_SELECT: u8 = 0x80;

/// Full analog deflection, in the same signed 8.8 fixed point the trig device
/// returns (256 = 1.0). A stick reads as `-STICK_FULL..=STICK_FULL` on each
/// axis, so `x = x + stick_x() * speed / 256` is the same arithmetic a game
/// already writes for `cos(a) * speed / 256`.
pub const STICK_FULL: i16 = 256;

/// How many simultaneous touch points the console reports.
///
/// Four, because that is what a pair of thumbs and a stray finger produce and
/// what fits in a snapshot without thought. It is a *console* limit, not a
/// hardware one: a host that sees more fingers drops the extras rather than
/// reshuffling the slots underneath a game.
pub const MAX_TOUCHES: usize = 4;

/// One touch point, in **console pixels** — the host has already undone its own
/// letterboxing and upscale, so a game compares these against the coordinates it
/// draws with and never learns the window size.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Touch {
    pub x: u16,
    pub y: u16,
    pub down: bool,
}

/// One touch slot's gesture, tracked by the console across frames.
///
/// The platforms this borrows from split gestures in two: a discrete flick
/// (`UISwipeGestureRecognizer`, `GestureDetector.onFling`) that reports only a
/// direction, and a continuous drag (`UIPanGestureRecognizer`, `onScroll`) that
/// reports displacement. This is both, because on a 60 Hz console they are the
/// same three numbers — where the press began, how far it has come, and how long
/// it has been going.
///
/// The console keeps the **origin** and hands out a *signed* delta rather than
/// the reverse. A game already knows the current position from `touch_x`, so a
/// delta gives it the origin back for free (`x - dx`) — while exposing the
/// origin instead would leave every swipe game subtracting two `u16`s and
/// wrapping on any leftward drag. That trap is the whole reason this lives in
/// the device.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
struct Gesture {
    /// Where this press landed, in console pixels.
    origin: (u16, u16),
    /// Frames this press has been held, saturating rather than wrapping — a
    /// finger resting for eighteen minutes should not read as freshly landed.
    frames: u16,
    /// The direction already reported for this press, so one press is one
    /// swipe. Without it a finger held past the threshold would re-report the
    /// same direction every frame for as long as it stayed down.
    fired: u8,
    /// The direction to report *this frame only* — the discrete half.
    swipe: u8,
}

/// How far a finger must travel to count as a swipe, as a fraction of the
/// screen's **short** side: `min(width, height) / SWIPE_DIVISOR`, so 30 px on
/// every screen this console has.
///
/// Screen-relative rather than a fixed pixel count because the screens are the
/// same physical size — a fixed count would make the gesture feel shorter on a
/// denser one. The short side rather than the long one so that turning a
/// 240×320 screen on its side does not change how far a swipe is. Android reaches the same place from the other direction with
/// `ViewConfiguration.getScaledTouchSlop`, which is in dp precisely so it means
/// one physical distance.
const SWIPE_DIVISOR: usize = 8;

/// Everything a host hands the machine for one frame.
///
/// This is one struct rather than three arguments because the three are one
/// thing: the state of the player's hands at a frame boundary. A snapshot that
/// replays the buttons but not the stick would be a *plausibly* wrong replay,
/// which is the failure mode this machine exists to avoid.
///
/// `From<u8>` keeps the common case honest — `run_frame(BTN_A)` means "buttons
/// only, everything else at rest", which is exactly what a digital game wants.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Input {
    pub buttons: u8,
    /// Analog stick, signed 8.8 fixed in `-STICK_FULL..=STICK_FULL`.
    pub stick_x: i16,
    pub stick_y: i16,
    /// Touch points by **slot**. A host must keep one finger in one slot for
    /// that finger's whole life — the press/release edges are computed per slot,
    /// so a host that renumbers its fingers between frames reports a release and
    /// a press that never happened.
    pub touches: [Touch; MAX_TOUCHES],
}

impl From<u8> for Input {
    fn from(buttons: u8) -> Self {
        Input {
            buttons,
            ..Input::default()
        }
    }
}

impl Input {
    /// Buttons held, with everything analog at rest.
    pub fn buttons(buttons: u8) -> Input {
        Input::from(buttons)
    }

    /// The same input with `buttons` replaced — for the pause button, which the
    /// host masks out before the game ever sees the frame.
    pub fn with_buttons(self, buttons: u8) -> Input {
        Input { buttons, ..self }
    }

    /// True when nothing analog is being reported, so a caller can skip
    /// describing it. Buttons are *not* consulted: they have their own record.
    pub fn analog_is_at_rest(&self) -> bool {
        self.stick_x == 0 && self.stick_y == 0 && self.touches.iter().all(|t| !t.down)
    }
}

/// The 3×5 pixel rows for one glyph (ASCII `code`), top to bottom. Each row is
/// 3 bits — bit 2 is the leftmost column. Covers `A-Z` (lowercase folds up),
/// `0-9`, space, and `: ! . -`; anything else is blank. Small enough to inline
/// scores, titles and `GAME OVER` without a font ROM.
fn glyph_rows(code: u8) -> [u8; 5] {
    let c = code.to_ascii_uppercase();
    match c {
        b'0' => [7, 5, 5, 5, 7],
        b'1' => [2, 6, 2, 2, 7],
        b'2' => [7, 1, 7, 4, 7],
        b'3' => [7, 1, 7, 1, 7],
        b'4' => [5, 5, 7, 1, 1],
        b'5' => [7, 4, 7, 1, 7],
        b'6' => [7, 4, 7, 5, 7],
        b'7' => [7, 1, 2, 2, 2],
        b'8' => [7, 5, 7, 5, 7],
        b'9' => [7, 5, 7, 1, 7],
        b'A' => [7, 5, 7, 5, 5],
        b'B' => [6, 5, 6, 5, 6],
        b'C' => [7, 4, 4, 4, 7],
        b'D' => [6, 5, 5, 5, 6],
        b'E' => [7, 4, 7, 4, 7],
        b'F' => [7, 4, 7, 4, 4],
        b'G' => [7, 4, 5, 5, 7],
        b'H' => [5, 5, 7, 5, 5],
        b'I' => [7, 2, 2, 2, 7],
        b'J' => [1, 1, 1, 5, 7],
        b'K' => [5, 6, 4, 6, 5],
        b'L' => [4, 4, 4, 4, 7],
        b'M' => [5, 7, 7, 5, 5],
        b'N' => [5, 7, 5, 5, 5],
        b'O' => [7, 5, 5, 5, 7],
        b'P' => [7, 5, 7, 4, 4],
        b'Q' => [7, 5, 5, 7, 3],
        b'R' => [7, 5, 7, 6, 5],
        b'S' => [7, 4, 7, 1, 7],
        b'T' => [7, 2, 2, 2, 2],
        b'U' => [5, 5, 5, 5, 7],
        b'V' => [5, 5, 5, 5, 2],
        b'W' => [5, 5, 7, 7, 5],
        b'X' => [5, 5, 2, 5, 5],
        b'Y' => [5, 5, 2, 2, 2],
        b'Z' => [7, 1, 2, 4, 7],
        b':' => [0, 2, 0, 2, 0],
        b'!' => [2, 2, 2, 0, 2],
        b'.' => [0, 0, 0, 0, 2],
        b'-' => [0, 0, 7, 0, 0],
        _ => [0, 0, 0, 0, 0], // space + unknown
    }
}

/// Fixed-point sine/cosine of `angle`, where 0..256 spans a full turn (so 64 =
/// 90°, 128 = 180°, 192 = 270°). The result is signed 8.8 fixed in [-256, 256]
/// (256 = 1.0), returned as two's-complement `u16`. Games use it as
/// `vx = cos(a) * speed / 256`. Exact at the cardinal angles: sin(0)=0,
/// sin(64)=256, sin(128)=0, sin(192)=-256.
///
/// A table rather than `f64::sin`, so the machine needs no float library and
/// runs the same on an RP2350: it is `round(sin(a/256·τ)·256)` for the first
/// quarter turn, and `trig_matches_the_float_formula` pins every angle to that
/// formula.
fn trig_fp(angle: u16, cosine: bool) -> u16 {
    let a = (angle.wrapping_add(if cosine { 64 } else { 0 }) & 0xff) as usize;
    let q = match a {
        0..=64 => SINE_QUARTER[a] as i16,
        65..=128 => SINE_QUARTER[128 - a] as i16,
        129..=192 => -(SINE_QUARTER[a - 128] as i16),
        _ => -(SINE_QUARTER[256 - a] as i16),
    };
    q as u16
}

/// `round(sin(i/256·τ)·256)` for `i` in `0..=64`.
const SINE_QUARTER: [u16; 65] = [
    0, 6, 13, 19, 25, 31, 38, 44, 50, 56, 62, 68, 74, 80, 86, 92, 98, 104, 109, 115, 121, 126, 132,
    137, 142, 147, 152, 157, 162, 167, 172, 177, 181, 185, 190, 194, 198, 202, 206, 209, 213, 216,
    220, 223, 226, 229, 231, 234, 237, 239, 241, 243, 245, 247, 248, 250, 251, 252, 253, 254, 255,
    255, 256, 256, 256,
];

/// An entity record the running game reports to the debug port for observation.
/// These are authored by the game (not inferred), so the harness can expose or
/// hide internal state per experiment.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Entity {
    pub tag: u16,
    pub x: u16,
    pub y: u16,
}

/// One named scalar the game reported this frame.
///
/// `entity` hands the harness a thing with a *place*; this hands it a number
/// that moves over *time* — speed, score, hit points, distance remaining. They
/// are separate ports because they are separate questions, and packing a
/// scalar into a coordinate pair (`entity(score, lives, 30)`, which is how
/// `games/shooter.lua` did it before this existed) leaves every reader parsing
/// a position that is not one.
///
/// The `id` is a declaration's index, and the **name** lives in ROM metadata
/// beside `controls` and the sound bank, never in the ROM bytes. That is what
/// lets a report say `score` instead of `tag 30`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Signal {
    pub id: u16,
    pub value: u16,
}

/// An out-of-range argument to a note port makes the whole note a **no-op**.
///
/// Neither truncating nor clamping works here, and the reason is that a channel
/// is an *identity*: `note_on(256, …)` truncated is channel 0 and clamped is
/// channel 255, and both are channels a game may legitimately be holding a note
/// on. Any mapping of an invalid value onto the valid range takes someone
/// else's note. There is no spare value to land on, so the only answer that
/// cannot corrupt state is to do nothing.
///
/// That is also what this device already does with an off-screen pixel — see
/// `pixel_out_of_bounds_ignored`. Silence is the cost; [`Devices::sound_dropped`]
/// is what keeps it from being a *silent* silence.
fn byte(val: u16) -> Option<u8> {
    (val <= 255).then_some(val as u8)
}

/// The same for a MIDI note number, whose range is `0..=127`.
fn midi(val: u16) -> Option<u8> {
    (val <= 127).then_some(val as u8)
}

/// Latched arguments for the note-level sound ports.
///
/// The multi-argument ports work like the palette's: each argument is written
/// to its own register and the *last* one commits. A stack machine hands its
/// arguments back in reverse, so the register that commits is the one holding
/// the call's **first** argument — `play(inst, …)` commits on `inst`.
#[derive(Debug, Clone, Copy, Default)]
struct NoteLatch {
    frames: u16,
    vel: u16,
    note: u16,
    inst: u16,
}

/// The 16 colours a ROM gets without touching the palette (PICO-8's).
///
/// These occupy indices 0–15, which is exactly the range a 4bpp sprite nibble
/// can name in bank 0 — so existing art keeps its colours, and a game that
/// never calls `pal` or `sprbank` sees the console it always saw.
pub const BASE_16: [(u8, u8, u8); 16] = [
    (0x00, 0x00, 0x00),
    (0x1D, 0x2B, 0x53),
    (0x7E, 0x25, 0x53),
    (0x00, 0x87, 0x51),
    (0xAB, 0x52, 0x36),
    (0x5F, 0x57, 0x4F),
    (0xC2, 0xC3, 0xC7),
    (0xFF, 0xF1, 0xE8),
    (0xFF, 0x00, 0x4D),
    (0xFF, 0xA3, 0x00),
    (0xFF, 0xEC, 0x27),
    (0x00, 0xE4, 0x36),
    (0x29, 0xAD, 0xFF),
    (0x83, 0x76, 0x9C),
    (0xFF, 0x77, 0xA8),
    (0xFF, 0xCC, 0xAA),
];

/// The default 256-entry palette.
///
/// Laid out the way an xterm-256 palette is, and for the same reason — an index
/// should mean something predictable before anyone calls `pal`:
///
/// - `0–15`   the [`BASE_16`] colours, so old art is unchanged
/// - `16–231` a 6×6×6 RGB cube, so `rgb6(r,g,b)` names a colour arithmetically
/// - `232–255` a 24-step grey ramp, for shadows, fades and dimming
///
/// A ROM may overwrite any of it; nothing here is reserved. The console draws
/// no UI of its own, so there is no system colour to protect — a host that
/// wants a pause menu draws it in native UI, outside the framebuffer.
pub const DEFAULT_PALETTE: [(u8, u8, u8); 256] = build_default_palette();

/// The 6 levels each channel takes in the colour cube, matching xterm's.
const CUBE_LEVELS: [u8; 6] = [0x00, 0x5F, 0x87, 0xAF, 0xD7, 0xFF];

/// Built at compile time so the default palette is a constant, not a lazily
/// initialised table every `Devices::new` would have to copy from.
const fn build_default_palette() -> [(u8, u8, u8); 256] {
    let mut p = [(0u8, 0u8, 0u8); 256];

    let mut i = 0;
    while i < 16 {
        p[i] = BASE_16[i];
        i += 1;
    }

    // 16..232 — the 6×6×6 cube, red-major so index = 16 + 36r + 6g + b.
    let mut r = 0;
    while r < 6 {
        let mut g = 0;
        while g < 6 {
            let mut b = 0;
            while b < 6 {
                p[16 + 36 * r + 6 * g + b] = (CUBE_LEVELS[r], CUBE_LEVELS[g], CUBE_LEVELS[b]);
                b += 1;
            }
            g += 1;
        }
        r += 1;
    }

    // 232..256 — grey ramp, 8..238 in steps of 10.
    let mut k = 0;
    while k < 24 {
        let v = (8 + k * 10) as u8;
        p[232 + k] = (v, v, v);
        k += 1;
    }

    p
}

/// The palette index of a colour in the default cube, for `r`/`g`/`b` in 0..6.
/// Out-of-range channels clamp, so this is total.
pub fn rgb6(r: u8, g: u8, b: u8) -> u8 {
    let c = |v: u8| v.min(5) as usize;
    (16 + 36 * c(r) + 6 * c(g) + c(b)) as u8
}

/// The light level that means "unchanged": a pixel whose light is
/// `(64,64,64)` presents exactly its palette colour.
///
/// 64 rather than 255 so a light can go **over** neutral — up to 4× — which is
/// what makes a coloured light *tint* what it touches instead of merely failing
/// to darken it. The range below neutral is the half that gets used most (a
/// dungeon spends its whole life in `0..64`) and 64 steps of darkness is more
/// than the 16-shade ramps this era actually shipped.
pub const LIGHT_UNIT: u8 = 64;

/// The largest radius a light is allowed, as a multiple of the screen edge.
/// A radius is a `u16` off the stack, and `r * r` on an unclamped one overflows
/// the fixed-point falloff. Four screens is past any useful light.
const MAX_LIGHT_RADIUS_SCREENS: i32 = 4;

/// All device-side state. Cloned wholesale for snapshots.
#[derive(Clone)]
pub struct Devices {
    /// `width * height` palette indices, one byte each, row-major.
    pub framebuffer: Vec<u8>,
    /// Screen size. Fixed for the life of a loaded ROM — see
    /// [`set_mode`](Devices::set_mode).
    width: usize,
    height: usize,
    pub palette: [(u8, u8, u8); 256],
    /// Per-pixel light, three bytes (r,g,b) each, `LIGHT_UNIT` = unchanged.
    ///
    /// Empty until a ROM asks for lighting; see [`lit`](Devices::is_lit). The
    /// layer is *presentation*, not a second framebuffer — the game still draws
    /// palette indices and only the expansion to RGBA reads this.
    pub light: Vec<u8>,
    /// Whether this ROM has ever touched the light device. Off means
    /// `framebuffer_rgba_into` takes exactly the path it always did.
    lit: bool,
    /// One byte per pixel: non-zero blocks light. Filled by `shadow_rect` and
    /// cleared by `ambient`, so a frame declares its walls between the flood and
    /// the lamps.
    ///
    /// A plane rather than a list of boxes because a light asks the same
    /// question a few thousand times — "is the pixel one step nearer the lamp
    /// solid?" — and a list would make each of those a scan.
    shadow: Vec<u8>,
    /// Whether anything has been declared solid since the last flood. Nothing
    /// solid means `draw_light` takes the plain radial path with no scratch and
    /// no ray walk.
    occluded: bool,
    /// Current gamepad button bitfield.
    pub gamepad: u8,
    /// Gamepad bitfield from the *previous* frame, for edge detection
    /// (`btnp`/`btnr`).
    pub prev_gamepad: u8,
    /// Analog stick this frame, signed 8.8 fixed (see [`STICK_FULL`]).
    pub stick_x: i16,
    pub stick_y: i16,
    /// Touch points this frame, by slot.
    pub touches: [Touch; MAX_TOUCHES],
    /// Which slots were down on the *previous* frame, for the touch equivalent
    /// of `btnp`/`btnr`.
    prev_touch_down: [bool; MAX_TOUCHES],
    /// Per-slot gesture state: where the current press began, how long it has
    /// been held, and which way it has been judged to have swiped.
    gestures: [Gesture; MAX_TOUCHES],
    /// Frames elapsed since power-on (wraps at 65536; drives blink/timers).
    pub frame_count: u16,
    /// The frame vector the game installed via `screen/vector`; 0 = none.
    pub frame_vector: u16,
    /// Set when the game writes a non-zero value to `system/halt`.
    pub halt_requested: bool,
    /// Entities reported this frame (cleared each frame by the console).
    pub entities: Vec<Entity>,
    /// Named scalars reported this frame (cleared with the entities).
    pub signals: Vec<Signal>,
    /// Bytes written to the console this frame (cleared each frame).
    pub console: Vec<u8>,
    /// Sound the game asked for this frame (cleared each frame).
    ///
    /// Recorded, never rendered: the machine stays deterministic and a host
    /// turns this log into samples. A frame that is snapshotted and replayed
    /// therefore asks for exactly the same sound.
    pub sound: Vec<kessel_audio::AudioEvent>,
    /// Notes ignored because an argument was out of range. Cumulative, so a
    /// host can report the difference over a run rather than losing it with the
    /// per-frame log.
    pub sound_dropped: u64,
    /// Pending arguments for the note ports.
    note_latch: NoteLatch,
    /// Persistent storage (survives resets? no — power-on state, but survives frames).
    pub storage: [u8; 256],

    // --- transient device registers ---
    rng_state: u32,
    storage_addr: u8,
    // pending screen coords / colour
    sx: u16,
    sy: u16,
    scolor: u8,
    // pending palette entry being staged (committed by a write to pal-index)
    pr: u8,
    pg: u8,
    pb: u8,
    // pending entity coords
    ex: u16,
    ey: u16,
    // pending signal value; the id commits it, exactly as a tag commits an
    // entity and an index commits a palette entry.
    sval: u16,
    // camera offset (world→screen translation), signed
    cam_x: i16,
    cam_y: i16,
    // flip flags for the next sprite blit: bit0 = flip-x, bit1 = flip-y
    sprite_flags: u8,
    // palette bank for sprite blits: a nibble `n` draws in colour `bank*16 + n`
    sprite_bank: u8,
    // base address of the sprite sheet (32-byte 4bpp tiles) for blit-by-id
    tileset_base: u16,
    // tilemap device (page 0x7): base/width of the tile-id grid + pending region
    map_base: u16,
    map_width: u16,
    map_tx: u16,
    map_ty: u16,
    map_sx: u16,
    map_sy: u16,
    map_tw: u16,
    map_th: u16,
    // composite-sprite device (page 0xa): base tile id + block size
    sprn_id: u16,
    sprn_w: u16,
    sprn_h: u16,
    // scaled-sprite device (page 0xb): pending scale (8.8 fixed, 256 = 1.0)
    scale_fp: u16,
    // trig device (page 0xc): latched angle (0..255 = a full turn)
    trig_angle: u16,
    // touch device (page 0xd): which slot the next x/y/state read describes
    touch_slot: u16,
    // light device (page 0x2): the pending light's colour, radius and y. The
    // colour registers are shared by `ambient` and `light` the same way the
    // screen page's (sx, sy, scolor) are shared by pset, hline and rect — one
    // light is one colour, whichever op consumes it.
    lr: u8,
    lg: u8,
    lb: u8,
    lradius: u16,
    ly: u16,
    lw: u16,
    lh: u16,
    sw: u16,
    sh: u16,
    // rect device (page 0xe): the pending box's size. The origin is the screen
    // page's own (sx, sy) and the colour its `scolor`, the same way `hline` and
    // `vline` borrow them — a rectangle is not a different kind of drawing.
    rect_w: u16,
    rect_h: u16,
    /// Kessel3D's engine, GPU and 2D overlay. `None` on every 2D screen, which
    /// is what keeps a 2D game's frame exactly what it was.
    pub(crate) scene3d: Option<Box<Scene3d>>,
}

impl Default for Devices {
    fn default() -> Self {
        Self::new()
    }
}

impl Devices {
    pub fn new() -> Self {
        Self::with_mode(VideoMode::default())
    }

    /// A fresh device set at `mode`. The resolution is fixed at construction
    /// because the reset vector draws — a ROM that sets up its first frame in
    /// `init()` must do it at the size it asked for, not at the default and
    /// then again after a switch.
    pub fn with_mode(mode: VideoMode) -> Self {
        Devices {
            framebuffer: vec![0u8; mode.pixels()],
            width: mode.width(),
            height: mode.height(),
            palette: DEFAULT_PALETTE,
            // Not allocated until a ROM lights something: an unlit game must
            // not pay 169 KiB and a per-pixel multiply for a feature it never
            // mentions.
            light: Vec::new(),
            lit: false,
            shadow: Vec::new(),
            occluded: false,
            gamepad: 0,
            prev_gamepad: 0,
            stick_x: 0,
            stick_y: 0,
            touches: [Touch::default(); MAX_TOUCHES],
            prev_touch_down: [false; MAX_TOUCHES],
            gestures: [Gesture::default(); MAX_TOUCHES],
            frame_count: 0,
            frame_vector: 0,
            halt_requested: false,
            entities: Vec::new(),
            signals: Vec::new(),
            console: Vec::new(),
            sound: Vec::new(),
            sound_dropped: 0,
            note_latch: NoteLatch::default(),
            storage: [0u8; 256],
            rng_state: 0x1234_5678,
            storage_addr: 0,
            sx: 0,
            sy: 0,
            scolor: 0,
            pr: 0,
            pg: 0,
            pb: 0,
            lr: 0,
            lg: 0,
            lb: 0,
            lradius: 0,
            ly: 0,
            lw: 0,
            lh: 0,
            sw: 0,
            sh: 0,
            ex: 0,
            sval: 0,
            ey: 0,
            cam_x: 0,
            cam_y: 0,
            sprite_flags: 0,
            sprite_bank: 0,
            tileset_base: 0,
            map_base: 0,
            map_width: 0,
            map_tx: 0,
            map_ty: 0,
            map_sx: 0,
            map_sy: 0,
            map_tw: 0,
            map_th: 0,
            sprn_id: 0,
            sprn_w: 0,
            sprn_h: 0,
            scale_fp: 256,
            trig_angle: 0,
            touch_slot: 0,
            rect_w: 0,
            rect_h: 0,
            scene3d: scene3d_for(mode),
        }
    }

    /// Read a device register (`DEI`).
    pub fn read(&mut self, port: u8) -> u16 {
        let dev = port >> 4;
        let reg = port & 0x0f;
        match (dev, reg) {
            (0x2, 0x0) => self.gamepad as u16,
            // just-pressed this frame (rising edge): held now, not held before.
            (0x2, 0x1) => (self.gamepad & !self.prev_gamepad) as u16,
            // just-released this frame (falling edge): held before, not now.
            (0x2, 0x2) => (!self.gamepad & self.prev_gamepad) as u16,
            // Analog stick, signed 8.8 fixed as two's-complement — the same
            // shape the trig device returns, so one `* v / 256` idiom covers
            // both.
            (0x2, 0x3) => self.stick_x as u16,
            (0x2, 0x4) => self.stick_y as u16,
            (0x3, 0x0) => self.next_rand(),
            // time device: frames since power-on.
            (0x8, 0x0) => self.frame_count,
            (0x4, 0x1) => self.storage[self.storage_addr as usize] as u16,
            // trig device: sin/cos of the latched angle, signed 8.8 fixed.
            (0xc, 0x0) => trig_fp(self.trig_angle, false),
            (0xc, 0x1) => trig_fp(self.trig_angle, true),
            // Touch device: how many slots are down, then the latched slot's
            // position and edges. An out-of-range slot reads as an empty one —
            // the same do-nothing answer an off-screen `pset` gets, and the only
            // one that cannot make a game act on a finger nobody put down.
            (0xd, 0x0) => self.touches.iter().filter(|t| t.down).count() as u16,
            (0xd, 0x1) => self.touch(self.touch_slot).map_or(0, |t| t.x),
            (0xd, 0x2) => self.touch(self.touch_slot).map_or(0, |t| t.y),
            (0xd, 0x3) => self.touch_state(self.touch_slot),
            // The gesture half, on the *same* latched slot as the three above —
            // a swipe's direction and its distance have to describe one finger,
            // or a two-finger game reads one thumb's direction against the
            // other's travel.
            (0xd, 0x4) => self.gesture(self.touch_slot).map_or(0, |g| g.swipe as u16),
            (0xd, 0x5) => self.drag(self.touch_slot).0 as u16,
            (0xd, 0x6) => self.drag(self.touch_slot).1 as u16,
            (0xd, 0x7) => self.gesture(self.touch_slot).map_or(0, |g| g.frames),
            _ => 0,
        }
    }

    /// The latched slot, or `None` when the ROM named one that does not exist.
    fn touch(&self, slot: u16) -> Option<&Touch> {
        self.touches.get(slot as usize)
    }

    fn gesture(&self, slot: u16) -> Option<&Gesture> {
        self.gestures.get(slot as usize)
    }

    /// Displacement from where this press began, **signed**, in console pixels.
    ///
    /// Signed for the same reason the stick and `sin`/`cos` are: a leftward drag
    /// is a negative number, and a game computing it from two `u16` positions
    /// would wrap instead. A slot that is not down reads `(0, 0)` rather than
    /// the last drag it made — a finger that has lifted has no displacement,
    /// and a stale one would have a game keep steering after the player let go.
    fn drag(&self, slot: u16) -> (i16, i16) {
        let (Some(t), Some(g)) = (self.touch(slot), self.gesture(slot)) else {
            return (0, 0);
        };
        if !t.down {
            return (0, 0);
        }
        (
            t.x.wrapping_sub(g.origin.0) as i16,
            t.y.wrapping_sub(g.origin.1) as i16,
        )
    }

    /// Advance every slot's gesture for a new frame of touch input.
    ///
    /// Runs in `begin_frame`, over state the console already owns, which is what
    /// makes a swipe identical on every host and exact under snapshot/replay. A
    /// host-side recognizer would make one recorded frame mean different things
    /// depending on who replayed it.
    fn track_gestures(&mut self) {
        let threshold = (self.width.min(self.height) / SWIPE_DIVISOR) as i32;
        for (slot, g) in self.gestures.iter_mut().enumerate() {
            let now = self.touches[slot];
            let was = self.prev_touch_down[slot];

            // A swipe lasts exactly the frame it is recognized on, like the
            // gamepad's press edge.
            g.swipe = 0;

            if !now.down {
                *g = Gesture::default();
                continue;
            }
            if !was {
                // Press edge: a finger that has only just landed cannot have
                // travelled, so this frame starts the gesture and reports
                // nothing.
                *g = Gesture {
                    origin: (now.x, now.y),
                    ..Gesture::default()
                };
                continue;
            }

            g.frames = g.frames.saturating_add(1);
            if g.fired != 0 {
                continue;
            }

            let dx = now.x as i32 - g.origin.0 as i32;
            let dy = now.y as i32 - g.origin.1 as i32;
            if dx.abs() < threshold && dy.abs() < threshold {
                continue;
            }
            // Dominant axis only — never a diagonal. Every game that wants this
            // wants one of four answers, and a tie going to X keeps a perfectly
            // diagonal drag deterministic rather than dependent on rounding.
            let dir = if dx.abs() >= dy.abs() {
                if dx < 0 {
                    BTN_LEFT
                } else {
                    BTN_RIGHT
                }
            } else if dy < 0 {
                BTN_UP
            } else {
                BTN_DOWN
            };
            g.swipe = dir;
            g.fired = dir;
        }
    }

    /// `bit0` down · `bit1` pressed this frame · `bit2` released this frame.
    fn touch_state(&self, slot: u16) -> u16 {
        let Some(t) = self.touch(slot) else {
            return 0;
        };
        let was = self.prev_touch_down[slot as usize];
        (t.down as u16) | ((t.down && !was) as u16) << 1 | ((!t.down && was) as u16) << 2
    }

    /// Write a device register (`DEO`). `mem` is the VM's main memory, needed by
    /// the sprite blitter which reads tile data from it.
    ///
    /// Never inlined: inlined into the interpreter's loop (at opt-level 3
    /// it was, with all of draw3d behind it) it turned the loop into 17 KB
    /// whose registers serve the devices rather than the stack machine.
    #[inline(never)]
    pub fn write(&mut self, port: u8, val: u16, mem: &[u8]) {
        let dev = port >> 4;
        let reg = port & 0x0f;
        if let Some(scene) = self.scene3d.as_mut() {
            match dev {
                // Kessel3D's own page.
                0xf => return scene.write(reg, val, mem, &self.palette),
                // The 3D GPU has no light layer; a 3D scene lights itself.
                0x2 => return,
                // cls clears the scene to a colour and wipes the overlay.
                0x1 if reg == 0x6 => {
                    scene.clear = val as u8;
                    scene.clear_drawn();
                    return;
                }
                _ => {}
            }
        }
        match dev {
            0x0 => match reg {
                0x0 => {
                    if val != 0 {
                        self.halt_requested = true;
                    }
                }
                // Palette: stage r/g/b, then strobe the index to commit.
                //
                // The index commits (rather than blue) because that is the
                // order a stack machine can produce for free: `pal(i,r,g,b)`
                // pushes i first, so b comes off the stack first and i last.
                // Committing on blue would need the arguments reversed.
                0x1 => self.palette[(val & 0xff) as usize] = (self.pr, self.pg, self.pb),
                0x2 => self.pr = val as u8,
                0x3 => self.pg = val as u8,
                0x4 => self.pb = val as u8,
                _ => {}
            },
            0x1 => match reg {
                0x0 => self.frame_vector = val,
                0x1 => self.sx = val,
                0x2 => self.sy = val,
                0x3 => self.scolor = val as u8,
                0x4 => self.put_pixel(self.sx, self.sy, self.scolor),
                0x5 => self.blit_sprite(val, mem),
                0x6 => {
                    // cls ignores the camera — it clears the whole screen.
                    let c = val as u8;
                    for px in self.framebuffer.iter_mut() {
                        *px = c;
                    }
                }
                0x7 => self.cam_x = val as i16,
                0x8 => self.cam_y = val as i16,
                0x9 => self.sprite_flags = val as u8,
                // Palette bank for subsequent sprite blits (0..15).
                0xe => self.sprite_bank = (val & 0x0f) as u8,
                // Blit sprite by id from the tileset (base + id*32).
                0xa => {
                    let addr = self
                        .tileset_base
                        .wrapping_add((val & 0xff).wrapping_mul(32));
                    self.blit_sprite(addr, mem);
                }
                0xb => self.tileset_base = val,
                // Draw one 3×5 font glyph (ascii code = val) at (sx,sy) in scolor.
                0xc => self.draw_glyph(val as u8),
                // Horizontal span from the pending sx to x2 (=val) at row sy in
                // scolor — the pseudo-3D road/scanline primitive.
                0xd => self.draw_hline(self.sx, val, self.sy, self.scolor),
                // Vertical span, hline's mirror. It exists for the one thing a
                // row-at-a-time renderer cannot draw: a boundary that moves with
                // **x**. A tilted horizon is exactly that, and so is a column of
                // anything — a bar chart, a wipe, a lift shaft.
                0xf => self.draw_vline(self.sy, val, self.sx, self.scolor),
                _ => {}
            },
            // Light device. Stage a colour, then a radius and y, and commit
            // with x — the same latch-then-strobe shape as the palette, and for
            // the same reason: `light(x,y,r,…)` pushes x first, so x is what
            // comes off the stack last.
            0x2 => match reg {
                0x0 => self.lr = val as u8,
                0x1 => self.lg = val as u8,
                0x2 => self.lb = val as u8,
                0x3 => self.lradius = val,
                0x4 => self.ly = val,
                0x5 => self.draw_light(val, self.ly, self.lradius),
                0x6 => {
                    self.lr = val as u8;
                    self.fill_light();
                }
                0x7 => self.lh = val,
                0x8 => self.lw = val,
                0x9 => self.light_rect(val, self.ly, self.lw, self.lh),
                0xa => self.sh = val,
                0xb => self.sw = val,
                0xc => self.shadow_rect(val, self.ly, self.sw, self.sh),
                _ => {}
            },
            0x3 => {
                if reg == 0x0 && val != 0 {
                    self.rng_state = val as u32;
                }
            }
            0x4 => match reg {
                0x0 => self.storage_addr = val as u8,
                0x2 => self.storage[self.storage_addr as usize] = val as u8,
                _ => {}
            },
            0x5 => match reg {
                0x0 => self.ex = val,
                0x1 => self.ey = val,
                0x2 => self.entities.push(Entity {
                    tag: val,
                    x: self.ex,
                    y: self.ey,
                }),
                0x3 => self.sval = val,
                0x4 => self.signals.push(Signal {
                    id: val,
                    value: self.sval,
                }),
                _ => {}
            },
            0x6 => {
                if reg == 0x0 {
                    self.console.push(val as u8);
                }
            }
            // Tilemap device: set base/width/region, then draw a tw×th block of
            // tiles from the map (ids in memory) via the sprite sheet.
            0x7 => match reg {
                0x0 => self.map_base = val,
                0x1 => self.map_width = val,
                0x2 => self.map_tx = val,
                0x3 => self.map_ty = val,
                0x4 => self.map_sx = val,
                0x5 => self.map_sy = val,
                0x6 => self.map_tw = val,
                0x7 => self.map_th = val,
                0x8 => self.draw_map(mem),
                _ => {}
            },
            // Sound device: record what the game asked for. The machine stays
            // silent and deterministic; a host renders the log.
            0x9 => match reg {
                0x0 => self
                    .sound
                    .push(kessel_audio::AudioEvent::PlaySfx { id: val }),
                0x1 => self
                    .sound
                    .push(kessel_audio::AudioEvent::PlayMusic { id: val }),
                0x2 => self.sound.push(kessel_audio::AudioEvent::StopMusic),
                // Latches, then a commit. See `NoteLatch`.
                0x3 => self.note_latch.frames = val,
                0x4 => self.note_latch.vel = val,
                0x5 => self.note_latch.note = val,
                0x6 => {
                    match (
                        byte(val),
                        midi(self.note_latch.note),
                        byte(self.note_latch.vel),
                    ) {
                        (Some(inst), Some(note), Some(vel)) => {
                            self.sound.push(kessel_audio::AudioEvent::Play {
                                inst,
                                note,
                                vel,
                                frames: self.note_latch.frames,
                            })
                        }
                        _ => self.sound_dropped += 1,
                    }
                }
                0x7 => self.note_latch.inst = val,
                0x8 => {
                    match (
                        byte(val),
                        byte(self.note_latch.inst),
                        midi(self.note_latch.note),
                        byte(self.note_latch.vel),
                    ) {
                        (Some(chan), Some(inst), Some(note), Some(vel)) => {
                            self.sound.push(kessel_audio::AudioEvent::NoteOn {
                                chan,
                                inst,
                                note,
                                vel,
                            })
                        }
                        _ => self.sound_dropped += 1,
                    }
                }
                0x9 => match byte(val) {
                    Some(chan) => self.sound.push(kessel_audio::AudioEvent::NoteOff { chan }),
                    None => self.sound_dropped += 1,
                },
                _ => {}
            },
            // Composite-sprite device: draw a w×h block of sheet tiles at the
            // pending screen (sx,sy) with the current sprite flags.
            0xa => match reg {
                0x0 => self.sprn_id = val,
                0x1 => self.sprn_w = val,
                0x2 => self.sprn_h = val,
                0x3 => self.draw_sprn(mem),
                _ => {}
            },
            // Scaled-sprite device: latch a scale, then blit a sheet tile scaled.
            0xb => match reg {
                0x0 => self.scale_fp = val,
                0x1 => self.draw_sprite_scaled(val, mem),
                _ => {}
            },
            // Trig device: latch the angle; sin/cos are read back via `read`.
            0xc => {
                if reg == 0x0 {
                    self.trig_angle = val;
                }
            }
            // Touch device: latch which slot the next x/y/state read describes.
            // Stored unclamped — the reads treat an impossible slot as an empty
            // one, which is a truthful answer, where clamping would hand back
            // some *other* finger's position.
            0xd if reg == 0x0 => self.touch_slot = val,
            // Rect device: latch a size, then commit with the left edge. The
            // size is latched rather than the second corner so `rect` takes the
            // same four numbers `rect_overlap` does — see `draw_rect`.
            0xe => match reg {
                0x0 => self.rect_h = val,
                0x1 => self.rect_w = val,
                0x2 => self.draw_rect(val, self.sy, self.rect_w, self.rect_h, self.scolor),
                _ => {}
            },
            _ => {}
        }
    }

    /// Draw a `sprn_w × sprn_h` block of sheet tiles anchored at the pending
    /// screen `(sx,sy)`. Tile ids are row-major and contiguous from `sprn_id`
    /// (id at col/row = `sprn_id + row*w + col`), each 8 px cell blitted from the
    /// tileset.
    ///
    /// **A flip mirrors the block, not just its tiles.** `sprite_flags` bit 0/1
    /// mirror each tile's pixels; the cell each tile is *placed* in has to be
    /// mirrored too, or a flipped 2×2 character is four quadrants each reversed
    /// in place — every pixel correct, the picture scrambled. Only the placement
    /// is reflected here; `blit_sprite` still does the pixels.
    fn draw_sprn(&mut self, mem: &[u8]) {
        let (base_x, base_y) = (self.sx, self.sy);
        let flip_x = self.sprite_flags & 0x01 != 0;
        let flip_y = self.sprite_flags & 0x02 != 0;
        for row in 0..self.sprn_h {
            for col in 0..self.sprn_w {
                let id = self
                    .sprn_id
                    .wrapping_add(row.wrapping_mul(self.sprn_w))
                    .wrapping_add(col);
                let addr = self.tileset_base.wrapping_add(id.wrapping_mul(32));
                let cell_col = if flip_x {
                    self.sprn_w.wrapping_sub(1).wrapping_sub(col)
                } else {
                    col
                };
                let cell_row = if flip_y {
                    self.sprn_h.wrapping_sub(1).wrapping_sub(row)
                } else {
                    row
                };
                self.sx = base_x.wrapping_add(cell_col.wrapping_mul(8));
                self.sy = base_y.wrapping_add(cell_row.wrapping_mul(8));
                self.blit_sprite(addr, mem);
            }
        }
        self.sx = base_x;
        self.sy = base_y;
    }

    /// Draw one 3×5 glyph (`code` = ASCII) at the pending `(sx,sy)` in `scolor`.
    /// The caller advances x between characters (4 px/char). Unknown codes draw
    /// nothing. Subject to the camera (via `put_pixel`) — reset `camera(0,0)`
    /// before HUD text.
    fn draw_glyph(&mut self, code: u8) {
        let (x0, y0, color) = (self.sx, self.sy, self.scolor);
        for (r, bits) in glyph_rows(code).iter().enumerate() {
            for col in 0..3u16 {
                if bits & (0x4 >> col) != 0 {
                    self.put_pixel(x0 + col, y0 + r as u16, color);
                }
            }
        }
    }

    /// Draw the pending map region: for each cell, read the tile id from
    /// `mem[map_base + (map_ty+row)*map_width + (map_tx+col)]` and blit that
    /// sheet tile at screen `(map_sx+col*8, map_sy+row*8)`. The camera applies
    /// (via `put_pixel`); sprite flip is forced off for map tiles.
    fn draw_map(&mut self, mem: &[u8]) {
        let saved_flags = self.sprite_flags;
        self.sprite_flags = 0;
        for row in 0..self.map_th {
            for col in 0..self.map_tw {
                let mx = self.map_tx.wrapping_add(col);
                let my = self.map_ty.wrapping_add(row);
                let cell = self
                    .map_base
                    .wrapping_add(my.wrapping_mul(self.map_width))
                    .wrapping_add(mx) as usize;
                let id = mem.get(cell).copied().unwrap_or(0) as u16;
                let addr = self.tileset_base.wrapping_add(id.wrapping_mul(32));
                self.sx = self.map_sx.wrapping_add(col.wrapping_mul(8));
                self.sy = self.map_sy.wrapping_add(row.wrapping_mul(8));
                self.blit_sprite(addr, mem);
            }
        }
        self.sprite_flags = saved_flags;
    }

    /// Clear the per-frame reported state (entities + console output) and
    /// advance per-frame input/timing: the previous gamepad and touch snapshots
    /// (for `btnp`/`btnr` and the touch edges) and the frame counter.
    pub fn begin_frame(&mut self, input: impl Into<Input>) {
        let input = input.into();
        self.prev_gamepad = self.gamepad;
        self.gamepad = input.buttons;
        for (was, now) in self.prev_touch_down.iter_mut().zip(self.touches.iter()) {
            *was = now.down;
        }
        self.touches = input.touches;
        // After the touches land and before anything reads them: the recognizer
        // needs this frame's positions against last frame's down flags.
        self.track_gestures();
        self.stick_x = input.stick_x.clamp(-STICK_FULL, STICK_FULL);
        self.stick_y = input.stick_y.clamp(-STICK_FULL, STICK_FULL);
        self.frame_count = self.frame_count.wrapping_add(1);
        self.entities.clear();
        self.signals.clear();
        self.console.clear();
        self.sound.clear();
        self.halt_requested = false;
        if let Some(scene) = self.scene3d.as_mut() {
            scene.begin_frame();
        }
    }

    /// Finish a frame. On a 2D screen there is nothing to do — every op drew
    /// as it ran. On Kessel3D this is where the scene becomes the GPU's words
    /// and the words become the picture.
    pub fn end_frame(&mut self, mem: &[u8]) {
        if let Some(scene) = self.scene3d.as_mut() {
            scene.end_frame(
                mem,
                self.tileset_base,
                &self.palette,
                &self.framebuffer,
                self.width,
            );
        }
    }

    /// Kessel3D's state, or `None` on a 2D screen.
    pub fn scene3d(&self) -> Option<&Scene3d> {
        self.scene3d.as_deref()
    }

    pub fn scene3d_mut(&mut self) -> Option<&mut Scene3d> {
        self.scene3d.as_deref_mut()
    }

    /// Forget which textures the 3D GPU holds, so the next frame uploads
    /// every texture it samples. For a host whose GPU lost its memory (a
    /// board that was reset); does nothing on a 2D screen.
    pub fn invalidate_gpu_textures(&mut self) {
        if let Some(scene) = self.scene3d.as_mut() {
            scene.invalidate_textures();
        }
    }

    /// What is on screen, as bytes, and how many bytes make a pixel — for the
    /// observation's hash and its changed-pixel box. A 2D screen is its index
    /// framebuffer, one byte a pixel; Kessel3D is the RGB565 picture, two.
    pub fn screen_bytes(&self) -> (Vec<u8>, usize) {
        match &self.scene3d {
            Some(scene) => (
                scene
                    .display()
                    .iter()
                    .flat_map(|p| p.to_le_bytes())
                    .collect(),
                2,
            ),
            None => (self.framebuffer.clone(), 1),
        }
    }

    /// Screen width in pixels — also the framebuffer's row stride.
    pub fn width(&self) -> usize {
        self.width
    }

    /// Screen height in pixels.
    pub fn height(&self) -> usize {
        self.height
    }

    /// `(width, height)` in pixels.
    pub fn size(&self) -> (usize, usize) {
        (self.width, self.height)
    }

    /// Total framebuffer cells.
    pub fn pixels(&self) -> usize {
        self.width * self.height
    }

    /// Switch resolution, resizing and clearing the framebuffer.
    ///
    /// Called once when a ROM is loaded, from its `screen { … }` metadata —
    /// never mid-run. A game's art and layout are authored for one size, so a
    /// resolution that could change under it would be a bug source, not a
    /// feature. The clear matters: a resized buffer would otherwise show the
    /// previous ROM's pixels reinterpreted at the new stride, which is exactly
    /// the plausible-but-wrong picture that is hard to diagnose.
    pub fn set_mode(&mut self, mode: VideoMode) {
        self.width = mode.width();
        self.height = mode.height();
        self.framebuffer = vec![0u8; mode.pixels()];
        // The light layer is sized off the screen too, so it has to be dropped here
        // or the next ROM reads the previous one's light at the new stride —
        // the plausible-but-wrong picture this clear exists to prevent, only
        // smeared diagonally.
        self.light = Vec::new();
        self.lit = false;
        self.shadow = Vec::new();
        self.occluded = false;
        self.scene3d = scene3d_for(mode);
    }

    /// Whether this ROM has lit anything. False means the framebuffer presents
    /// straight through the palette, exactly as it did before lighting existed.
    pub fn is_lit(&self) -> bool {
        self.lit
    }

    /// Bring the light layer into existence at neutral, so a `light()` with no
    /// `ambient()` adds a glow to an otherwise normal-looking scene rather than
    /// punching a hole in a black screen.
    fn enable_light(&mut self) {
        if !self.lit {
            self.light = vec![LIGHT_UNIT; self.pixels() * 3];
            self.shadow = vec![0u8; self.pixels()];
            self.lit = true;
        }
    }

    /// `ambient` — flood the whole light layer with the staged colour. This is
    /// the light layer's `cls`, and like `cls` it is the game's job to call it:
    /// the layer persists across frames because the framebuffer does, and a
    /// light that was cleared for you but a pixel that wasn't would be two
    /// rules for one screen.
    fn fill_light(&mut self) {
        self.enable_light();
        let (r, g, b) = (self.lr, self.lg, self.lb);
        for px in self.light.chunks_exact_mut(3) {
            px.copy_from_slice(&[r, g, b]);
        }
        // The flood clears the occluders too. Blockers have to be declared
        // *before* the lamps they stop, so the frame reads flood → walls →
        // lights, and giving that one clear two names would only invite a game
        // to call one of them.
        if self.occluded {
            for c in self.shadow.iter_mut() {
                *c = 0;
            }
            self.occluded = false;
        }
    }

    /// `shadow_rect` — mark a box solid to light until the next flood.
    ///
    /// A box rather than a per-sprite mask: what stops light in a game like this
    /// is a wall, a crate or a pillar, and all three are already rectangles the
    /// game knows the bounds of. Per-pixel opacity would have to come from the
    /// art, which would mean deciding which palette indices are solid — a rule
    /// no palette can answer for every game.
    ///
    /// World coordinates, signed, clipped: the same rules as `rect`.
    fn shadow_rect(&mut self, x: u16, y: u16, w: u16, h: u16) {
        if w == 0 || h == 0 {
            return;
        }
        self.enable_light();
        let (sw, sh) = (self.width as i32, self.height as i32);
        let (x, y) = (x as i16 as i32, y as i16 as i32);
        let (x, y) = (x - self.cam_x as i32, y - self.cam_y as i32);
        let (x0, y0) = (x.max(0), y.max(0));
        let x1 = (x + w as i32 - 1).min(sw - 1);
        let y1 = (y + h as i32 - 1).min(sh - 1);
        for py in y0..=y1 {
            let row = py as usize * self.width;
            for px in x0..=x1 {
                self.shadow[row + px as usize] = 1;
            }
        }
        if x1 >= x0 && y1 >= y0 {
            self.occluded = true;
        }
    }

    /// `light_rect` — set a box of the light layer to the staged colour.
    ///
    /// **Sources add, fills set.** A radial `light` is a lamp and adds to
    /// whatever is already there; `ambient` and this one are fills and overwrite
    /// it, exactly as `cls` and `rect` overwrite pixels. Without a fill smaller
    /// than the whole screen a lit game has no way to draw a readable HUD: a
    /// score at ambient 6 is white multiplied by 6/64, and no arrangement of
    /// round lights makes a rectangle of text legible without bleeding into the
    /// room behind it.
    ///
    /// Same shape as `rect` in every other way: an origin and a size (not two
    /// corners), signed on both axes so a box off the top-left clips, and a zero
    /// dimension does nothing.
    fn light_rect(&mut self, x: u16, y: u16, w: u16, h: u16) {
        if w == 0 || h == 0 {
            return;
        }
        self.enable_light();
        let (sw, sh) = (self.width as i32, self.height as i32);
        // Signed on both axes, like `rect` — the box it mirrors.
        let (x, y) = (x as i16 as i32, y as i16 as i32);
        let (x, y) = (x - self.cam_x as i32, y - self.cam_y as i32);
        let (x0, y0) = (x.max(0), y.max(0));
        let x1 = (x + w as i32 - 1).min(sw - 1);
        let y1 = (y + h as i32 - 1).min(sh - 1);
        let fill = [self.lr, self.lg, self.lb];
        for py in y0..=y1 {
            let row = py as usize * self.width;
            for px in x0..=x1 {
                let i = (row + px as usize) * 3;
                self.light[i..i + 3].copy_from_slice(&fill);
            }
        }
    }

    /// Add a radial light of the staged colour at world `(x, y)`.
    ///
    /// The camera applies, exactly as it does to `put_pixel` — a torch sits at a
    /// place in the dungeon, not at a place on the glass — and the light clips
    /// at the screen edge for the same reason a sprite does.
    ///
    /// Falloff is `1 - d²/r²`: a bright core easing off to nothing at the rim,
    /// computed with no square root, so a full-screen light is a few hundred
    /// thousand integer multiplies rather than that many `sqrt`s. Contributions
    /// **add** and saturate, which is what makes two torches overlap brighter
    /// and a red light beside a blue one read as magenta between them.
    fn draw_light(&mut self, x: u16, y: u16, radius: u16) {
        let rad =
            (radius as i32).min(self.width.max(self.height) as i32 * MAX_LIGHT_RADIUS_SCREENS);
        if rad <= 0 {
            return;
        }
        self.enable_light();
        let (w, h) = (self.width as i32, self.height as i32);
        // Signed, so a lamp just off the left edge still spills onto the
        // screen — the same rule as the spans and the box.
        let cx = x as i16 as i32 - self.cam_x as i32;
        let cy = y as i16 as i32 - self.cam_y as i32;
        let r2 = rad * rad;
        let (y0, y1) = ((cy - rad).max(0), (cy + rad).min(h - 1));
        let (x0, x1) = ((cx - rad).max(0), (cx + rad).min(w - 1));
        let tint = [self.lr as i32, self.lg as i32, self.lb as i32];
        let vis = self
            .occluded
            .then(|| self.cast_shadows(cx, cy, rad, x0, y0, x1, y1));
        let bw = x1 - x0 + 1;
        for py in y0..=y1 {
            let dy = py - cy;
            let dy2 = dy * dy;
            let row = py as usize * self.width;
            for px in x0..=x1 {
                let dx = px - cx;
                let d2 = dx * dx + dy2;
                if d2 >= r2 {
                    continue;
                }
                if let Some(v) = &vis {
                    if v[((py - y0) * bw + px - x0) as usize] == 0 {
                        continue;
                    }
                }
                let atten = ((r2 - d2) << 8) / r2; // 0..256, 256 = the centre
                let i = (row + px as usize) * 3;
                for (ch, &v) in tint.iter().enumerate() {
                    let add = (v * atten) >> 8;
                    let cell = &mut self.light[i + ch];
                    *cell = (*cell as i32 + add).min(255) as u8;
                }
            }
        }
    }

    /// Which pixels of a light's **clipped** box can see its centre: `1` lit,
    /// `0` in shadow. Indexed `(py - y0) * (x1 - x0 + 1) + px - x0`, in screen
    /// coordinates.
    ///
    /// **The domain is the screen, never the radius.** A `u16` radius is
    /// clamped to a few screens wide, so sizing this by the radius would ask for
    /// megabytes per lamp per frame for a light that is mostly off-screen —
    /// bounded, but absurd. Clipped, the scratch can never exceed one screen
    /// (56 KiB at 240×240) whatever radius a game writes, and the walk costs the
    /// pixels it actually lights.
    ///
    /// Clipping is safe because **every occluder is on-screen**: `shadow_rect`
    /// clips, so any part of a ray outside the screen is unobstructed. The
    /// screen is a rectangle, so a segment from an off-screen centre to an
    /// on-screen pixel leaves it exactly once — everything before that crossing
    /// is outside and therefore clear. A back-step that lands off the domain is
    /// consequently *lit*, not unknown.
    ///
    /// **Propagation, not ray casting.** A pixel is lit when the one pixel
    /// nearer the lamp — a single Bresenham step back along the dominant axis —
    /// is itself lit and not solid. Walking a whole ray per pixel is the obvious
    /// version and is `O(r³)`: a radius-64 lamp would be eight hundred thousand
    /// steps, sixty times a second, per lamp. This is `O(r²)`, the same order as
    /// drawing the light at all, because each pixel reuses the answer its
    /// neighbour already computed.
    ///
    /// The four quadrants run separately so that "one step nearer" is always a
    /// pixel this loop has already visited: with `ax` and `ay` both ascending
    /// from the centre, the back-step lands in an earlier column or an earlier
    /// row of the same column, never ahead. Each quadrant walks only the part of
    /// the clipped box on its side of the centre, so together they cover it once.
    ///
    /// **A solid pixel is lit; what is behind it is not.** Otherwise every wall
    /// facing a torch would be the one thing in the room the torch could not
    /// show you.
    #[allow(clippy::too_many_arguments)]
    fn cast_shadows(
        &self,
        cx: i32,
        cy: i32,
        rad: i32,
        x0: i32,
        y0: i32,
        x1: i32,
        y1: i32,
    ) -> Vec<u8> {
        let bw = x1 - x0 + 1;
        let bh = y1 - y0 + 1;
        if bw <= 0 || bh <= 0 {
            return Vec::new();
        }
        let mut vis = vec![0u8; (bw * bh) as usize];
        // `None` = off the clipped domain, which by the argument above means
        // off-screen: unobstructed, and lit.
        let at = |px: i32, py: i32| {
            ((x0..=x1).contains(&px) && (y0..=y1).contains(&py))
                .then(|| ((py - y0) * bw + px - x0) as usize)
        };
        let solid = |px: i32, py: i32| {
            (x0..=x1).contains(&px)
                && (y0..=y1).contains(&py)
                && self.shadow[py as usize * self.width + px as usize] != 0
        };
        for &sx in &[1i32, -1] {
            for &sy in &[1i32, -1] {
                // Only the part of the clipped box on this quadrant's side.
                let ax_hi = if sx > 0 { x1 - cx } else { cx - x0 }.min(rad);
                let ax_lo = if sx > 0 { x0 - cx } else { cx - x1 }.max(0);
                let ay_hi = if sy > 0 { y1 - cy } else { cy - y0 }.min(rad);
                let ay_lo = if sy > 0 { y0 - cy } else { cy - y1 }.max(0);
                for ax in ax_lo..=ax_hi {
                    for ay in ay_lo..=ay_hi {
                        let (dx, dy) = (sx * ax, sy * ay);
                        let Some(here) = at(cx + dx, cy + dy) else {
                            continue;
                        };
                        if ax == 0 && ay == 0 {
                            vis[here] = 1;
                            continue;
                        }
                        // One step back toward the centre, along whichever axis
                        // the ray is travelling faster.
                        let (bx, by) = if ax >= ay {
                            let n = ax - 1;
                            (n, (ay * n + ax / 2) / ax)
                        } else {
                            let n = ay - 1;
                            ((ax * n + ay / 2) / ay, n)
                        };
                        let (px, py) = (cx + sx * bx, cy + sy * by);
                        vis[here] = match at(px, py) {
                            Some(back) => (vis[back] != 0 && !solid(px, py)) as u8,
                            None => 1, // the ray reaches here through open space
                        };
                    }
                }
            }
        }
        vis
    }

    /// Map a sprite's 4-bit pixel `nibble` onto a palette index through the
    /// current bank: bank `b` draws nibble `n` as colour `b * 16 + n`.
    ///
    /// This is how 4bpp art reaches a 256-colour palette without changing the
    /// sprite format. Bank 0 is the identity, so every existing sprite keeps
    /// exactly the colours it had, and one tile can be drawn in sixteen
    /// different colour schemes by changing a single register.
    ///
    /// Nibble 0 never gets here — it is transparent in every bank, so a bank
    /// switch can't accidentally make a sprite's holes opaque.
    fn banked(&self, nibble: u8) -> u8 {
        (self.sprite_bank << 4) | (nibble & 0x0f)
    }

    /// On Kessel3D, note that the 2D API drew pixel `at` of the overlay.
    fn mark_drawn(&mut self, at: usize) {
        if let Some(scene) = self.scene3d.as_mut() {
            scene.mark_drawn(at);
        }
    }

    /// Draw a pixel at world coordinate (x, y). The camera offset translates
    /// world→screen; off-screen pixels are clipped.
    ///
    /// The coordinates are read **signed**, like every other drawing op here
    /// and like the VDP's `POINT` / `BLIT`. Read unsigned, a sprite at x = -1
    /// under `camera(-5, 0)` landed at 65540 and vanished instead of drawing
    /// at column 4.
    fn put_pixel(&mut self, x: u16, y: u16, color: u8) {
        let sx = x as i16 as i32 - self.cam_x as i32;
        let sy = y as i16 as i32 - self.cam_y as i32;
        let (w, h) = (self.width as i32, self.height as i32);
        if (0..w).contains(&sx) && (0..h).contains(&sy) {
            let at = sy as usize * self.width + sx as usize;
            self.framebuffer[at] = color;
            self.mark_drawn(at);
        }
    }

    /// Blit an 8×8, 4-bits-per-pixel sprite from `mem[addr..addr+32]` at the
    /// current (sx, sy). Two pixels per byte (high nibble = left). Colour 0 is
    /// transparent. `sprite_flags` bit0/bit1 mirror the source horizontally /
    /// vertically. The destination position is subject to the camera (via
    /// `put_pixel`).
    fn blit_sprite(&mut self, addr: u16, mem: &[u8]) {
        let flip_x = self.sprite_flags & 0x01 != 0;
        let flip_y = self.sprite_flags & 0x02 != 0;
        for row in 0u16..8 {
            for col in 0u16..8 {
                let src_col = if flip_x { 7 - col } else { col };
                let src_row = if flip_y { 7 - row } else { row };
                let byte_addr = addr.wrapping_add(src_row * 4 + src_col / 2) as usize;
                let byte = mem.get(byte_addr).copied().unwrap_or(0);
                let ci = if src_col % 2 == 0 {
                    byte >> 4
                } else {
                    byte & 0x0f
                };
                if ci != 0 {
                    let c = self.banked(ci);
                    self.put_pixel(self.sx.wrapping_add(col), self.sy.wrapping_add(row), c);
                }
            }
        }
    }

    /// Fill a horizontal span from world x `xa`..`xb` (inclusive, order-free) at
    /// row `y` in `color`. The camera translates world→screen and the span is
    /// clipped to the framebuffer, so the loop runs at most one screen width —
    /// cheap enough to draw a full pseudo-3D road one row at a time.
    fn draw_hline(&mut self, xa: u16, xb: u16, y: u16, color: u8) {
        let sy = y as i32 - self.cam_y as i32;
        if !(0..self.height as i32).contains(&sy) {
            return;
        }
        // Interpret the endpoints as signed, so a span whose left edge runs off
        // the screen (a road center that dips below 0) clips instead of wrapping
        // to a huge positive x and vanishing.
        let (xa, xb) = (xa as i16 as i32, xb as i16 as i32);
        let (lo, hi) = if xa <= xb { (xa, xb) } else { (xb, xa) };
        let sxa = (lo - self.cam_x as i32).max(0);
        let sxb = (hi - self.cam_x as i32).min(self.width as i32 - 1);
        let c = color;
        let row = sy as usize * self.width;
        let mut sx = sxa;
        while sx <= sxb {
            self.framebuffer[row + sx as usize] = c;
            self.mark_drawn(row + sx as usize);
            sx += 1;
        }
    }

    /// Vertical span from `ya` to `yb` down column `x`, in `color`.
    ///
    /// The exact mirror of [`draw_hline`](Self::draw_hline), down to reading its
    /// endpoints as **signed**: a column whose top runs off the screen has to
    /// clip rather than wrap to a huge positive y and vanish, which is what a
    /// tilted horizon does the moment the tilt lifts one end above row 0.
    fn draw_vline(&mut self, ya: u16, yb: u16, x: u16, color: u8) {
        let sx = x as i32 - self.cam_x as i32;
        if !(0..self.width as i32).contains(&sx) {
            return;
        }
        let (ya, yb) = (ya as i16 as i32, yb as i16 as i32);
        let (lo, hi) = if ya <= yb { (ya, yb) } else { (yb, ya) };
        let sya = (lo - self.cam_y as i32).max(0);
        let syb = (hi - self.cam_y as i32).min(self.height as i32 - 1);
        let c = color;
        let mut sy = sya;
        while sy <= syb {
            let at = sy as usize * self.width + sx as usize;
            self.framebuffer[at] = c;
            self.mark_drawn(at);
            sy += 1;
        }
    }

    /// Filled `w × h` rectangle with its top-left corner at (`x`, `y`), in
    /// `color`.
    ///
    /// **Origin and size, not two corners.** `rect_overlap` — the builtin that
    /// already describes a rectangle in luax — takes `x, y, w, h`, and a game
    /// that tests a box and then draws it should hand both the same four
    /// numbers. Two spellings of one rectangle is an off-by-one waiting for the
    /// second reader, and the three helpers the corpus wrote before this port
    /// existed (`piano`'s `box`, `motion`'s `block`, `paint`'s `blob`) all took
    /// a size too.
    ///
    /// A zero-width or zero-height box draws nothing, which is the answer
    /// `rect_overlap` gives it as well.
    ///
    /// Both axes are read **signed**, for the reason [`draw_hline`](Self::draw_hline)
    /// reads its endpoints that way: a box that has scrolled off the left or top
    /// edge must clip rather than wrap to a huge positive coordinate and vanish.
    /// The clip is computed once rather than per row — stacking `h` calls to
    /// `draw_hline` would make `rect(0, 0, 4, 60000)` cost sixty thousand calls
    /// to be told the rows are off-screen.
    fn draw_rect(&mut self, x: u16, y: u16, w: u16, h: u16, color: u8) {
        if w == 0 || h == 0 {
            return;
        }
        let (x, y) = (x as i16 as i32, y as i16 as i32);
        let (w, h) = (w as i32, h as i32);
        let x0 = (x - self.cam_x as i32).max(0);
        let x1 = (x + w - 1 - self.cam_x as i32).min(self.width as i32 - 1);
        let y0 = (y - self.cam_y as i32).max(0);
        let y1 = (y + h - 1 - self.cam_y as i32).min(self.height as i32 - 1);
        let mut sy = y0;
        while sy <= y1 {
            let row = sy as usize * self.width;
            let mut sx = x0;
            while sx <= x1 {
                self.framebuffer[row + sx as usize] = color;
                self.mark_drawn(row + sx as usize);
                sx += 1;
            }
            sy += 1;
        }
    }

    /// Blit sheet tile `id` at the pending `(sx,sy)`, nearest-neighbour scaled by
    /// `scale_fp` (8.8 fixed: 256 = 1.0). Colour 0 stays transparent and the
    /// current `sprite_flags` (flip) apply. The destination side is clamped to a
    /// screen width so an absurd scale can't blow up the pixel loop — for
    /// distance-scaled cars, signs and trees in a racer.
    fn draw_sprite_scaled(&mut self, id: u16, mem: &[u8]) {
        let addr = self.tileset_base.wrapping_add(id.wrapping_mul(32));
        let flip_x = self.sprite_flags & 0x01 != 0;
        let flip_y = self.sprite_flags & 0x02 != 0;
        // Destination side length in px = 8 * scale / 256, at least 1.
        let dst = ((8u32 * self.scale_fp as u32 / 256).max(1))
            .min(self.width.max(self.height) as u32) as u16;
        // The VDP's `STRETCH_BLIT` rule, so both draw the same pixels: a 16.16
        // step truncated once, sampled at the pixel's *centre*. Centre sampling
        // also keeps a shrink from favouring the top-left of the tile. `src`
        // stays in 0..7 because the step was truncated.
        let step = 8 * 65536 / dst as u32;
        let src = |i: u16| (((step >> 1) + i as u32 * step) >> 16) as u16;
        // A flip mirrors the *destination* (the last column draws first), not
        // the source index — the two differ wherever the step was truncated.
        let last = dst - 1;
        for dy in 0..dst {
            let src_row = src(if flip_y { last - dy } else { dy });
            for dx in 0..dst {
                let src_col = src(if flip_x { last - dx } else { dx });
                let byte_addr = addr.wrapping_add(src_row * 4 + src_col / 2) as usize;
                let byte = mem.get(byte_addr).copied().unwrap_or(0);
                let ci = if src_col % 2 == 0 {
                    byte >> 4
                } else {
                    byte & 0x0f
                };
                if ci != 0 {
                    let c = self.banked(ci);
                    self.put_pixel(self.sx.wrapping_add(dx), self.sy.wrapping_add(dy), c);
                }
            }
        }
    }

    /// xorshift32 — deterministic given the seed, returns the low 16 bits.
    fn next_rand(&mut self) -> u16 {
        let mut x = self.rng_state;
        x ^= x << 13;
        x ^= x >> 17;
        x ^= x << 5;
        self.rng_state = x;
        (x & 0xffff) as u16
    }

    /// Expand the palette-index framebuffer into packed RGBA (4 bytes/pixel),
    /// for the host window and the PNG encoder.
    pub fn framebuffer_rgba(&self) -> Vec<u8> {
        let mut out = vec![0u8; self.pixels() * 4];
        self.framebuffer_rgba_into(&mut out);
        out
    }

    /// The same expansion, written into a caller-owned buffer. Returns false if
    /// `dst` is smaller than `width * height * 4`.
    ///
    /// This exists for hosts that blit every frame at 60 Hz — a mobile app
    /// filling a direct `ByteBuffer`, say. Handing them the allocating variant
    /// would churn 64 KiB per frame through their allocator for nothing.
    pub fn framebuffer_rgba_into(&self, dst: &mut [u8]) -> bool {
        if dst.len() < self.pixels() * 4 {
            return false;
        }
        if let Some(scene) = &self.scene3d {
            // The board's scan-out widening, so the PNG an agent reads is the
            // board's picture to the bit.
            for (px, &p) in dst.chunks_exact_mut(4).zip(scene.display()) {
                let [r, g, b] = kessel_3d::cmd::expand565(p);
                px.copy_from_slice(&[r, g, b, 0xff]);
            }
            return true;
        }
        if !self.lit {
            for (px, &idx) in dst.chunks_exact_mut(4).zip(self.framebuffer.iter()) {
                let (r, g, b) = self.palette[idx as usize];
                px.copy_from_slice(&[r, g, b, 0xff]);
            }
            return true;
        }
        // Lighting resolves **here**, on the way out, and nowhere else. The
        // framebuffer stays 8-bit indices, so nothing upstream of this line
        // forks: not the blitter, not the tilemap, not the sprite banks, not a
        // game's own `peek` at what it drew. Every host — the window, Android,
        // and the PNG an agent reads — comes through this one function, so all
        // three see one picture without a line of host code.
        for ((px, &idx), l) in dst
            .chunks_exact_mut(4)
            .zip(self.framebuffer.iter())
            .zip(self.light.chunks_exact(3))
        {
            let (r, g, b) = self.palette[idx as usize];
            px.copy_from_slice(&[shade(r, l[0]), shade(g, l[1]), shade(b, l[2]), 0xff]);
        }
        true
    }
}

/// Kessel3D's state for a screen that needs it.
fn scene3d_for(mode: VideoMode) -> Option<Box<Scene3d>> {
    (mode == VideoMode::Kessel3D).then(|| Box::new(Scene3d::new(mode.pixels())))
}

/// One channel through one light level. `LIGHT_UNIT` is the identity; above it
/// the channel brightens and clamps at white rather than wrapping to black.
fn shade(c: u8, l: u8) -> u8 {
    ((c as u32 * l as u32) / LIGHT_UNIT as u32).min(255) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trig_matches_the_float_formula() {
        for a in 0..256u16 {
            for cosine in [false, true] {
                let radians = a as f64 / 256.0 * std::f64::consts::TAU;
                let v = if cosine { radians.cos() } else { radians.sin() };
                let want = ((v * 256.0).round() as i32).clamp(-256, 256) as i16 as u16;
                assert_eq!(trig_fp(a, cosine), want, "angle {a} cos {cosine}");
                assert_eq!(trig_fp(a + 256, cosine), want, "only the low byte counts");
            }
        }
    }

    /// Every test here runs the default screen.
    const CLASSIC_PIXELS: usize = SHORT_SIDE * SHORT_SIDE;

    #[test]
    fn pixel_and_cls() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 5, &mem); // color = 5
        d.write(0x11, 10, &mem); // x = 10
        d.write(0x12, 20, &mem); // y = 20
        d.write(0x14, 0, &mem); // pixel
        assert_eq!(d.framebuffer[20 * SHORT_SIDE + 10], 5);
        d.write(0x16, 3, &mem); // cls color 3
        assert!(d.framebuffer.iter().all(|&p| p == 3));
    }

    #[test]
    fn pixel_out_of_bounds_ignored() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x11, 999, &mem);
        d.write(0x12, 999, &mem);
        d.write(0x14, 0, &mem); // should be a no-op, not a panic
        assert!(d.framebuffer.iter().all(|&p| p == 0));
    }

    #[test]
    fn sprite_blit_4bpp() {
        let mut d = Devices::new();
        // Top row: pixels [1,2,3,4,0,0,0,0] -> bytes 0x12, 0x34, 0x00, 0x00
        let mut mem = [0u8; 64];
        mem[0] = 0x12;
        mem[1] = 0x34;
        d.write(0x11, 0, &mem); // x
        d.write(0x12, 0, &mem); // y
        d.write(0x15, 0, &mem); // sprite from addr 0
        assert_eq!(d.framebuffer[0], 1);
        assert_eq!(d.framebuffer[1], 2);
        assert_eq!(d.framebuffer[2], 3);
        assert_eq!(d.framebuffer[3], 4);
        assert_eq!(d.framebuffer[4], 0); // transparent stays background
    }

    #[test]
    fn camera_offset_translates_and_clips() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x17, 10, &mem); // cam_x = 10
        d.write(0x18, 5, &mem); // cam_y = 5
        d.write(0x13, 6, &mem); // colour 6
                                // World (12,7) -> screen (2,2).
        d.write(0x11, 12, &mem);
        d.write(0x12, 7, &mem);
        d.write(0x14, 0, &mem); // pixel
        assert_eq!(d.framebuffer[2 * SHORT_SIDE + 2], 6);
        // World (0,0) -> screen (-10,-5) -> clipped.
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0x14, 0, &mem);
        assert_eq!(d.framebuffer[0], 0);
    }

    #[test]
    fn negative_world_coordinates_survive_a_negative_camera() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x17, -5i16 as u16, &mem); // camera(-5, 0)
        d.write(0x13, 6, &mem);
        // World (-1, 0) -> screen (4, 0), as hline/rect and the VDP's POINT read it.
        d.write(0x11, -1i16 as u16, &mem);
        d.write(0x12, 0, &mem);
        d.write(0x14, 0, &mem);
        assert_eq!(d.framebuffer[4], 6);
    }

    /// Every row of tile 0 = colours 1..8, so a drawn colour names the source
    /// column it was sampled from (colour c = column c - 1) whichever row a
    /// scale lands on.
    fn ramp_row_tile() -> [u8; 32] {
        [0x12, 0x34, 0x56, 0x78].repeat(8).try_into().unwrap()
    }

    fn top_row_of_scaled(scale_fp: u16, flags: u16, dst: usize) -> Vec<u8> {
        let mut d = Devices::new();
        let mem = ramp_row_tile();
        d.write(0x19, flags, &mem);
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0xb0, scale_fp, &mem);
        d.write(0xb1, 0, &mem);
        d.framebuffer[..dst].to_vec()
    }

    #[test]
    fn scaled_sprite_samples_pixel_centres_like_stretch_blit() {
        // Half size: step 2.0 from 1.0, so columns 1, 3, 5, 7 — not 0, 2, 4, 6,
        // which is what sampling at the pixel's left edge picked.
        assert_eq!(top_row_of_scaled(128, 0, 4), [2, 4, 6, 8]);
        // dst 3: step = 8 * 65536 / 3 truncated, so the centre of i = 1 lands a
        // hair under column 4. The VDP truncates the same way.
        assert_eq!(top_row_of_scaled(96, 0, 3), [2, 4, 7]);
    }

    #[test]
    fn scaled_sprite_flip_mirrors_the_destination() {
        // STRETCH_BLIT flips by drawing the columns right to left, so the
        // flipped row is the unflipped one reversed — not `7 - src`, which
        // would give [8, 5, 2] here.
        assert_eq!(top_row_of_scaled(96, 0x01, 3), [7, 4, 2]);
    }

    #[test]
    fn sprite_flip_x() {
        let mut d = Devices::new();
        // Top row pixels [1,2,3,4,0,0,0,0].
        let mut mem = [0u8; 64];
        mem[0] = 0x12;
        mem[1] = 0x34;
        d.write(0x19, 0x01, &mem); // flip-x
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0x15, 0, &mem); // sprite
                                // Mirrored: col 7 <- src 0 (=1), col 4 <- src 3 (=4).
        assert_eq!(d.framebuffer[7], 1);
        assert_eq!(d.framebuffer[6], 2);
        assert_eq!(d.framebuffer[5], 3);
        assert_eq!(d.framebuffer[4], 4);
        assert_eq!(d.framebuffer[0], 0); // src 7 was transparent
    }

    /// Flipping a multi-tile block has to mirror where the tiles *go*, not only
    /// the pixels inside each one. Mirroring pixels alone gives you every pixel
    /// correct and the picture scrambled — the failure a 2×2 character hits the
    /// first time it turns around.
    #[test]
    fn sprn_flip_mirrors_the_block_layout() {
        let mut d = Devices::new();
        // A 4-tile sheet at 0; tile n's top-left pixel is colour n+1, so the
        // framebuffer reports which tile landed in which cell.
        let mut mem = [0u8; 4 * 32];
        for n in 0..4 {
            mem[n * 32] = ((n as u8) + 1) << 4;
        }
        d.write(0x1b, 0, &mem); // tileset base

        let corner =
            |d: &Devices, cx: usize, cy: usize| d.framebuffer[cy * 8 * SHORT_SIDE + cx * 8];

        // Unflipped: ids 1,2 / 3,4 across the 2×2 block.
        d.write(0x19, 0x00, &mem);
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0xa0, 0, &mem); // base id
        d.write(0xa1, 2, &mem); // w
        d.write(0xa2, 2, &mem); // h
        d.write(0xa3, 0, &mem); // draw
        assert_eq!((corner(&d, 0, 0), corner(&d, 1, 0)), (1, 2));
        assert_eq!((corner(&d, 0, 1), corner(&d, 1, 1)), (3, 4));

        // Flip-x: the columns swap, so the top row reads 2,1 — each tile's own
        // pixels are mirrored as well, which puts tile 2's marker at its right
        // edge rather than the cell corner.
        d.write(0x16, 0, &mem); // clear
        d.write(0x19, 0x01, &mem);
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0xa3, 0, &mem);
        assert_eq!(
            d.framebuffer[15], 1,
            "tile 1 belongs in the right-hand cell"
        );
        assert_eq!(d.framebuffer[7], 2, "tile 2 belongs in the left-hand cell");

        // Flip-y: the rows swap.
        d.write(0x16, 0, &mem);
        d.write(0x19, 0x02, &mem);
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0xa3, 0, &mem);
        assert_eq!(
            d.framebuffer[7 * SHORT_SIDE],
            3,
            "tile 3 belongs in the top cell"
        );
        assert_eq!(
            d.framebuffer[15 * SHORT_SIDE],
            1,
            "tile 1 belongs in the bottom cell"
        );
    }

    #[test]
    fn blit_sprite_by_id() {
        let mut d = Devices::new();
        let mut mem = [0u8; 128];
        // Tile id 1 lives at base(0) + 1*32 = 32; its top-left pixel is colour 5.
        mem[32] = 0x50;
        d.write(0x1b, 0, &mem); // tileset base = 0
        d.write(0x11, 3, &mem); // x = 3
        d.write(0x12, 4, &mem); // y = 4
        d.write(0x1a, 1, &mem); // blit id 1
        assert_eq!(d.framebuffer[4 * SHORT_SIDE + 3], 5);
    }

    #[test]
    fn draw_map_blits_cells() {
        let mut d = Devices::new();
        let mut mem = vec![0u8; 256];
        // Sheet at 100: tile 1's top-left pixel is colour 5 (tile 0 stays blank).
        let sheet = 100usize;
        mem[sheet + 32] = 0x50;
        d.write(0x1b, sheet as u16, &mem); // tileset base
                                           // 2x2 map at 0, width 2: cells [0,1 / 1,0].
        mem[0] = 0;
        mem[1] = 1;
        mem[2] = 1;
        mem[3] = 0;
        d.write(0x70, 0, &mem); // map base
        d.write(0x71, 2, &mem); // map width
        d.write(0x72, 0, &mem); // tx
        d.write(0x73, 0, &mem); // ty
        d.write(0x74, 0, &mem); // sx
        d.write(0x75, 0, &mem); // sy
        d.write(0x76, 2, &mem); // tw
        d.write(0x77, 2, &mem); // th
        d.write(0x78, 0, &mem); // draw
        assert_eq!(d.framebuffer[8], 5); // cell (1,0) = tile 1 -> screen (8,0)
        assert_eq!(d.framebuffer[8 * SHORT_SIDE], 5); // cell (0,1) -> screen (0,8)
        assert_eq!(d.framebuffer[0], 0); // cell (0,0) = tile 0 (blank)
    }

    #[test]
    fn gamepad_and_entities() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.begin_frame(BTN_LEFT | BTN_A);
        assert_eq!(d.read(0x20), (BTN_LEFT | BTN_A) as u16);
        d.write(0x50, 34, &mem); // ent x
        d.write(0x51, 110, &mem); // ent y
        d.write(0x52, 1, &mem); // commit tag 1
        assert_eq!(
            d.entities,
            vec![Entity {
                tag: 1,
                x: 34,
                y: 110
            }]
        );
    }

    /// The stick reads back as two's complement, so a game declaring the value
    /// `int` sees a negative number rather than a very large positive one.
    #[test]
    fn the_stick_reads_back_signed() {
        let mut d = Devices::new();
        d.begin_frame(Input {
            stick_x: -STICK_FULL,
            stick_y: 128,
            ..Input::default()
        });
        assert_eq!(d.read(0x23) as i16, -STICK_FULL);
        assert_eq!(d.read(0x24) as i16, 128);
    }

    /// A host that reports more than full deflection must not be able to make a
    /// game move faster than its own maths allows for.
    #[test]
    fn the_stick_is_clamped_to_full_deflection() {
        let mut d = Devices::new();
        d.begin_frame(Input {
            stick_x: 30_000,
            stick_y: -30_000,
            ..Input::default()
        });
        assert_eq!(d.read(0x23) as i16, STICK_FULL);
        assert_eq!(d.read(0x24) as i16, -STICK_FULL);
    }

    /// Select a slot, then read it — the trig device's shape, applied to touch.
    #[test]
    fn touch_slots_report_position_and_count() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        let mut input = Input::default();
        input.touches[0] = Touch {
            x: 10,
            y: 20,
            down: true,
        };
        input.touches[2] = Touch {
            x: 200,
            y: 5,
            down: true,
        };
        d.begin_frame(input);

        assert_eq!(d.read(0xd0), 2, "two fingers are down");
        d.write(0xd0, 2, &mem);
        assert_eq!((d.read(0xd1), d.read(0xd2)), (200, 5));
        d.write(0xd0, 1, &mem);
        assert_eq!(
            (d.read(0xd1), d.read(0xd2), d.read(0xd3)),
            (0, 0, 0),
            "an empty slot reads as empty"
        );
    }

    /// Press and release are per slot and last exactly one frame — the touch
    /// equivalent of `btnp`/`btnr`, and what makes a tap distinguishable from a
    /// finger that has been resting there for a second.
    #[test]
    fn touch_edges_last_one_frame() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        let down = |x, y| {
            let mut i = Input::default();
            i.touches[0] = Touch { x, y, down: true };
            i
        };

        d.write(0xd0, 0, &mem);
        d.begin_frame(down(4, 4));
        assert_eq!(d.read(0xd3), 0b011, "down + pressed");

        d.begin_frame(down(5, 5));
        assert_eq!(d.read(0xd3), 0b001, "still down, no longer a new press");

        d.begin_frame(Input::default());
        assert_eq!(d.read(0xd3), 0b100, "released");

        d.begin_frame(Input::default());
        assert_eq!(d.read(0xd3), 0, "and the release does not repeat");
    }

    /// Drag one finger through `path`, returning what slot 0's gesture
    /// registers read at each step: `(swipe, dx, dy, frames)`.
    fn drag_path(d: &mut Devices, path: &[(u16, u16)]) -> Vec<(u16, i16, i16, u16)> {
        let mem = [0u8; 8];
        d.write(0xd0, 0, &mem); // latch slot 0
        path.iter()
            .map(|&(x, y)| {
                let mut i = Input::default();
                i.touches[0] = Touch { x, y, down: true };
                d.begin_frame(i);
                (
                    d.read(0xd4),
                    d.read(0xd5) as i16,
                    d.read(0xd6) as i16,
                    d.read(0xd7),
                )
            })
            .collect()
    }

    /// The threshold is a fraction of the screen's *short* side, so the same
    /// drag is the same gesture on every screen — including the rectangular
    /// ones, where the long side would otherwise make a horizontal swipe
    /// longer than a vertical one.
    #[test]
    fn the_swipe_threshold_follows_the_short_side_on_every_screen() {
        assert_eq!(SHORT_SIDE / SWIPE_DIVISOR, 30);

        // 20 px right is a drag; 40 px is a swipe — on all three screens.
        let short = [(40, 40), (60, 40)];
        let long = [(40, 40), (80, 40)];
        for mode in [
            VideoMode::Square240,
            VideoMode::Portrait320,
            VideoMode::Landscape320,
        ] {
            let mut d = Devices::with_mode(mode);
            assert_eq!(
                drag_path(&mut d, &short)[1].0,
                0,
                "{mode:?}: 20 px is not a swipe"
            );
            let mut d = Devices::with_mode(mode);
            assert_eq!(
                drag_path(&mut d, &long)[1].0,
                BTN_RIGHT as u16,
                "{mode:?}: 40 px is a swipe"
            );
        }
    }

    /// A swipe is recognized *mid-gesture*, the frame the finger passes the
    /// threshold — iOS's `UISwipeGestureRecognizer` timing rather than Android's
    /// `onFling`, which waits for the lift. A console wants the board to move as
    /// you swipe, not after you let go.
    #[test]
    fn a_swipe_fires_once_mid_gesture_not_on_release() {
        let mut d = Devices::new();
        let seen = drag_path(
            &mut d,
            &[
                (60, 60),  // press: no travel yet
                (80, 60),  // 20 px — under the 30 px threshold
                (95, 60),  // 35 px — recognized here
                (110, 60), // still dragging: one press is one swipe
            ],
        );
        assert_eq!(seen[0].0, 0, "a landing finger cannot have swiped");
        assert_eq!(seen[1].0, 0, "under the threshold");
        assert_eq!(seen[2].0, BTN_RIGHT as u16, "recognized while still down");
        assert_eq!(seen[3].0, 0, "one press is one swipe");

        // Lifting reports nothing extra — the swipe already happened.
        d.begin_frame(Input::default());
        assert_eq!(d.read(0xd4), 0);
    }

    /// Each of the four directions, by dominant axis. Never a diagonal: every
    /// game that wants a swipe wants one of four answers.
    #[test]
    fn a_swipe_reports_the_dominant_axis_as_a_button_bit() {
        for (to, expect) in [
            ((20, 60), BTN_LEFT),
            ((100, 60), BTN_RIGHT),
            ((60, 20), BTN_UP),
            ((60, 100), BTN_DOWN),
            // Mostly right, slightly up: the dominant axis wins outright.
            ((100, 50), BTN_RIGHT),
        ] {
            let mut d = Devices::new();
            let seen = drag_path(&mut d, &[(60, 60), to]);
            assert_eq!(
                seen[1].0, expect as u16,
                "dragging from (60,60) to {to:?} should report {expect:#04x}"
            );
        }
    }

    /// An exactly diagonal drag has to resolve *somewhere* deterministically,
    /// or the same replayed frame gives two answers.
    #[test]
    fn a_perfectly_diagonal_swipe_breaks_the_tie_toward_x() {
        let mut d = Devices::new();
        let seen = drag_path(&mut d, &[(60, 60), (90, 90)]);
        assert_eq!(seen[1].0, BTN_RIGHT as u16);
    }

    /// The continuous half: displacement from the origin, signed, plus how long
    /// the press has lasted. This is what a game needs that a bare direction
    /// cannot give it — and it is signed so a leftward drag does not wrap.
    #[test]
    fn a_drag_reports_signed_displacement_and_its_age() {
        let mut d = Devices::new();
        let seen = drag_path(&mut d, &[(60, 60), (50, 70), (30, 90)]);

        assert_eq!((seen[0].1, seen[0].2), (0, 0), "the origin is the origin");
        assert_eq!((seen[1].1, seen[1].2), (-10, 10), "left and down of it");
        assert_eq!((seen[2].1, seen[2].2), (-30, 30));

        assert_eq!(seen[0].3, 0, "a landing finger is zero frames old");
        assert_eq!((seen[1].3, seen[2].3), (1, 2));
    }

    /// A game already has the current position, so a signed delta hands back the
    /// origin for free — which is why the delta is what the device exposes.
    #[test]
    fn the_origin_is_recoverable_from_position_and_delta() {
        let mut d = Devices::new();
        drag_path(&mut d, &[(60, 60), (30, 90)]);
        let (x, y) = (d.read(0xd1) as i32, d.read(0xd2) as i32);
        let (dx, dy) = (d.read(0xd5) as i16 as i32, d.read(0xd6) as i16 as i32);
        assert_eq!((x - dx, y - dy), (60, 60));
    }

    /// Lifting ends the gesture outright: a released finger has no displacement,
    /// and a stale one would have a game keep steering after the player let go.
    #[test]
    fn releasing_clears_the_drag_and_starts_a_new_gesture() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0xd0, 0, &mem);
        drag_path(&mut d, &[(60, 60), (30, 60)]);
        assert_eq!(d.read(0xd5) as i16, -30);

        d.begin_frame(Input::default());
        assert_eq!((d.read(0xd5) as i16, d.read(0xd6) as i16), (0, 0));
        assert_eq!(d.read(0xd7), 0, "frames reset with the gesture");

        // A fresh press swipes again — "one press is one swipe", not "one swipe
        // ever".
        let again = drag_path(&mut d, &[(60, 60), (100, 60)]);
        assert_eq!(again[1].0, BTN_RIGHT as u16);
    }

    /// Gestures are per slot, so two thumbs can swipe opposite ways at once.
    /// A screen-level swipe register would have made one of them disappear.
    #[test]
    fn two_fingers_swipe_independently() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        let frame = |d: &mut Devices, a: (u16, u16), b: (u16, u16)| {
            let mut i = Input::default();
            i.touches[0] = Touch {
                x: a.0,
                y: a.1,
                down: true,
            };
            i.touches[1] = Touch {
                x: b.0,
                y: b.1,
                down: true,
            };
            d.begin_frame(i);
        };
        frame(&mut d, (60, 60), (60, 60));
        frame(&mut d, (100, 60), (20, 60));

        d.write(0xd0, 0, &mem);
        assert_eq!((d.read(0xd4), d.read(0xd5) as i16), (BTN_RIGHT as u16, 40));
        d.write(0xd0, 1, &mem);
        assert_eq!((d.read(0xd4), d.read(0xd5) as i16), (BTN_LEFT as u16, -40));
    }

    /// A slot the console does not have reads as an empty one rather than
    /// wrapping onto a real finger. Same rule as an off-screen `pset`: the only
    /// answer that cannot make a game act on something the player never did.
    #[test]
    fn an_impossible_touch_slot_reads_empty() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        let mut input = Input::default();
        input.touches[0] = Touch {
            x: 77,
            y: 88,
            down: true,
        };
        d.begin_frame(input);

        d.write(0xd0, 9999, &mem);
        assert_eq!((d.read(0xd1), d.read(0xd2), d.read(0xd3)), (0, 0, 0));
        // The real finger is still reachable — the guard is a range, not a
        // blanket refusal.
        d.write(0xd0, 0, &mem);
        assert_eq!((d.read(0xd1), d.read(0xd2)), (77, 88));
    }

    #[test]
    fn rng_is_deterministic_and_seedable() {
        let mut a = Devices::new();
        let mut b = Devices::new();
        let mem = [0u8; 8];
        a.write(0x30, 42, &mem);
        b.write(0x30, 42, &mem);
        let sa: Vec<u16> = (0..5).map(|_| a.read(0x30)).collect();
        let sb: Vec<u16> = (0..5).map(|_| b.read(0x30)).collect();
        assert_eq!(sa, sb);
        // Different seed -> different stream (overwhelmingly likely).
        let mut c = Devices::new();
        c.write(0x30, 43, &mem);
        let sc: Vec<u16> = (0..5).map(|_| c.read(0x30)).collect();
        assert_ne!(sa, sc);
    }

    #[test]
    fn storage_persists() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x40, 7, &mem); // addr = 7
        d.write(0x42, 99, &mem); // write 99
        d.write(0x40, 7, &mem); // addr = 7
        assert_eq!(d.read(0x41), 99);
    }

    #[test]
    fn palette_write_commits_on_the_index_strobe() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x02, 0x11, &mem); // r
        d.write(0x03, 0x22, &mem); // g
        d.write(0x04, 0x33, &mem); // b
        assert_ne!(d.palette[2], (0x11, 0x22, 0x33), "must not commit early");
        d.write(0x01, 2, &mem); // index -> commit
        assert_eq!(d.palette[2], (0x11, 0x22, 0x33));
    }

    /// The whole 256-entry range is writable — the high indices are what a
    /// 240×240 game with a deep palette actually uses.
    #[test]
    fn palette_reaches_index_255() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x02, 1, &mem);
        d.write(0x03, 2, &mem);
        d.write(0x04, 3, &mem);
        d.write(0x01, 255, &mem);
        assert_eq!(d.palette[255], (1, 2, 3));
    }

    /// The default palette must be a *known* 256 colours, not 16 real ones and
    /// 240 blacks — a game drawing in index 200 should see a colour.
    #[test]
    fn default_palette_fills_all_256_entries() {
        let d = Devices::new();
        assert_eq!(d.palette[0..16], BASE_16, "base 16 must be unchanged");
        // 6x6x6 cube: index 16 is black, 231 is white, and rgb6 names them.
        assert_eq!(d.palette[rgb6(0, 0, 0) as usize], (0x00, 0x00, 0x00));
        assert_eq!(d.palette[rgb6(5, 5, 5) as usize], (0xFF, 0xFF, 0xFF));
        assert_eq!(d.palette[rgb6(5, 0, 0) as usize], (0xFF, 0x00, 0x00));
        // Grey ramp ascends and is neutral.
        let (r, g, b) = d.palette[240];
        assert!(
            r == g && g == b,
            "grey ramp must be neutral, got {r},{g},{b}"
        );
        assert!(d.palette[255].0 > d.palette[232].0, "ramp must ascend");
    }

    /// Colours above 15 must survive the trip to the framebuffer. They used to
    /// be masked to a nibble, which silently drew a different colour.
    #[test]
    fn colours_above_15_are_not_masked() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 200, &mem); // color = 200
        d.write(0x11, 5, &mem);
        d.write(0x12, 6, &mem);
        d.write(0x14, 0, &mem); // pixel
        assert_eq!(d.framebuffer[6 * SHORT_SIDE + 5], 200);

        d.write(0x16, 231, &mem); // cls to a cube colour
        assert!(d.framebuffer.iter().all(|&p| p == 231));
    }

    /// A sprite nibble is drawn as `bank * 16 + nibble`, so one 4bpp tile can
    /// wear sixteen different colour schemes.
    #[test]
    fn sprite_bank_offsets_the_nibble() {
        let mut mem = [0u8; 64];
        // One 8x8 tile at addr 0: top-left pixel is nibble 5, rest transparent.
        mem[0] = 0x50;
        let mut d = Devices::new();

        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0x15, 0, &mem); // blit raw at (0,0), bank 0
        assert_eq!(d.framebuffer[0], 5, "bank 0 must be the identity");

        d.write(0x1e, 3, &mem); // bank 3
        d.write(0x11, 8, &mem);
        d.write(0x12, 0, &mem);
        d.write(0x15, 0, &mem);
        assert_eq!(d.framebuffer[8], 0x35, "bank 3 -> 3*16 + 5");
    }

    /// Nibble 0 is a hole in every bank. If a bank switch made it opaque,
    /// sprites would gain a solid background at bank 1+.
    #[test]
    fn nibble_zero_stays_transparent_in_every_bank() {
        let mut mem = [0u8; 64];
        mem[0] = 0x50; // pixel (0,0) = 5, pixel (1,0) = 0
        let mut d = Devices::new();
        d.write(0x16, 9, &mem); // fill with colour 9
        d.write(0x1e, 7, &mem); // bank 7
        d.write(0x11, 0, &mem);
        d.write(0x12, 0, &mem);
        d.write(0x15, 0, &mem);
        assert_eq!(d.framebuffer[0], 0x75, "opaque nibble is banked");
        assert_eq!(d.framebuffer[1], 9, "nibble 0 left the background alone");
    }

    #[test]
    fn a_mode_switch_resizes_and_clears_the_framebuffer() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x16, 7, &mem); // dirty the square framebuffer
        assert_eq!(d.size(), (SHORT_SIDE, SHORT_SIDE));

        d.set_mode(VideoMode::Landscape320);
        assert_eq!(d.size(), (LONG_SIDE, SHORT_SIDE));
        assert_eq!(d.framebuffer.len(), LONG_SIDE * SHORT_SIDE);
        assert!(
            d.framebuffer.iter().all(|&p| p == 0),
            "stale pixels would be re-read at the new stride"
        );
    }

    /// Clipping must follow the *current* screen on each axis separately, not
    /// a compile-time constant. x=300 is off-screen on the square and the
    /// portrait screen, on-screen on the landscape one; y=300 the reverse.
    #[test]
    fn clipping_follows_the_active_mode_per_axis() {
        let mem = [0u8; 8];
        let pset = |d: &mut Devices, x: u16, y: u16| {
            d.write(0x13, 5, &mem);
            d.write(0x11, x, &mem);
            d.write(0x12, y, &mem);
            d.write(0x14, 0, &mem);
        };

        let mut d = Devices::new();
        pset(&mut d, 300, 10);
        pset(&mut d, 10, 300);
        assert!(
            d.framebuffer.iter().all(|&p| p == 0),
            "clipped on the square"
        );

        let mut d = Devices::with_mode(VideoMode::Landscape320);
        pset(&mut d, 300, 10);
        pset(&mut d, 10, 300);
        assert_eq!(
            d.framebuffer[10 * LONG_SIDE + 300],
            5,
            "x=300 drawn on landscape"
        );
        assert_eq!(
            d.framebuffer.iter().filter(|&&p| p == 5).count(),
            1,
            "y=300 clipped"
        );

        let mut d = Devices::with_mode(VideoMode::Portrait320);
        pset(&mut d, 300, 10);
        pset(&mut d, 10, 300);
        assert_eq!(
            d.framebuffer[300 * SHORT_SIDE + 10],
            5,
            "y=300 drawn on portrait"
        );
        assert_eq!(
            d.framebuffer.iter().filter(|&&p| p == 5).count(),
            1,
            "x=300 clipped"
        );
    }

    /// A rectangular screen's stride is its *width*. Getting that wrong draws a
    /// sheared picture rather than crashing, so pin the row stride directly.
    #[test]
    fn the_stride_is_the_width_on_a_rectangular_screen() {
        let mem = [0u8; 8];
        let mut d = Devices::with_mode(VideoMode::Landscape320);
        d.write(0x13, 9, &mem);
        d.write(0x11, 0, &mem);
        d.write(0x12, 1, &mem);
        d.write(0x14, 0, &mem);
        assert_eq!(d.framebuffer[LONG_SIDE], 9, "(0,1) is one full row in");
        assert_eq!(d.framebuffer[SHORT_SIDE], 0, "not one short side in");

        let rgba = d.framebuffer_rgba();
        assert_eq!(rgba.len(), LONG_SIDE * SHORT_SIDE * 4);
        let (r, g, b) = d.palette[9];
        assert_eq!(&rgba[LONG_SIDE * 4..LONG_SIDE * 4 + 3], &[r, g, b]);
    }

    #[test]
    fn framebuffer_rgba_uses_palette() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x16, 7, &mem); // cls to color 7 = (0xFF,0xF1,0xE8)
        let rgba = d.framebuffer_rgba();
        assert_eq!(&rgba[0..4], &[0xFF, 0xF1, 0xE8, 0xFF]);
        assert_eq!(rgba.len(), CLASSIC_PIXELS * 4);
    }

    #[test]
    fn trig_fp_cardinal_points() {
        // 0..256 = one turn; results are signed 8.8 fixed, exact at the axes.
        assert_eq!(trig_fp(0, false) as i16, 0); // sin 0
        assert_eq!(trig_fp(64, false) as i16, 256); // sin 90
        assert_eq!(trig_fp(128, false) as i16, 0); // sin 180
        assert_eq!(trig_fp(192, false) as i16, -256); // sin 270
        assert_eq!(trig_fp(0, true) as i16, 256); // cos 0
        assert_eq!(trig_fp(64, true) as i16, 0); // cos 90
        assert_eq!(trig_fp(128, true) as i16, -256); // cos 180
                                                     // Mid-angle magnitude is bounded and non-trivial.
        assert_eq!(trig_fp(32, false) as i16, 181); // sin 45 ~ 0.707*256
    }

    /// An out-of-range note argument emits nothing at all.
    ///
    /// Every channel `0..=255` is one a game may be holding a note on, so there
    /// is no value an invalid channel can be mapped onto without stealing
    /// someone else's — not 0 (truncation) and not 255 (clamping). Doing
    /// nothing is the only answer that cannot corrupt state.
    #[test]
    fn an_out_of_range_note_argument_emits_nothing() {
        let mut d = Devices::new();
        let mem = [0u8; 8];

        for (label, writes) in [
            ("channel", vec![(0x95u8, 60u16), (0x97, 0), (0x98, 256)]),
            ("note", vec![(0x95, 200), (0x97, 0), (0x98, 3)]),
            ("instrument", vec![(0x95, 60), (0x97, 256), (0x98, 3)]),
            (
                "velocity",
                vec![(0x94, 300), (0x95, 60), (0x97, 0), (0x98, 3)],
            ),
            ("play's instrument", vec![(0x95, 60), (0x96, 256)]),
            ("note_off's channel", vec![(0x99, 999)]),
        ] {
            d.sound.clear();
            d.sound_dropped = 0;
            d.write(0x94, 200, &mem); // a valid velocity, unless overwritten
            for (port, val) in writes {
                d.write(port, val, &mem);
            }
            assert!(
                d.sound.is_empty(),
                "an out-of-range {label} still emitted {:?}",
                d.sound
            );
            assert_eq!(
                d.sound_dropped, 1,
                "an out-of-range {label} was not counted"
            );
        }
    }

    /// ...and the valid extremes still work, so the check is a range and not a
    /// blanket refusal.
    #[test]
    fn the_ends_of_each_note_range_are_valid() {
        use kessel_audio::AudioEvent;
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x94, 255, &mem); // vel
        d.write(0x95, 127, &mem); // note
        d.write(0x97, 255, &mem); // inst
        d.write(0x98, 255, &mem); // chan -> commit
        assert_eq!(
            d.sound,
            [AudioEvent::NoteOn {
                chan: 255,
                inst: 255,
                note: 127,
                vel: 255,
            }]
        );
        assert_eq!(d.sound_dropped, 0);

        d.sound.clear();
        d.write(0x99, 0, &mem);
        assert_eq!(d.sound, [AudioEvent::NoteOff { chan: 0 }]);
    }

    #[test]
    fn hline_via_device_port() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 5, &mem); // scolor = 5
        d.write(0x12, 3, &mem); // sy = 3
        d.write(0x11, 10, &mem); // sx = 10 (x1)
        d.write(0x1d, 14, &mem); // x2 = 14 -> draw span 10..=14 at row 3
        assert_eq!(d.framebuffer[3 * SHORT_SIDE + 9], 0);
        assert_eq!(d.framebuffer[3 * SHORT_SIDE + 10], 5);
        assert_eq!(d.framebuffer[3 * SHORT_SIDE + 14], 5);
        assert_eq!(d.framebuffer[3 * SHORT_SIDE + 15], 0);
    }

    #[test]
    fn vline_via_device_port() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 5, &mem); // scolor = 5
        d.write(0x11, 3, &mem); // sx = 3
        d.write(0x12, 10, &mem); // sy = 10 (y1)
        d.write(0x1f, 14, &mem); // y2 = 14 -> draw column 3, rows 10..=14
        assert_eq!(d.framebuffer[9 * SHORT_SIDE + 3], 0);
        assert_eq!(d.framebuffer[10 * SHORT_SIDE + 3], 5);
        assert_eq!(d.framebuffer[14 * SHORT_SIDE + 3], 5);
        assert_eq!(d.framebuffer[15 * SHORT_SIDE + 3], 0);
    }

    /// The reason the endpoints are read signed. A tilted horizon lifts one end
    /// of the sky above row 0 as soon as the tilt is steep enough, and an
    /// unsigned reading turns that into y = 65516 and draws nothing — a sky that
    /// silently disappears at one corner.
    #[test]
    fn vline_clips_above_the_top_edge() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 9, &mem);
        d.write(0x11, 2, &mem); // column 2
        d.write(0x12, 0xFFEC, &mem); // y1 = -20 as u16
        d.write(0x1f, 30, &mem); // y2 = 30
        assert_eq!(d.framebuffer[2], 9, "top edge drawn");
        assert_eq!(d.framebuffer[30 * SHORT_SIDE + 2], 9, "bottom end drawn");
        assert_eq!(d.framebuffer[31 * SHORT_SIDE + 2], 0);
    }

    #[test]
    fn rect_via_device_port() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 4, &mem); // scolor = 4
        d.write(0xe0, 3, &mem); // h = 3
        d.write(0xe1, 5, &mem); // w = 5
        d.write(0x12, 10, &mem); // y = 10
        d.write(0xe2, 20, &mem); // x = 20 -> draw 20..=24 x 10..=12
        assert_eq!(d.framebuffer[10 * SHORT_SIDE + 19], 0, "left of the box");
        assert_eq!(d.framebuffer[10 * SHORT_SIDE + 20], 4);
        assert_eq!(d.framebuffer[10 * SHORT_SIDE + 24], 4);
        assert_eq!(
            d.framebuffer[10 * SHORT_SIDE + 25],
            0,
            "w is a size, not x2"
        );
        assert_eq!(d.framebuffer[12 * SHORT_SIDE + 24], 4, "last row");
        assert_eq!(
            d.framebuffer[13 * SHORT_SIDE + 20],
            0,
            "h is a size, not y2"
        );
    }

    /// A zero-sized box draws nothing — the same answer `rect_overlap` gives it.
    /// Treating 0 as "one pixel wide" would put a stray dot wherever a game
    /// drew a bar that had shrunk to empty, which is precisely when nothing
    /// should be there.
    #[test]
    fn rect_of_zero_size_draws_nothing() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 7, &mem);
        d.write(0xe0, 0, &mem); // h = 0
        d.write(0xe1, 9, &mem);
        d.write(0x12, 4, &mem);
        d.write(0xe2, 4, &mem);
        assert!(
            d.framebuffer.iter().all(|&p| p == 0),
            "h = 0 drew something"
        );

        d.write(0xe0, 9, &mem);
        d.write(0xe1, 0, &mem); // w = 0
        d.write(0xe2, 4, &mem);
        assert!(
            d.framebuffer.iter().all(|&p| p == 0),
            "w = 0 drew something"
        );
    }

    /// The reason both axes are read signed: a box scrolling off the top-left
    /// has a negative corner, and an unsigned reading turns that into x = 65526
    /// and draws nothing — the box vanishes instead of sliding off.
    #[test]
    fn rect_clips_a_negative_corner() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 6, &mem);
        d.write(0xe0, 12, &mem); // h = 12
        d.write(0xe1, 12, &mem); // w = 12
        d.write(0x12, 0xFFFA, &mem); // y = -6
        d.write(0xe2, 0xFFFA, &mem); // x = -6 -> only the 6x6 at the origin shows
        assert_eq!(d.framebuffer[0], 6, "the visible corner");
        assert_eq!(d.framebuffer[5 * SHORT_SIDE + 5], 6, "last visible pixel");
        assert_eq!(d.framebuffer[6 * SHORT_SIDE + 5], 0, "one row past");
        assert_eq!(d.framebuffer[5 * SHORT_SIDE + 6], 0, "one column past");
    }

    /// A box far wider than the screen clips instead of panicking on the
    /// framebuffer index, and does not walk rows that are not on screen.
    #[test]
    fn rect_larger_than_the_screen_clips() {
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 2, &mem);
        d.write(0xe0, 60000, &mem);
        d.write(0xe1, 60000, &mem);
        d.write(0x12, 0, &mem);
        d.write(0xe2, 0, &mem);
        assert!(
            d.framebuffer.iter().all(|&p| p == 2),
            "the screen is filled"
        );
    }

    #[test]
    fn hline_clips_negative_left_edge() {
        // x1 = -20 (0xFFEC) means "off the left edge": the span should still fill
        // 0..=30, not wrap to a huge positive x and draw nothing.
        let mut d = Devices::new();
        let mem = [0u8; 8];
        d.write(0x13, 9, &mem); // color 9
        d.write(0x12, 2, &mem); // row 2
        d.write(0x11, 0xFFEC, &mem); // x1 = -20 as u16
        d.write(0x1d, 30, &mem); // x2 = 30
        assert_eq!(d.framebuffer[2 * SHORT_SIDE + 0], 9, "left edge drawn");
        assert_eq!(d.framebuffer[2 * SHORT_SIDE + 30], 9, "right end drawn");
        assert_eq!(d.framebuffer[2 * SHORT_SIDE + 31], 0);
    }

    // ---- lighting ----

    /// Set the whole screen to palette index 7 (white in the base 16) so the
    /// light layer is the only thing the RGBA output can be reporting.
    fn white_screen() -> Devices {
        let mut d = Devices::new();
        d.write(0x16, 7, &[]); // cls(7)
        d
    }

    fn px(d: &Devices, x: usize, y: usize) -> [u8; 3] {
        let rgba = d.framebuffer_rgba();
        let i = (y * d.width() + x) * 4;
        [rgba[i], rgba[i + 1], rgba[i + 2]]
    }

    /// A ROM that never mentions light must present byte-for-byte what it always
    /// did, out of an *unallocated* layer — the feature costs an unlit game
    /// nothing, and this is the assertion that keeps it that way.
    #[test]
    fn an_unlit_rom_presents_through_the_palette_untouched() {
        let d = white_screen();
        assert!(!d.is_lit());
        assert!(d.light.is_empty(), "no layer allocated");
        assert_eq!(px(&d, 0, 0), [0xFF, 0xF1, 0xE8], "PICO-8 white");
    }

    /// `ambient` at LIGHT_UNIT is the identity, which is what makes the layer
    /// safe to switch on mid-game: turning lighting *on* must not be visible
    /// until a game actually dims or brightens something.
    #[test]
    fn ambient_at_one_unit_changes_nothing() {
        let mut d = white_screen();
        let neutral = px(&d, 0, 0);
        d.write(0x22, LIGHT_UNIT as u16, &[]);
        d.write(0x21, LIGHT_UNIT as u16, &[]);
        d.write(0x26, LIGHT_UNIT as u16, &[]); // commit
        assert!(d.is_lit());
        assert_eq!(px(&d, 0, 0), neutral);
    }

    #[test]
    fn ambient_dims_the_whole_screen() {
        let mut d = white_screen();
        ambient(&mut d, 8, 8, 16);
        let [r, g, b] = px(&d, 5, 90);
        assert_eq!(r, 0xFF / 8, "quarter-eighth of white");
        assert_eq!(g, 0xF1 / 8);
        assert_eq!(b, 0xE8 / 4, "the blue channel is lit twice as hard");
        assert_eq!(px(&d, 5, 90), px(&d, 120, 3), "a flood is uniform");
        // The indices themselves are untouched: lighting is presentation, and a
        // game's own `peek` at what it drew must still read what it drew.
        assert!(d.framebuffer.iter().all(|&p| p == 7));
    }

    fn ambient(d: &mut Devices, r: u16, g: u16, b: u16) {
        d.write(0x22, b, &[]);
        d.write(0x21, g, &[]);
        d.write(0x26, r, &[]);
    }

    fn light(d: &mut Devices, x: u16, y: u16, radius: u16, r: u16, g: u16, b: u16) {
        d.write(0x22, b, &[]);
        d.write(0x21, g, &[]);
        d.write(0x20, r, &[]);
        d.write(0x23, radius, &[]);
        d.write(0x24, y, &[]);
        d.write(0x25, x, &[]); // commits
    }

    /// The torch-in-a-dungeon shape: a dark flood, one light, and brightness
    /// that falls off with distance and is gone past the radius.
    #[test]
    fn a_light_falls_off_to_nothing_at_its_radius() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        light(&mut d, 64, 64, 30, 60, 60, 60);

        let centre = px(&d, 64, 64)[0];
        let mid = px(&d, 64 + 20, 64)[0];
        let rim = px(&d, 64 + 29, 64)[0];
        let outside = px(&d, 64 + 31, 64)[0];
        assert!(centre > mid && mid > rim, "{centre} > {mid} > {rim}");
        assert_eq!(outside, 0xFF / 16, "past the radius, only the ambient");
        assert!(rim > outside, "the rim is still inside the light");
        // Radially symmetric, not a box.
        assert_eq!(px(&d, 64, 64 + 20)[0], mid);
        assert_eq!(px(&d, 64 - 20, 64)[0], mid);
    }

    /// A light sits at a place in the *world*, like every other drawing op, or a
    /// torch on a dungeon wall slides off it the moment the player walks.
    #[test]
    fn a_light_moves_with_the_camera() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        d.write(0x17, 40, &[]); // camera x = 40
        d.write(0x18, 10, &[]); // camera y = 10
        light(&mut d, 60, 30, 12, 60, 60, 60);
        assert!(
            px(&d, 20, 20)[0] > px(&d, 60, 30)[0],
            "lit at screen (20,20)"
        );
    }

    /// Off-screen and giant lights are do-nothing / clip, the same rule as an
    /// off-screen `pset`. A `u16` radius squared is also the one place this
    /// device can overflow, so it is clamped rather than trusted.
    #[test]
    fn lights_clip_instead_of_panicking() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        light(&mut d, 5, 5, 20, 60, 60, 60); // straddles the top-left corner
        light(&mut d, 40000, 40000, 40, 60, 60, 60); // far off-screen
        light(&mut d, 64, 64, 0, 60, 60, 60); // zero radius draws nothing
        light(&mut d, 64, 64, u16::MAX, 60, 60, 60); // would overflow r*r
        assert!(px(&d, 0, 0)[0] > 0xFF / 16, "the corner light landed");
    }

    /// Additive, saturating, and per channel — which is what makes two torches
    /// overlap brighter and a red light beside a blue one read as magenta.
    #[test]
    fn lights_add_and_tint() {
        let mut d = white_screen();
        ambient(&mut d, 0, 0, 0);
        light(&mut d, 40, 64, 30, 64, 0, 0); // red
        light(&mut d, 80, 64, 30, 0, 0, 64); // blue
        let [r, g, b] = px(&d, 40, 64);
        assert!(r > 0 && g == 0 && b == 0, "pure red core: {r},{g},{b}");
        let [r, g, b] = px(&d, 60, 64); // where the two overlap
        assert!(
            r > 0 && b > 0 && g == 0,
            "magenta between them: {r},{g},{b}"
        );

        // Saturation: piling light on cannot wrap a channel back to black.
        for _ in 0..12 {
            light(&mut d, 40, 64, 30, 255, 255, 255);
        }
        assert_eq!(px(&d, 40, 64), [0xFF, 0xFF, 0xFF], "clamps at white");
    }

    /// Over neutral a light *brightens*, up to 4×. Without that headroom a
    /// coloured light could only ever fail to darken something.
    #[test]
    fn a_light_can_go_over_neutral() {
        let mut d = Devices::new();
        d.write(0x16, 1, &[]); // cls to the dark navy of the base 16
        let dark = px(&d, 0, 0);
        ambient(
            &mut d,
            LIGHT_UNIT as u16,
            LIGHT_UNIT as u16,
            LIGHT_UNIT as u16,
        );
        assert_eq!(px(&d, 0, 0), dark, "neutral is the identity");
        light(&mut d, 64, 64, 40, 192, 192, 192);
        assert!(
            px(&d, 64, 64)[2] > dark[2],
            "the core is brighter than unlit"
        );
    }

    /// Sources add, fills set: the HUD case. A box set to neutral is readable
    /// over any darkness, and a light dropped on it afterwards still adds.
    #[test]
    fn light_rect_sets_rather_than_adds() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 4, 40);
        d.write(0x22, LIGHT_UNIT as u16, &[]);
        d.write(0x21, LIGHT_UNIT as u16, &[]);
        d.write(0x20, LIGHT_UNIT as u16, &[]);
        d.write(0x27, 10, &[]); // h
        d.write(0x28, 40, &[]); // w
        d.write(0x24, 0, &[]); // y
        d.write(0x29, 0, &[]); // x, commits
        assert_eq!(px(&d, 0, 0), [0xFF, 0xF1, 0xE8], "the strip reads normally");
        assert_eq!(px(&d, 39, 9), [0xFF, 0xF1, 0xE8], "to its far corner");
        assert_eq!(px(&d, 40, 0), dark, "and stops there");
        assert_eq!(px(&d, 0, 10), dark);
        assert_eq!(px(&d, 4, 40), dark, "the rest of the screen is untouched");
    }

    /// Same clipping rules as `rect`, which it deliberately mirrors.
    #[test]
    fn light_rect_clips_and_ignores_a_zero_size() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 64, 64);
        fn fill(d: &mut Devices, x: u16, y: u16, w: u16, h: u16) {
            d.write(0x22, 255, &[]);
            d.write(0x21, 255, &[]);
            d.write(0x20, 255, &[]);
            d.write(0x27, h, &[]);
            d.write(0x28, w, &[]);
            d.write(0x24, y, &[]);
            d.write(0x29, x, &[]);
        }
        fill(&mut d, 64, 64, 0, 20); // zero width
        fill(&mut d, 64, 64, 20, 0); // zero height
        fill(&mut d, 0xFFF0, 0xFFF0, 8, 8); // wholly off the top-left
        assert_eq!(px(&d, 64, 64), dark, "nothing drew");
        fill(&mut d, 0xFFFC, 0, 8, 8); // straddling the left edge: x = -4
                                       // A fill of 255 is four units of light, so every channel clamps white.
        assert_eq!(px(&d, 3, 3), [0xFF, 0xFF, 0xFF], "the visible half landed");
        assert_eq!(px(&d, 4, 3), dark, "and no further");
    }

    fn shadow(d: &mut Devices, x: u16, y: u16, w: u16, h: u16) {
        d.write(0x2a, h, &[]);
        d.write(0x2b, w, &[]);
        d.write(0x24, y, &[]);
        d.write(0x2c, x, &[]); // commits
    }

    /// The point of the whole thing: a wall between the lamp and a pixel means
    /// that pixel does not get the light.
    #[test]
    fn a_wall_stops_the_light_behind_it() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 0, 0)[0];
        // A vertical wall down x = 64, and a lamp to its left.
        shadow(&mut d, 64, 0, 2, 128);
        light(&mut d, 40, 64, 60, 60, 60, 60);

        assert!(px(&d, 50, 64)[0] > dark, "in front of the wall is lit");
        assert!(px(&d, 64, 64)[0] > dark, "the wall's own face is lit");
        assert_eq!(px(&d, 70, 64)[0], dark, "just behind it is not");
        assert_eq!(px(&d, 90, 64)[0], dark, "and neither is further behind");
        // The shadow is a shadow, not a hemisphere: light still reaches around
        // the ends of a wall that does not span the screen.
        assert!(px(&d, 20, 64)[0] > dark, "the lamp's own side is untouched");
    }

    /// A pillar throws a wedge that widens with distance, and leaves the pixels
    /// beside it lit. A `continue`-on-solid implementation passes the test above
    /// and fails this one.
    #[test]
    fn a_pillar_throws_a_widening_wedge() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 0, 0)[0];
        shadow(&mut d, 62, 62, 4, 4); // a small block, dead centre
        light(&mut d, 20, 64, 100, 60, 60, 60); // lamp to its left

        assert_eq!(px(&d, 80, 64)[0], dark, "directly behind is shadowed");
        assert_eq!(px(&d, 110, 64)[0], dark, "still shadowed further out");
        assert!(px(&d, 80, 50)[0] > dark, "above the wedge is lit");
        assert!(px(&d, 80, 78)[0] > dark, "below the wedge is lit");
        assert!(px(&d, 50, 64)[0] > dark, "in front of the pillar is lit");
    }

    /// Occluders are cleared by the flood, not carried into the next frame — a
    /// game declares its walls between `ambient` and its lamps, and a wall that
    /// survived would double as the previous frame's wall in a scrolled world.
    #[test]
    fn the_flood_clears_the_occluders() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        shadow(&mut d, 64, 0, 2, 128);
        light(&mut d, 40, 64, 60, 60, 60, 60);
        let shadowed = px(&d, 90, 64)[0];

        ambient(&mut d, 4, 4, 4); // next frame, no wall declared
        light(&mut d, 40, 64, 60, 60, 60, 60);
        assert!(px(&d, 90, 64)[0] > shadowed, "the wall did not survive");
    }

    /// A ROM that declares nothing solid must not pay for the ray walk, and must
    /// light exactly as it did before shadows existed.
    #[test]
    fn no_occluders_means_the_plain_radial_path() {
        let mut a = white_screen();
        ambient(&mut a, 4, 4, 4);
        light(&mut a, 64, 64, 40, 60, 60, 60);

        let mut b = white_screen();
        ambient(&mut b, 4, 4, 4);
        shadow(&mut b, 200, 200, 0, 0); // zero size: declares nothing
        light(&mut b, 64, 64, 40, 60, 60, 60);
        assert_eq!(a.light, b.light);
    }

    /// A lamp whose centre is off-screen still casts correctly: the visibility
    /// walk is in light-relative offsets, so the clipped part of the box is not
    /// where the rays start.
    #[test]
    fn a_lamp_off_screen_still_casts() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 100, 100)[0];
        shadow(&mut d, 20, 0, 2, 128); // wall down x = 20
        light(&mut d, 0xFFF6, 64, 90, 60, 60, 60); // lamp at x = -10

        assert!(px(&d, 10, 64)[0] > dark, "between the lamp and the wall");
        assert_eq!(px(&d, 40, 64)[0], dark, "behind the wall");
    }

    /// A `u16` radius is a valid radius, and with an occluder in play the
    /// visibility walk must still size itself by the **screen**. Sizing it by
    /// the radius asks for megabytes per lamp per frame for a light that is
    /// almost entirely off-screen — bounded by the radius clamp, and still
    /// absurd. Caught in review.
    #[test]
    fn a_giant_shadowed_light_is_bounded_by_the_screen() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 0, 0)[0];
        shadow(&mut d, 64, 0, 2, 128); // a wall down the middle
        light(&mut d, 20, 64, u16::MAX, 60, 60, 60);

        // Still a light, and still a shadow — clipping the *domain* must not
        // clip the answer.
        assert!(px(&d, 40, 64)[0] > dark, "in front of the wall is lit");
        assert_eq!(px(&d, 90, 64)[0], dark, "behind it is not");
    }

    /// A lamp far off-screen with a shadow in play walks only the pixels it can
    /// actually reach — and gets the same answer as the equivalent on-screen
    /// geometry would.
    #[test]
    fn an_off_screen_lamp_walks_only_the_visible_box() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        let dark = px(&d, 0, 0)[0];
        shadow(&mut d, 60, 60, 8, 8);
        light(&mut d, 0xFF00, 64, 400, 60, 60, 60); // centre 256 px off the left

        assert!(px(&d, 30, 64)[0] > dark, "in front of the block is lit");
        assert_eq!(px(&d, 100, 64)[0], dark, "its shadow still reaches");
        assert!(px(&d, 100, 30)[0] > dark, "and only where the block is");
    }

    /// The layer is sized off the screen, so a mode switch has to drop it — the
    /// same reason the framebuffer is cleared there.
    #[test]
    fn a_mode_switch_drops_the_light_layer() {
        let mut d = white_screen();
        ambient(&mut d, 4, 4, 4);
        assert!(d.is_lit());
        d.set_mode(VideoMode::Landscape320);
        assert!(!d.is_lit());
        assert!(d.light.is_empty());
        // And it comes back at the new size, not the old one.
        ambient(&mut d, 4, 4, 4);
        assert_eq!(d.light.len(), LONG_SIDE * SHORT_SIDE * 3);
    }
}
