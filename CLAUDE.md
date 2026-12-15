# Kessel - Developer Guide

## Overview

A tiny fantasy console, shipped three ways from one VM:

- `kessel mcp` — an **MCP stdio server** serving the `vm_*` tools, so any
  MCP-capable agent can drive the write → assemble → run → observe → debug loop.
- `kessel run <file>` — a **window** (winit + softbuffer) for a human to play
  the result.
- **The Android app** (`android/`) — a plain-Kotlin player for the games bundled
  in `games/`, over the same VM compiled to a `.so`.

- **Rust**: workspace in `crates/`, seven members — `vm` (`kessel-vm`),
  `audio` (`kessel-audio`), `3d` (`kessel-3d`), `cli` (`kessel`), `ffi`
  (`kessel-ffi`), `uf2` (`kessel-uf2`) and `xa` (`kessel-xa`). `firmware/` is
  a separate workspace: it only builds for the RP2350
- **Platforms**: macOS, Windows, Linux, Android. `kessel mcp` is headless-safe.

## Architecture

```
Agent (Claude Code, codex, …)
  │  MCP over stdio (line-delimited JSON-RPC 2.0)
  ▼
kessel mcp ── crates/cli/src/mcp/ ── VmToolSet ──┐
                                                 ├─► VmConsole (crates/vm)
kessel run  ── crates/cli/src/play.rs ── VmPlayer ┤      │
                  winit window, 60 Hz tick        │      ▼
                  softbuffer CPU blit             │  indexed framebuffer
                                                  │  + sound event log
Android app ── android/ (Kotlin/Compose)          │
  └─ JNI ── crates/ffi ── C ABI ── VmPlayer ──────┘
             60 Hz game thread, direct ByteBuffer
```

### Video: three screens, one colour model

The console has three screens — `Square240` (240×240, the default),
`Portrait320` (240 wide × 320 tall) and `Landscape320` (320 × 240) — and **only
the size differs**. All are an 8-bit palette-index framebuffer over one
256-entry palette, with the same ports and the same 4bpp sprite sheet. A mode
that also changed the colour model would fork the blitter, the PNG encoder, and
every host's upload path for nothing. (A fourth screen, `Kessel3D`, *does* change it —
for a reason, and at the cost of one branch; see *Kessel3D* below.)

The short side is 240 on every screen, so a sprite, a glyph and a swipe are the
same fraction of the picture whichever a game picks. There is no 128×128 screen
any more: effects were unreadable at that size and a phone showed it as a small
square with a lot of bezel. `Extended240` is still accepted as a spelling of
`Square240` so the corpus written against it keeps compiling until it is moved
over.

A ROM picks its screen with `screen { mode = Landscape320 }`, parsed like
`controls` and carried as ROM metadata rather than in the ROM bytes. The mode is
fixed when the ROM loads: `Vm::load_rom` takes it, because the reset vector
draws and must draw at the size the game asked for.

The screen is a `(width, height)` pair everywhere — `Devices::size`,
`VmConsole::screen_size`, `kessel_player_screen_width/height`, the attach
protocol's HELLO and TICK frames — never one number. The stride of the
framebuffer is the **width**, and every host's blit scales both axes by the
*same* integer, so a 320×240 game letterboxes on the axis the window has spare
rather than stretching to the window's shape. Both are the plausible-but-wrong
picture class of bug, which is why `blit` / `window_to_console` in `play.rs`
and `destRect` / `consoleTouch` in `Blit.kt` each have a rectangular test case.

Three things follow, and none of them should be re-litigated:

- **Sprites stay 4bpp.** Nibble `n` under bank `b` (screen port `0x1e`) draws as
  `b*16 + n`, so bank 0 is the identity and every existing sprite keeps its
  colours. Going 8bpp would have doubled the sheet and broken the
  one-char-per-pixel sprite syntax across the whole corpus — for reach that
  banks already provide.
- **Nibble 0 is transparent in every bank.** Otherwise a bank switch would give
  sprites a solid background.
- **The palette commits on the *index* write** (`0x01`), not blue. That is the
  order a stack machine yields for free: `pal(i,r,g,b)` pushes `i` first, so `b`
  pops first and `i` last.

### Kessel3D: the one screen with another colour model

`screen { mode = Kessel3D }` is a fourth screen, and the one exception to *only
the size differs*: it is tang-verilog's 3D GPU (`docs/SPECIFICATION_3D.md`
there) — 320×240 **RGB565**, drawn in triangles. A lit, fogged, Gouraud-shaded
triangle has no palette index to be, and the GPU it models has no 8-bit
surface; the exception is the hardware's, not a convenience. It costs what the
rule said it would cost and no more, because every host already reads pixels
through `framebuffer_rgba_into` — the fork is one branch there, and none in a
host. `docs/VM_3D.md` is the reference; `games/gates.lua` the worked example,
and `games/demo3d.lua` tang-verilog's own 3D demo rebuilt on it.

The split follows the PS1's, and the board's:

- **`kessel-3d`'s `gte`** is the host half — transform, light, fog, clip,
  project — and turns meshes into the GPU's command words. On a board it runs
  on the RP2350 beside the VM, and only screen-space triangles cross HSTX.
- **`kessel-3d`'s `raster`** is the GPU half in software: it *executes those
  words*. The picture always comes from running them, never from the engine's
  own idea of what it drew, so the PC shows what the board would.

**Where this is going** (`docs/accelerator_design.md`, agreed 2026-12-10):
there is more than one GPU now, so the console stops speaking one GPU's words.
The engine calls an `Accelerator` trait (`kessel-3d`'s `accel`, step 1 of the
design's §8, done); a **backend** per GPU owns that GPU's words, memory map,
formats, limits and software model. One backend exists, `Tang`, writing the
words `gte` used to write; what still leaks past the trait (texture memory as a
sheet reader, the CLUT's transparent entries, the software model run by
`scene3d`) is step 2. Do not add new GPU knowledge to `gte`, `scene3d` or the
VM. Put it in a backend.

Decisions that should not be re-litigated:

- **A GPU's rasterizer is a port of that GPU's reference model, and stays
  one — in its backend, not in the engine.** For tang-verilog the rule is
  `raster.py` and `gpu_model.py` — they produce the RTL's CRC bit for bit —
  and `crates/3d/tests/parity.rs` pins a scene to the CRC the model computed
  from the same words. Every odd-looking integer step (the 17-bit reciprocal
  mantissa, the wrapping 32-bit accumulators, the top-left rule) mirrors one of
  theirs. A cleaner version is a picture a pixel off the board's. Today that
  port is `crates/3d/src/raster.rs`; it moves to the tang backend crate
  unchanged, and from there to the GPU's own repository, where the
  specification, the model and the port change together. Keeping it a port is
  then the backend's contract rather than the console's upkeep.
- **Integers only, `no_std`, no dependencies.** A float pipeline rounds
  differently on the PC and the RP2350, and a scene that drifts by a pixel
  between the agent's machine and the board is exactly the plausibly-wrong
  picture this project exists to catch. The sine table is built at compile
  time from integer Taylor terms for the same reason — not by `f64::sin` in a
  build script. `cargo build -p kessel-3d --target thumbv8m.main-none-eabihf`
  is the check.
- **The 2D API is an overlay**, drawn by the ordinary 2D rasterizer into the
  index framebuffer and laid over the finished scene: "3D under, 2D over",
  whatever order the calls came in. `cls` sets the scene's clear colour; the 2D
  lighting ops do nothing (a 3D scene lights itself).
  *How* it gets over the scene is not part of the decision. Today it is sent as
  `FILL_RECT` runs. It becomes **primitives, N64-style**: every 2D call — on
  every screen, not only over Kessel3D — is a fill or texture rectangle in the
  frame's scene, after its triangles (`docs/accelerator_design.md` §4). The
  VM's index rasterizer stays as the reference a backend's 2D is tested
  against.
- **Transparency is the console's to state** — keyed (palette entries: a
  sprite's nibble 0), and masked (a bit per pixel) once a feature needs it. A
  backend converts to whatever one mechanism its GPU has. Do not bend a
  console-side layer to a device's form (giving up a palette entry, reserving
  a colour) to save the backend a conversion.
- **A texture is a sprite** whose sides are powers of two. A multi-tile sprite
  is stored row-major, which *is* the GPU's 4bpp block order, so its tiles
  upload unchanged. The palette is the CLUT with entries `16k` forced to
  `0x0000`, the GPU's transparent texel — which keeps *nibble 0 is transparent
  in every bank*. A real black elsewhere is nudged to `0x0020` so it stays a
  texel rather than a hole.
- **Uploads are deltas, and the cache is derived state.** A texture gets an
  SDRAM slot on first use and is re-sent only when its tiles change. Pixels never
  depend on where a texture went, so a snapshot needs nothing special; a host
  whose real GPU lost its memory calls `invalidate_gpu_textures`.
  `kessel shot --words` invalidates before the last frame so a dump stands alone.
- **Angles are 16-bit** (65536 a turn), not `sin()`'s 0..255: a 256-step turn
  is a visible jump when a camera pans slowly.
- **The GPU's limits are reported, not hidden**: the engine stops at 4,096
  triangles a scene, the rasterizer drops a tile's past 1,024, and both land in
  the observation's `scene3d` record beside the word count.
- **Textured faces fog toward black.** The GPU's modulate multiplies; it cannot
  add a fog colour. Untextured faces fade toward it. Same as a PS1.

### Light is a layer, not a blend

Lighting is **one r/g/b light level per pixel, resolved on the way to RGBA** —
`framebuffer_rgba_into` and nowhere else. `64` is neutral, `0` black, `255` 4×.
Four ops: `ambient` floods the layer, `light` adds a radial source, `light_rect`
sets a box, `shadow_rect` marks a box solid to light. See `docs/VM_GRAPHICS.md`;
`games/rogue.lua` and `games/sokoban.lua` are the corpus's worked examples, at
two different depths of darkness, and `games/dnb.lua` is the layer used as UI
chrome rather than as a world.

It is deliberately **not** per-sprite alpha, and that is the whole reason it is
cheap. Blending would have to happen in *index* space, where there is no answer:
the mix of index 3 and index 12 is whatever the palette says, so every game would
carry its own mixing table and the blitter, the tilemap and the scaler would each
fork to consult it. Resolving in RGB after the indices are gone works with any
palette a game invents, costs the blitter nothing, and reaches all three hosts
through the one function they already share.

Five things follow, and none should be re-litigated:

- **The framebuffer stays 8-bit indices.** A game's `peek` at what it drew reads
  what it drew, snapshots stay byte-identical, and `pal` still recolours the
  screen without a redraw. Lighting is presentation.
- **Sources add, fills set.** A `light` is a lamp: additive and saturating, which
  is what makes two torches overlap brighter and a red lamp beside a blue one
  read as magenta. `ambient` and `light_rect` overwrite, exactly as `cls` and
  `rect` overwrite pixels. `light_rect` exists for the HUD — a score at ambient 6
  is white times `6/64`, and no arrangement of round lights makes a strip of text
  readable without bleeding into the room behind it.
- **Neutral is 64, not 255.** Above it a light *brightens*, up to 4×, which is
  the only reason a coloured light can tint what it touches rather than merely
  fail to darken it. A dungeon spends its whole life in `0..64` and 64 steps of
  darkness is more than the 16-shade ramps this era shipped.
- **Nothing is allocated until a ROM lights something.** `Devices::is_lit` is
  false by default and `framebuffer_rgba_into` takes exactly the path it always
  did. `set_mode` drops the layer, because it is sized off `dim` and a stale one
  reads at the new stride.
- **Obstacles are boxes, cleared by the flood.** A frame reads flood → walls →
  lamps, and `ambient` clears the occluders with the light because they belong to
  one frame: a wall left over is in the wrong place the moment the world scrolls.
  A solid pixel is *lit*; what is behind it is not — otherwise the wall facing a
  torch is the one thing the torch cannot show you. Opacity taken from the art
  instead would mean deciding which palette indices are solid, which no palette
  can answer for every game.
- **Shadows propagate, they do not ray-cast.** A pixel is lit when the one pixel
  nearer the lamp is lit and not solid — one Bresenham step back, reusing the
  answer a neighbour already computed. Walking a whole ray per pixel is the
  obvious version and is `O(r³)`: a radius-64 lamp would be eight hundred
  thousand steps per lamp per frame. This is `O(r²)`, the same order as drawing
  the light at all. A ROM that declares nothing solid skips the walk entirely.
- **The layer is part of the frame's identity.** `framebuffer_hash` folds it in
  and `changed_bbox` counts a pixel changed when its *light* moved. A torch
  drifting over a static dungeon redraws nothing, and an observation blind to
  that reports "framebuffer unchanged" over a visibly animating game — the one
  thing the record exists not to do.

`dim` is runtime state on `Devices`, not a constant. Anything that sizes a
buffer must read it **after** the ROM loads — `kessel_player_screen_width(p)` /
`_height(p)`, `KesselVm.screenWidth()` / `screenHeight()`. Reading it earlier
silently yields 240×240 and tears a 320×240 game across the buffer.

### Input: one struct, three surfaces

A frame's input is **one `device::Input`** — buttons, an analog stick, four
touch points — not three arguments. They are one thing: the state of the
player's hands at a frame boundary, and a snapshot that replayed the buttons but
not the stick would be a *plausibly* wrong replay, which is the failure mode this
machine exists to avoid. `From<u8>` keeps the common case honest, so a digital
game is still `run_frame(BTN_A)` at every layer.

Three things follow:

- **The stick is signed 8.8 fixed** (`±STICK_FULL`), the same shape the trig
  device returns, and `stick_x`/`stick_y` type as `Ty::Int` in luax for the same
  reason `sin`/`cos` do. Without that a full-left deflection compares as 65280
  and every stick-steered game steers one way only.
- **Touch coordinates are console pixels.** Each host undoes its own letterbox
  and upscale before the VM sees them — `window_to_console` in `play.rs`,
  `consoleTouch` in `Blit.kt`, both the exact inverse of that host's blit and
  both tested beside it. A game never learns the window size.
- **A touch slot is a finger's identity.** Press/release edges are computed per
  slot, so a host that renumbers its fingers between frames reports a release and
  a press that never happened. Reading a slot that does not exist gives an empty
  one rather than wrapping onto a real finger — the same do-nothing rule as an
  off-screen `pset` and an out-of-range note argument.

  This is why Android keys slots off `PointerId` (`TouchTracker`) rather than
  position-in-list. Compacting the list is the obvious implementation and it is
  wrong in a way nothing crashes on: lift the first of two fingers and the
  second slides into slot 0, so the VM sees one finger teleport and another
  release. A finger that wanders into the letterbox keeps its slot and reports
  *up*, for the same reason — the alternative hands its slot to someone else.

**Gestures are recognized in the device layer, never in a host.** `swipe`,
`touch_dx/dy` and `touch_frames` are computed in `begin_frame` from touch state
the console already owns, which is what makes one recorded frame mean the same
thing on every host and under replay. It also means the mouse, a finger and an
agent's scripted `touch:` argument all produce gestures for free.

Four decisions there, taken against how iOS and Android do it (`docs/VM_CONTROLS.md`
has the full comparison) and not worth re-litigating:

- **A swipe fires mid-gesture**, the frame the threshold is crossed — iOS's
  `UISwipeGestureRecognizer` timing, not Android's `onFling`, which waits for the
  lift so it can compute velocity. A console wants the board to move *as* you
  swipe.
- **One press is one swipe.** Otherwise a finger held past the threshold
  re-reports the same direction every frame.
- **The device exposes the signed delta, not the origin.** A game already has the
  current position, so a delta gives the origin back for free (`x - dx`) *and*
  avoids the trap; exposing the origin would leave every swipe game subtracting
  two `u16`s and wrapping on a leftward drag. `touch_dx`/`touch_dy` therefore
  type as `Ty::Int`, same as the stick.
- **The threshold is `dim / 8`**, screen-relative, so the gesture is the same
  *physical* size on both screens. Velocity is deliberately not a built-in gate —
  `touch_frames` makes it computable, and a fling threshold is per-game feel.

**The four direction bits are whatever the ROM says they are.** Labelling
`left`/`right`/`up`/`down` in `controls` declares them plain keys and a host
draws a button row (`games/popn.lua`); `dpad = true` alongside a label is a
diagnostic, because the two are claims about the same four bits that mean
opposite things. `Controls::dir_layout()` is the single resolved answer, carried
in the JSON as `dir_layout` — three hosts re-deriving the rule is three chances
to disagree about one ROM.

This is deliberately **not** a wider gamepad. Eight bits is eight labelled keys,
which covers the layouts this console is for; widening `gamepad` to `u16` would
touch the attach protocol, the C ABI, every host's plumbing and every
`buttons_from_names` caller to buy one more key.

### Observation: places and numbers

An agent has no eyes for *play* and no hands, so both of its senses are things
the game hands over on purpose. `entity(x, y, tag)` reports a thing with a
**place**; `signal(name, value)` reports a **number** that moves over time. Both
are authored, never inferred — which is what lets one game expose its internals
for an experiment while another stays quiet, and what keeps the harness from
guessing at something the ROM already knows.

The split is load-bearing. Packing a scalar pair into coordinates
(`entity(score, lives, 30)`, which is how `games/shooter.lua` did it) reads back
as `tag 30: 0,2` and nothing downstream can name either half — so every reading
of it was done by a human with the source open, which is the exact failure the
whole observation surface exists to remove.

Three decisions there, and none should be re-litigated:

- **A signal's name is resolved at the call site**, not bound as a global
  constant the way a sprite or an `sfx` id is. This is the one place the
  *one name means one thing* rule is deliberately set aside, because signals are
  unlike every other named thing here: a sprite is named after an *asset*, a
  signal after the *variable it mirrors*. `signal score` beside `local score` is
  what every use looks like, and a global binding would have compiled
  `score = score + 10` into arithmetic on an id — silently and wrongly. The
  alternative was making every game invent a second word for one thing. luax
  already resolves a name contextually in the sound blocks (`sfx { inst = blip }`).
- **Signedness is declared** (`signal hp: int`), not guessed. Unsigned turns
  every velocity into 65533; signed wraps a score at 32767. Only the author
  knows which this is, and luax spells it `: int` everywhere else already.
- **An event is a tag reported on the one frame it happens**, and absent
  otherwise. That is what makes its *spacing* readable as a rhythm — a tag
  reported every frame can be counted but never timed. `playtest.rs` classifies
  the two apart by whether the appearances are isolated, and reading a
  persistent tag as an event produced a confident report of a "1-frame
  metronome" before it did.

A run's *state* is a number about the run, not a place: reporting it as
`entity(px, py, state + 1)` made a game over arrive as a different **tag**, so
the set of things being reported changed shape when the player died and every
table in the report grew a hole. See `docs/GAMEPLAY_METRICS.md`.

The load-bearing rule: **`kessel-vm` is host-free.** It does no I/O beyond the
files under its working directory, synthesizes no audio, and touches no GPU.
Drawing is a software rasterizer into an indexed framebuffer; sound is an event
log. Every backend (a window, an audio device, a future GPU upscaler) lives in
`crates/cli` or further out. This is what keeps the machine deterministic and
snapshotable — which is the entire point of the agent loop, since
`vm_snapshot`/`vm_restore` and frame-exact replay depend on it.

Corollary: if you are tempted to put wgpu, cpal, or any device backend into
`crates/vm`, don't. Put it in the player.

### Static grids: `data`, one alphabet

`data NAME { rows }` is a rectangular block of bytes in ROM, written one
character per cell in the **same alphabet a `sprite` uses** (`.` = 0, `0-9a-f` =
0..15). `NAME` is the address of the first byte and a game reads a cell with
`peek(NAME + y*w + x)` — no new builtin, no runtime cost.

It exists because a game had no way to ship a **fixed grid** a person could read.
`sokoban`'s levels were `mset` calls, which cannot be checked against the thing
they were transcribed from, and that is the only check that matters for level
data.

Four things follow, and none should be re-litigated:

- **One grid-literal alphabet, not two.** A block that spelled walls `#` would
  read better for exactly one kind of game and would need a per-block legend to
  mean anything, which is a second feature. The game names its own digits.
- **The size comes from the body**, like a sprite's — which is also why there is
  no `(w, h)` header. The lexer raw-captures a body by looking exactly three
  tokens back for the keyword; a header would put a variable number of tokens
  in between and that trigger would have to start parsing to find the brace.
- **Rows are not padded.** A single 8×8 sprite forgives a short row; this does
  not, because a short row here does not shrink one row, it shifts every cell
  after it and silently changes the whole grid.
- **A name still means one thing.** `data` joins sprites and the sound kinds in
  the one namespace and reports the same conflict.

### Several files: `#include`, not `require`

A game spans files through `#include "lib/motion.lua"` — PICO-8's spelling,
chosen over Lua's `require` because `require` returns a module *value* and this
machine has no runtime values for one to be. A model writing
`local M = require("util")` and then `M.foo()` would be betrayed by borrowing the
familiar word, so `require` is a diagnostic pointing at `#include` in all three
positions it can appear.

Four things follow, and none should be re-litigated:

- **It resolves to declarations, not text.** `Compiler::compile` already walks
  `&[Decl]` in passes, so the include pass splices `Vec<Decl>` at the directive
  and no later pass knows the feature exists. A textual splice before the lexer
  would wreck every line number.
- **Provenance is a line map, not a field on every node.** An included file's
  tokens shift into a range of their own and `LineMap` translates back at the
  end, so a diagnostic from *any* pass — including the compiler, which sees one
  merged program — names its file. Carrying a file on every `Decl`, `Stmt` and
  `Expr` would put provenance in a thousand places to read it in one.
- **Resolution belongs to the host.** `kessel run` has a directory, Android has
  an `AssetManager`, `kessel-vm` has neither; `SourceResolver` is the seam.
  `VmConsole` resolves through `get_source`, so an include inherits
  `resolve_in_root` and cannot escape the working directory. A host with no
  filesystem pushes each file over (`kessel_player_write_source`) rather than
  handing back a callback — no function pointers across the C ABI, no JNI upcall
  on the load path.
- **Include-once, keyed on the path as written.** Without it a diamond include
  reports its own declarations as duplicates. Depth-first at the directive, first
  encounter wins — which also fixes sprite ids, so include order is part of the
  ROM's identity.

`screen` and `controls` are rejected inside an include: they are the ROM's own
identity, and a shared library that quietly moved a game to a 240×240 screen
would be a long afternoon. And `write_source` invalidates **every** cached ROM,
not just its own path — editing `util.lua` changes what `game.lua` compiles to,
and the alternative is `vm_load_rom` silently running the previous build.

Shared sources live in `games/lib/`, and a game too big for one file gets its own
directory — `games/outrun/car.lua`. Both are included by the path as written.
Neither is a game: the Android library screen lists what sits at the *top* of
`games/`, and a directory has no extension to match. `games/swarm.lua` is the
worked example for `lib/`, `games/outrun.lua` for a split game.

The split matters most for art. A 48×32 sprite in four poses is 128 rows of
pixels; a game's logic and its pixels in one file means neither can be read.

### `crates/vm` — `kessel-vm`

| File | Purpose |
|------|---------|
| `src/lib.rs` | The crate root: which modules build without `std` (the machine) and which need it. |
| `src/console.rs` | `VmConsole` — the machine plus the authoring workspace (sources, ROMs, snapshots) and the `Observation` record. Disk-backed when a root is set. |
| `src/prelude.rs` | `alloc`'s `Vec`, `String`, `format!`…, so the machine's modules read the same with and without `std`. |
| `src/audio.rs` | Offline render: run the game, render its sound, and report what happened in numbers — the agent has no ears. |
| `src/isa.rs` | The 34-opcode instruction set. |
| `src/vm.rs` | The stack machine: memory, stacks, fetch/execute, frame runner. |
| `src/device.rs` | Varvara-lite device layer — screen, gamepad, rng, storage, debug (`entity` places and `signal` numbers), console, sound (recorded only). |
| `src/assembler.rs` | Two-pass textual assembler → ROM + diagnostics. |
| `src/luax.rs` | The statically-typed Lua-ish front-end that compiles to assembly. |
| `src/png.rs` | Dependency-free PNG + base64 for framebuffer output. |
| `src/player.rs` | `VmPlayer` — a standalone handle for human play (load, tick, framebuffer_rgba). |
| `src/playtest.rs` | Differential play: run one state several ways and report the difference — the agent has no hands, so a playtest returns numbers rather than a screenshot. |
| `src/tool.rs` | The crate's own tool surface: `VmTool`, `ToolResult`, `ImageContent`, `VmToolError`. Deliberately not borrowed from any host framework. |
| `src/tools.rs` | The `vm_*` tools and `VmToolSet` (name-dispatch over the set). |

### `crates/cli` — `kessel`

| File | Purpose |
|------|---------|
| `src/main.rs` | Subcommand dispatch (`mcp`, `play`, help/version) and where the workspace starts. |
| `src/mcp/mod.rs` | The stdio read → dispatch → write loop. |
| `src/mcp/server.rs` | Method dispatch: `initialize`, `tools/list`, `tools/call`, `ping`. Pure function of request + VM state, so it tests without a process. |
| `src/mcp/wire.rs` | MCP / JSON-RPC wire types, including the `image` content block. |
| `src/render_audio.rs` | `kessel render-audio` — headless WAV render plus the report. No window, no audio device, so it works under `--no-default-features` and over ssh. |
| `src/shot.rs` | `kessel shot` — headless PNG of one frame, the visual counterpart. Same headless rule, and the only way to see the *plausible-but-wrong picture* class of bug without a screen. |
| `src/audio.rs` | The cpal output stream for `kessel run`, and the lock-free queue the game thread feeds it. `render_block` is the callback body, factored out so it is testable without a sound card. |
| `src/play.rs` | winit window, 60 Hz tick, key→gamepad mapping, and `blit` (nearest-neighbour upscale to a `0RGB` CPU surface). `Source` picks local vs. attached. |
| `src/attach/session.rs` | Session files in the cache dir: publish, list, discover. Directory is a parameter, never read from env inside logic — the tests run in parallel. |
| `src/attach/protocol.rs` | The binary HELLO/TICK framing between `mcp` and an attached `play`. A TICK request carries the whole `Input`; each TICK response carries its own `dim`. |
| `src/attach/server.rs` | Loopback listener inside `kessel mcp`; each TICK locks the shared console. |
| `src/attach/client.rs` | `AttachClient` — background tick thread, latest-frame slot. |

### `crates/audio` — `kessel-audio`

The synth. Host-free in the same sense as `kessel-vm` — it opens no audio
device, spawns no thread, does no I/O, and **depends on nothing**, the VM
included. cpal, `AudioTrack`, and `AVAudioSourceNode` live in the hosts.

The zero-dependency rule is what makes the crate reusable as a standalone
instrument: a synth app links `Synth` without carrying a stack machine, an
assembler, and a sprite blitter. When the event type has to be shared,
`kessel-vm` depends on *this* crate, never the reverse.

`docs/SYNTH.md` is the full architecture; issue #64 tracks what is built.
Complete against `docs/SYNTH.md` and issue #64: voices, filter, pan, drive,
master limiter, the shared chorus and reverb, the bank, `sfx`, `music`, the
note-level API (`play` / `note_on` / `note_off`), the offline render
(`vm_render_audio`, `kessel render-audio`), and sound on both hosts —
`kessel run` through cpal and Android through `AudioTrack`.

**No audio when attached**: `kessel attach` drives the agent's console, and
those events belong to that process. No bitcrusher, FM, wavetables, delay, EQ,
compressor **or LFO** — see the end of `docs/SYNTH.md` for what was left out and
why. Nothing modulates a voice after it starts: `pitch_env` covers the one-shot
sweep, and a sweep the player drives is a choice between patches declared up
front and retriggered on a channel. Both docs showed an `lfo_target` the parser
had always rejected; `crates/audio/tests/docs.rs` is why they cannot again.

| File | Purpose |
|------|---------|
| `src/lib.rs` | `Synth` — the voice pool, event handling, and voice stealing. `SynthStats` counts what a render did, since "nothing played" is hard to hear. |
| `src/event.rs` | `AudioEvent` — the wire between a frame clock and a sample clock. Plain `Copy` data, because it crosses a lock-free queue, the observation record, and the C ABI. |
| `src/patch.rs` | `Patch` (authored: `u8`/`u16`, the VM's byte world) and `VoiceParams` (compiled: float rates at a known sample rate). The conversion happens at load time, never in `render`. |
| `src/voice.rs` | One voice: oscillator, ADSR, pitch envelope, seeded xorshift noise, filter, drive, pan. |
| `src/bank.rs` | `SoundBank`, the `instrument`/`sfx` grammar, and the field setters both front-ends call. |
| `src/engine.rs` | `AudioEngine` — bank + a timestamped queue over `Synth`. Splits each render block at pending event times. |
| `src/filter.rs` | 2-pole biquad LPF/HPF and the byte→Hz mapping. Games write `cutoff = 160`, never a frequency. |
| `src/master.rs` | `soft_clip` (a per-voice *distortion*, 6.8% down at 0.5 — not a safety net) and the master `Limiter`. |
| `src/fx.rs` | The two shared send effects: a Freeverb-shaped `Reverb` (4 combs → 2 all-passes) and a `Chorus` (one modulated delay, the two sides a quarter cycle apart). |
| `src/sequencer.rs` | The music player. Decides which notes fall due and when the next row is; `AudioEngine` splits its render there and starts them. |
| `src/wav.rs` | Dependency-free 16-bit PCM WAV, for offline render and previews. |
| `examples/preview.rs` | Renders the waveforms and a kick/snare/laser/coin to WAV. The tests check frequency and lifetime; only an ear checks whether a kick sounds like one. |

`Synth::render` runs on an audio callback thread: **no allocation, no locks, no
syscalls, no panics**. `set_instruments` is the only call in the crate that
allocates, and it is load-time. `tests/realtime.rs` enforces this with a
counting global allocator; it lives in an integration test so the allocator
applies to its own binary, and its counter is thread-*local* because the harness
runs tests concurrently and a shared counter charges one test's allocations to
another.

Three details that look like oversights and are not: a voice does **not** reset
its noise RNG on `start` (restarting it makes repeated hits identical, which is
the machine-gun artifact); a patch that sustains at zero goes idle when its
decay finishes rather than waiting for a release that a fire-and-forget note
never sends; and the master applies **no** soft clip, because a saturator on the
master bus colours every quiet mix to catch peaks the limiter already caught.

**The sequencer runs on the audio clock; sound effects run on the game's.** A
row falls due after so many *samples*, so a dropped frame drops a frame instead
of stuttering the music — while `sfx()` is the game's own timing and stays
frame-timestamped. That split is the reason `AudioEngine::render` splits its
block at *both* the next queued event and the next row.

Music notes are allocated at `Priority::Music`, below sound effects, so an
explosion can take a voice from the bassline rather than the other way round.
`music_stop()` releases every music-priority voice and leaves effects alone.

**The device's sound log is `Vec<AudioEvent>`**, not a narrower type of its own.
The note ports need every field of a `Play`, and a second vocabulary for the
same thing meant three places converting between them — the observation, the
tools, and the player. One description (`audio::event_json`) now serves the
observation record and `vm_run_frames`, so an agent cannot see two spellings of
one frame.

**A name means one thing.** Sprites, instruments, effects and tracks bind their
names into one namespace and `gen_expr` resolves sprites first — so a game with
both `sprite coin` and `sfx coin` compiled `sfx(coin)` to the *sprite's* id and
triggered nothing. It assembled, ran, and was silent. `games/platform.lua`
shipped that way until `games_audio.rs` counted it. Declaring a name twice
across kinds is now a diagnostic, phrased by `bank::name_conflict` so both
front-ends say the same thing.

**An out-of-range note argument emits nothing**, and is counted in
`Devices::sound_dropped`. Truncating puts `note_on(256, …)` on channel 0 and
clamping puts it on 255 — and since every channel `0..=255` is one a game may
be holding a note on, *both* steal someone else's note. There is no spare value
to land on, so the only answer that cannot corrupt state is to do nothing. Same
rule as an off-screen `pset`, which this device has always ignored. The count
reaches the render report, so the silence is explainable rather than mysterious.

**`init()`'s sound has to be carried to frame 0.** The reset vector runs outside
any frame and the device log is cleared at the start of the next one, so
`music()` in `init()` — the obvious way to write it — was silently dropped by
every host until `VmConsole::take_reset_sound` existed.

**Chorus and reverb are shared sends, never per voice.** A patch says how much
of itself to send (`reverb = 40`); one unit of each processes the summed bus and
returns it to the mix. Sixteen reverbs would cost sixteen times as much for an
effect nobody can localize — a room is a property of the room. The `fx { }`
block sets what those two units sound like, and there is exactly one of it.

`Reverb` scales its input by `INPUT_GAIN` (0.06). That is load-bearing, not
taste: four combs run in *parallel* and sum, so an un-scaled network has a gain
of about `4 / (1 - feedback)` — two hundred at the largest room — and a send
returning a hundred times what went in would duck the whole game through the
master limiter. The test that caught this measures the return against the input
rather than checking for `NaN`.

The voice chain is oscillator → filter → drive → envelope → pan. The envelope
sits after the filter so resonant ringing fades with the note, and the drive
sits before it so how dirty a patch sounds doesn't depend on how hard it was
played. A voice writes into the dry mix and both send buses in **one pass** —
rendering to a scratch and scaling it into each bus afterwards is the obvious
shape and costs two extra passes for a multiply the loop already has the value
for.

`Synth::render` walks the caller's block in fixed `CHUNK_FRAMES` pieces so the
send buses can be sized once. The effects are stateful, so splitting changes
nothing — which is also what keeps the output independent of the device's buffer
size.

**The grammar's *meaning* lives in `bank.rs`; its tokenization does not.** A
patch file and a game source say the same thing because both call
`set_instrument_field`/`set_sfx_field`. `luax` lexes the blocks with its own
lexer because the luax lexer carries no byte spans, and adding them so `parse`
could be handed a block's text would touch every rule in the compiler. Two
tokenizers over one definition of meaning is the cheaper half of that trade —
but the setters are the part that must never be duplicated.

**The offline render's report is the deliverable, not the WAV.** The agent
cannot listen, so `AudioSummary::report` names each failure a person would
otherwise diagnose by ear: no triggers at all, an id with no declaration, an
instrument the bank lacks, notes dropped from a full queue, triggers that fired
into silence, and a limiter that had to pull the mix down. A WAV alone would be
an artefact nobody in the loop can read.

`AudioTrace::frame` is the **console's** frame counter, the same number
`vm_run_frames` prints for the same trigger — not the render's own offset. Two
numbering schemes for one event is how "it sounded wrong" becomes an hour.

`VmConsole::audio_epoch()` changes on reset, restore, and ROM load. A host with
a live synth turns a change into `AudioEvent::Panic`; the VM signals rather than
emits because it does not know a synth exists and is not going to start.
`kessel run` checks it each tick, which is what keeps a reload from leaving the
previous game's notes ringing over the new one.

**Realtime places events at the callback block that finds them**, not at a sample
derived from the game's frame counter — the two clocks drift, and a game running
slightly slow would accumulate a growing offset. So `kessel run` trades
sample-accurate placement for a fixed one-buffer latency, while
`kessel render-audio` keeps it, which is what makes the offline render
reproducible. The realtime path also **reloads by restarting the stream**:
swapping a bank under a live callback would need a lock in the one place that
must not have one, to handle a keypress.

`AudioEngine::submit` expands a `PlaySfx` into one queued `Play` per note at
trigger time rather than walking a cursor each frame; `Panic` then cancels the
rest of an effect for free. It cancels **from its own timestamp forward** — a
panic scheduled for frame 10 must not delete the sounds of frames 0–9 that are
still queued.

### `crates/3d` — `kessel-3d`

Kessel3D: the geometry engine and the 3D GPU's reference rasterizer.
`#![no_std]` + `alloc`, dependency-free, integers only — see *Kessel3D* above.

| File | Purpose |
|------|---------|
| `src/fixed.rs` | Binary angles, the compile-time sine table, `isqrt`, Q14 rotation matrices. |
| `src/mesh.rs` | The `mesh { }` grammar (OBJ-like) and the big-endian bytes it compiles to. Owns the grammar's meaning, as `bank.rs` does for sound. |
| `src/accel.rs` | The `Accelerator` trait, `Vertex` (with the projective `w`) and `Material`: the frame in the console's units, and the order of calls a backend can rely on. |
| `src/gte.rs` | `Gte`: camera, lens, light, fog; transform → light → fog → clip → project; `submit` hands the frame to a backend — textures, then the scene. |
| `src/tang.rs` | `Tang`, tang-verilog's backend: the frame as that GPU's words. `TexCache` (delta uploads) and `clut_from_palette`. |
| `src/cmd.rs` | Encoders for the GPU's command words, `to565`, and the board's `expand565`. |
| `src/raster.rs` | `SoftGpu`: executes the words — scene, tiles and their limits, Z, textures, blend. `frame_crc` is the board's `FRAME_CRC`. |
| `tests/parity.rs` | One scene through every path, pinned to the CRC tang-verilog's model computed. `examples/parity_scene.rs` writes its words to re-check. |

In `kessel-vm`, `src/scene3d.rs` is the device page (`0xf`): argument latches,
the six commands, and `end_frame`, which submits the frame to the backend —
scene, then overlay runs as `fill`s — and runs the words it wrote. `Devices::end_frame` is called by
`Vm::run_frame` and after the reset vector.

### `firmware/` and `crates/uf2` — the RP2350 host

`firmware/` (`kessel-firmware`) is the program the Pico 2 on the rp-harness
runs, in front of xa-pico-gpu: `no_std`, `no_main`, and **no crates from
outside this repository** — no Pico SDK, no HAL, no picotool. It is two things
on one USB serial port:

- **The game** (`app.rs`): `kessel-vm` without `std` running a Kessel3D ROM —
  `demo3d` from power-on — one frame per VSYNC, each frame's words translated
  by `kessel-xa` and streamed over HSTX, a packet at a time as `GPU_FREE`
  allows. `demo <name>` switches built-in ROMs (compiled from `games/` by
  `build.rs` with the same compiler `kessel run` uses); `kessel send game.lua`
  compiles on the PC and sends the ROM (`rom`). The board has no compiler.
- **The bridge** (`bridge.rs`): tang-verilog's harness bridge (version 3)
  command for command and reply for reply — `ping`, `status`, `spi`, `spib`,
  `stream`, `freq`, `reset`, `irqwait`, `wiretest`, `bootsel`, `hstx*` — so
  `harness.py` and xa's `hostlink.py` / `scenario.py` run against it
  unchanged. A command that drives the FPGA **pauses the game** first; `run`
  resumes it and re-sends every texture.

`rp.rs` (clocks, timer, GPIO, edges, the boot ROM's reboot), `usb.rs` (a
polled CDC-ACM device), `link.rs` (SPI, HSTX, the harness pins) and `heap.rs`
(first fit, merging, for `alloc`) are written against the RP2350 datasheet.
It runs on the i9+ board with xa-pico-gpu: demo3d on HDMI, and xa's hardware
scenarios pass through the bridge.

`diag.rs` is how a board that stops answering explains itself. A watchdog
(fed by USB polling and bounded waits) resets a hung loop; every exception
and panic records itself and resets the same way; `MSPLIM` turns a stack
overflow into a fault instead of a corrupted heap. The record — breadcrumb,
command, fault registers, USB endpoint state and its last events — lives in
`.uninit` RAM that the reset does not clear, and the next boot's `diag`
command prints it. The LED is the main loop's heartbeat, not the game's
state: blinking means the core is alive.

The frame's hot functions — the interpreter loop, `Gte::draw`, each
triangle's path through `Tang` and `Xa` — run from SRAM (`link.x`'s
`.ramtext`, copied at reset): from flash they share a 16 KB XIP cache with
everything else. Each costs heap, so the list is measured, not grown by
habit, and `firmware/soak`'s `HEAP_SIZE` moves with it.

`kessel-vm` builds without `std` for this: default features off, it is
`vm`, `isa`, `device` and `scene3d` over `alloc` (`prelude.rs`), and
`kessel-audio` without `std` is `AudioEvent` alone. The `raster` feature (on
with `std`) is the software rasterizer; the board skips it — it is ~460 KB, and
the board has the GPU. `trig_fp` is a table rather than `f64::sin` so the
machine needs no float library; a test pins it to the formula.

Load-bearing:

- **Nothing is driven unless VSYNC rose in the last 100 ms**, and every harness
  pin is an input at its idle pull except while driven — the C bridge's rules,
  which are what make it safe to plug into an FPGA with no design loaded.

- **The boot ROM runs nothing without an IMAGE_DEF block in the first 4 KB.**
  `link.x` puts the vector table first and the block right after it (the block
  has no VECTOR_TABLE item, so the ROM takes the table at the image's start),
  and asserts the 4 KB bound at link time.
- **`elf2uf2` refuses a UF2 that would copy and then not run**: no block, a
  block for the wrong CPU or security, or `.data` linked into RAM without
  `AT > FLASH`. Each of those copies to the drive without complaint and
  leaves the board in BOOTSEL — the plausibly-wrong failure, on hardware.
  It packs `p_paddr`, not `p_vaddr`, for the same `.data` reason.
- **Its own workspace, not a member of `crates/`.** `cargo test` over
  `crates/` builds for the PC, where a `no_main` binary has no entry point.
  `kessel-uf2` is the opposite: a host tool, and a member.

### `crates/xa` — `kessel-xa`

xa-pico-gpu's backend, first stage (`docs/accelerator_design.md` §11.6):
`Xa`, an `Accelerator` that wraps `Tang` and **translates tang's frame words
into xa's**, plus the HSTX packet (`hstx_pack` of the C bridge, word for word)
and the register map. `no_std`; it depends on `kessel-3d` for the trait. The
firmware installs `Xa` in the scene (`Scene3d::set_backend`) after each load,
so `run_frame` produces xa's words; `kessel-vm` never learns xa exists. The
translation alone (`translate`) still serves `kessel shot --words` dumps. It is
checked against xa's own model — `tools/xa_render.py` draws a frame from
`examples/xa_shot` or `translate_words` with
`../xa-pico-gpu/tools/model/gpu_model.py` — and on the board by xa's `g22`
scenario, model = Verilator = board `FRAME_CRC`.

It draws on xa's 320×240 QVGA surface (`Mode::Qvga`, `REG_WRITE` 28 at the
start of every frame) where the board's `CAPS` has it, and on 640×480 at 2×
otherwise; the firmware's `surface` command picks. QVGA is one device pixel
per console pixel, and there xa's model draws a frame pixel-identical to
`kessel shot`'s. The `MODE` write goes in every frame, not once, so a board
reset between frames cannot leave the game drawing at the wrong scale; a
board without the bit never gets it, since there the write is an error.

Textured faces are drawn perspective-correct (`set_perspective`, on in the
firmware; `persp off` turns it off). `Xa` takes each triangle's q from the
engine's `Vertex.w` as it passes (`q_from_w`) and hands the list to the
translation, which pairs them with tang's `TRI`s in order. q is normalised per
triangle by `gpu_model.py`'s own rule (half to even, as Python rounds). Over a
word dump there is no w, and `translate` recovers q from z instead: z is the
console's depth, defined as linear in 1/w (`gte`: `65535 − near·65536/w`),
so `65535 − z` is 1/w up to a constant — close, but coarse far away. With
perspective the board's picture is deliberately not `kessel shot`'s, which is
affine; its check is xa's model.

The engine's guard band is one screen beyond each edge (x −320..639, y
−240..479 logical), which at 2× is exactly xa's and at 1× well inside it. A
triangle past it would be dropped by the translation and counted
(`guard_dropped`); none is, since the engine clips to it.

### `crates/ffi` — `kessel-ffi`

The console's play surface for hosts that are not Rust. `VmPlayer` only: load,
tick, read pixels, read the ROM's control metadata. The authoring half
(`vm_assemble`, `vm_snapshot`, …) is deliberately absent until an in-app editor
needs it — widening this later is additive, but shipping bindings nothing calls
means carrying and testing them for free.

| File | Purpose |
|------|---------|
| `src/lib.rs` | The C ABI (`kessel_player_*`). Every entry point tolerates a null handle; strings are owned and freed by `kessel_string_free`. |
| `src/android.rs` | JNI entry points, `cfg(target_os = "android")` only, bound by name to `dev.kessel.vm.KesselNative`. |
| `include/kessel.h` | The C header — what an iOS target compiles against. |

The C ABI is the portable layer and the JNI module is a wrapper over it, not a
parallel implementation. That is what makes "iOS later" a build-system problem
rather than a second port: Swift calls the header directly.

Sound is **opt-in**: `kessel_player_audio_enable` gives a player a synth, and a
host that never calls it has no engine, no delay lines, and nothing in `tick`
beyond a push onto an empty queue.

`kessel_player_audio_render` is the only entry point that does **not** take the
console's lock. That is the whole design: the audio thread must never wait on a
frame of game code, because a late buffer is a click in everything rather than a
dropped frame in one thing. The two sides meet through a lock-free
`kessel_audio::EventQueue` — the same queue the desktop player uses, which is
why it lives in the synth crate and not in either host.

It also never *waits* for the lock it does use (the engine's own): a contended
synth renders silence rather than a late buffer.

Two things the JNI layer owes the JVM, both load-bearing:

- **Frames go through a direct `ByteBuffer`.** Returning a `byte[]` would put
  64 KiB on the Java heap sixty times a second. `framebuffer_rgba_into` exists
  in `kessel-vm` for exactly this.
- **Panics stop at the boundary.** Unwinding into the JVM is UB, so the
  functions that run game code or DSP — `playerLoad`, `playerTick`,
  `playerAudioRender` — sit inside `catch_unwind`. The audio one matters most:
  it runs on a thread the platform will kill the process over.
- **`playerTick` goes through the C ABI, not `player.tick`.** The C entry point
  is what collects the frame's sound into the queue; calling the inner player
  directly is how Android ends up silent while every other host plays.

### Attaching (`kessel attach`)

`kessel attach` joins a running `kessel mcp` and drives **the agent's own
`VmConsole`** — one machine, one timeline, two drivers. This is deliberate and
was chosen with the consequences understood:

- The agent's `vm_snapshot`/`vm_restore`/`vm_reset` rewind the game under the
  player; `vm_run_frames` advances it in bursts.
- The player's inputs land in the agent's observations, so a run with someone
  attached is not reproducible.

Do not "fix" these — they are what sharing one machine means. `kessel run <file>`
is the independent-timeline path.

Two invariants hold it together:

- **The server never ticks on its own.** With no player attached, the machine
  advances only through tool calls, so reproducibility is untouched by the mere
  existence of this feature.
- **The client ticks off the UI thread.** The agent can hold the console mutex
  for a long time (`vm_run_frames(1800)` is one call); a tick issued from the
  event loop would freeze the whole window, not just the game. The worker blocks,
  the UI redraws the last frame it got.

Sessions are keyed by working directory, which is how `kessel attach <dir>` picks
one server out of several — so a workspace the agent moves mid-session has to be
re-advertised (`AttachServer::refresh_root`, called from the `mcp` loop after each
request). Otherwise attaching by directory silently finds nothing while the server
serving that very directory is sitting there. The new advertisement is published
*before* the old one is removed, so an attach racing the move finds one of the two.

Transport is loopback TCP (not a Unix socket) so the same path works on Windows,
carrying a small binary protocol (not JSON) because it's a 60 Hz framebuffer
stream. It binds `127.0.0.1` only — `bind_addr()` is a separate function with a
test, because that's a security property rather than an incidental literal.

### The Android app (`android/`)

Run-only: pick a game from the bundled library, play it. The editor and cloud
upload are later releases — the FFI is scoped so they are additions rather than
a rewrite.

| File | Purpose |
|------|---------|
| `vm/KesselNative.kt` | The raw `external fun` declarations. Names bind to symbols in `crates/ffi/src/android.rs` — renaming this class or its package breaks them at *runtime*, not build time. |
| `vm/KesselVm.kt` | The safe handle: owns the pointer's lifetime, one lock so `close` cannot race a `tick`. |
| `vm/Controls.kt` | Parses the ROM's control metadata, so the pad shows only the buttons that do something. |
| `game/GameCatalog.kt` | The library, read from `assets/`. Also walks **every** directory below the root (`lib/`, `outrun/`), whose files are pushed into the console before a game loads so `#include` can find them — one that only knew about `lib/` would leave a split game listed but uncompilable on the device alone. |
| `game/GameEngine.kt` | The 60 Hz thread. Draws to a `Surface`; publishes only pause/halt to Compose. |
| `game/AudioPlayer.kt` | The audio thread: an `AudioTrack` in `ENCODING_PCM_FLOAT`, fed from a direct `ByteBuffer` the native synth renders into. `write` blocks, which is what clocks the loop — there is no timer. |
| `game/Blit.kt` | `destRect` — integer upscale + letterbox, matching `blit` in `play.rs`. Pure, so it is testable off-device. `consoleTouch` is its inverse. |
| `game/TouchTracker.kt` | Pointer id → console touch slot, held for a finger's whole life. Plain types only, so the sequences that break slot identity are testable off-device. |
| `ui/GameSurface.kt` | The `SurfaceView` the engine draws into, plus the pointer overlay that reports fingers when the ROM declares `touch`. |
| `ui/Gamepad.kt` | Geometry-driven touch pad — one `pointerInput` hit-tests every pointer, which is what makes multi-touch and d-pad diagonals work. Draws a d-pad, a labelled button row, or a thumbstick, from the ROM's `dir_layout`/`stick`. |

**Frames never enter Compose.** The screen is a `SurfaceView`, not an `Image`,
and this is the one place the app deliberately isn't Compose. A producer thread
and a compositor need an ownership handoff; `lockCanvas` /
`unlockCanvasAndPost` is one, and "publish alternating bitmaps and assume the
reader is done with the older one" is not — that was the first version, and
nothing enforced the assumption. It also keeps 60 frames a second from meaning
60 recompositions a second.

**`KesselVm.renderAudio` is the one method that is not `@Synchronized`**, and it
has to be: that lock is held for a whole frame of game code, and an audio
callback waiting on it is an audible gap in everything. The price is that the
caller owns the ordering — `GameEngine.stop()` joins the audio thread *before*
the console is closed, and a **confirmed dead** thread is the only thing making
that safe. `AudioPlayer.stop()` therefore returns whether it got one, and
`close()` skips `vm.close()` when it did not: leaking one console beats freeing
one a native render call is still reading.

For the same reason the **render thread owns the `AudioTrack`** and releases it
in a `finally`, rather than `stop()` releasing it after a timed join. The only
thread that calls `write` is the one that frees it, so an early join cannot pull
the track out from under a call in flight — a native crash rather than an
exception.

`destRect` is a pure function over plain ints rather than `android.graphics.Rect`
because that class is a throwing stub on the unit-test classpath, and geometry
that draws a wrong-but-plausible picture is exactly what needs a test.

Three decisions worth not re-litigating:

- **`games/` is the assets directory**, via `assets.srcDir` in
  `app/build.gradle.kts` — not a copy. A copy would fork the corpus that
  `crates/vm/tests/games_compile.rs` guards, and the fork would rot.
- **The Rust is always built `--release`**, even into a debug APK. A debug
  `kessel-vm` is roughly an order of magnitude slower, and a machine that must
  finish a frame in 16 ms cannot afford it.
- **The game loop is not on the main thread**, for the reason `kessel attach`
  isn't either: a frame runs arbitrary game code, and a slow one should drop a
  frame rather than jank the app.

R8 cannot see JNI's by-name binding, so `proguard-rules.pro` keeps
`dev.kessel.vm.KesselNative`. Without it a release build fails at first call
with `UnsatisfiedLinkError` and debug builds stay fine — the worst shape of bug.

### Key patterns

- **Tools are dynamically dispatched.** `Vec<Box<dyn VmTool>>` with hand-written
  JSON schemas, wrapped by `VmToolSet`. This is why the MCP layer is hand-rolled
  rather than using `rmcp`: that SDK's value is its `#[tool]` macros over typed
  Rust fns, which buys nothing here, and it would drag in tokio.
- **Tool failure ≠ protocol error.** A program that won't compile, faults, or
  halts is a *successful* `tools/call` whose text reports the failure — the model
  is meant to read it and debug. `VmToolError` (unknown tool, bad argument) comes
  back as `isError: true`. JSON-RPC errors are reserved for protocol faults.
- **The filesystem is the source of truth** when a root is set. `vm_write_source`
  writes through to disk and `vm_assemble` re-reads on every call, so the agent's
  own file-editing tools and the VM never diverge. In-memory sources exist only
  for `VmPlayer` and tests.
- **An absolute path names the workspace, and `kessel mcp` takes no arguments.** A
  stdio MCP server is launched from a static config with no session identity — no
  id in `initialize`, just a PID — so a per-session working directory cannot come
  from the host. It comes from the model instead: an absolute path to
  `vm_write_source`/`vm_assemble` adopts its parent directory, and bare names
  resolve there afterwards (`VmConsole::adopt_path`). There is no `--root` flag,
  because a second way to say the same thing is a second thing to keep true: it
  bought only what an absolute path already says, while making every host config
  project-specific. The starting directory is the cwd when it looks like a project
  and `~/Documents/Kessel` when it doesn't (a desktop host launched from Finder
  starts in `/` or its own bundle), or `$KESSEL_ROOT` for a host that can set env
  vars but not a cwd.

  Four parts of that are load-bearing. **Adoption is opt-in per console**
  (`set_adoptable_roots`) and bounded by a list — the configured root and the
  user's home, never `/` — because a host approves `vm_write_source` once by
  *name*, so an unbounded version turns one approval into a write-anywhere tool.
  **Relative paths are unchanged**, which is what leaves `VmPlayer`, the FFI hosts
  and every existing call alone; for them adoption is off and an absolute path is
  still an error. **`..` is refused, not resolved**, or the prefix check that
  bounds a root is decorative — and for the same reason `resolve_in_root` checks
  the *resolved* path against the resolved root, since a component check cannot
  see a symlink but `fs::write` follows one. And **a read of a missing path adopts nothing**:
  adopting drops the built ROMs, so a typo'd `vm_assemble` would otherwise discard
  the session's work, visibly only on the *next* call.

  `same_dir`/`canonical_prefix` are why `assemble` then `load_rom` on one absolute
  path doesn't re-adopt and clear that cache between them — and why a project
  directory that doesn't exist yet still passes its bounds check on a system where
  `/tmp` is a symlink.
- **stdout is the MCP channel.** Every diagnostic in `kessel mcp` goes to stderr.
- **The `play` and `audio` features are default-on but removable.**
  `--no-default-features` drops winit/softbuffer/cpal for a headless
  `kessel mcp`. `audio` **implies `play`** — the window is the only thing that
  plays sound — but stays a separate feature because the reverse is a real
  machine: a screen with no sound card wants `play` alone, and
  `kessel render-audio` and `kessel shot` need neither.
- Prefer `vm_run_frames` over looping `vm_run_frame`: an MCP round trip per frame
  is pure overhead. It stops at the first fault/halt and caps at 1800 frames.

## Build & Run

```bash
cd crates && cargo build --release
cd crates && cargo test
cd crates && cargo build --release --no-default-features   # headless

./crates/target/release/kessel mcp
./crates/target/release/kessel run games/tetris.lua
./crates/target/release/kessel shot games/outrun.lua -o /tmp/outrun.png
./crates/target/release/kessel shot games/gates.lua --words /tmp/gates.words   # + FRAME_CRC

make firmware          # RP2350 host firmware → firmware/target/kessel-firmware.uf2
make firmware-flash    # …and copy it to a Pico 2 held in BOOTSEL (PICO_DRIVE=/Volumes/RP2350)
./crates/target/release/kessel send games/gates.lua   # run a Kessel3D game on the board

cd crates && cargo run -p kessel-audio --example preview   # → target/audio-preview/*.wav
```

`make install` builds release and copies `kessel` into `$PREFIX/bin` (default
`~/bin`). The binary is self-contained — no dylib, no separate backend process.

## Project Structure

```
kessel/
├── crates/vm/          kessel-vm: the console (host-free)
├── crates/audio/       kessel-audio: the synth (host-free, VM-free)
├── crates/3d/          kessel-3d: Kessel3D's engine + the 3D GPU rasterizer (no_std)
├── crates/cli/         kessel: `mcp` + `play`
├── crates/uf2/         kessel-uf2: ELF → UF2 for the RP2350, with the boot check
├── crates/xa/          kessel-xa: xa-pico-gpu backend, stage 0 (tang words → xa words)
├── firmware/           kessel-firmware: the RP2350 host — the VM on xa, plus the
│                     harness bridge's probing commands (no_std, own workspace)
├── games/              sample games / luax reference corpus
│                     (`rogue.lua` is the lighting example,
│                     `gates.lua` the Kessel3D one, `demo3d.lua`
│                     tang-verilog's 3D demo on it)
├── tools/              build-time asset pipeline (see tools/README.md) —
│                     generate art, quantise it, print `sprite` blocks, and
│                     check a frame set actually animates. Defaults to the
│                     Codex SDK backend, so a sprite costs a subscription
│                     turn rather than API credits.
├── .claude/skills/    sprite-art: the prompt recipe that survives being
│                     quantised to a 16-pixel sprite, and the measurements
│                     that catch a set which will not read as motion.
├── docs/VM.md          machine, ISA, device map, luax, agent loop
├── docs/VM_GRAPHICS.md screens, palette, sprites, tilemap, drawing
├── docs/VM_CONTROLS.md buttons, stick, touch, gestures, controls metadata
├── docs/VM_3D.md       Kessel3D: meshes, camera, light, fog, limits, the board
├── docs/VM_AUDIO.md    declaring/triggering sound, the render report
├── docs/SYNTH.md       synth architecture, event surface, build order
└── docs/GAMEPLAY_METRICS.md
                     giving the agent a sense of play
```

## Testing notes

- `crates/3d/tests/parity.rs` is the line between this repo and tang-verilog:
  a scene driven through every engine path, pinned to the `FRAME_CRC`
  tang-verilog's `gpu_model.py` computes from the same words. To re-derive it,
  `cargo run -p kessel-3d --example parity_scene -- scene.words` and run the
  file through that model. `kessel shot --words` does the same for any game.
  `kessel-3d` is built at `opt-level = 3` even in dev: unoptimized, the
  rasterizer is most of a debug frame and the corpus runs hundreds of them.

- `firmware/soak` (`make firmware-soak`) is the board's heap on the PC:
  demo3d run the way `firmware/src/app.rs` runs it, on the firmware's own
  allocator (`heap.rs`) over an arena of the board's heap size, with the
  bench's run/stop/probe pattern between runs. It fails if a frame cannot
  allocate, if the heap still grows in the second half, or if less than
  32 KB is left at the peak. It exists because the board ran out of memory
  an hour into play with 60 KB free — per-frame buffers growing by doubling
  had broken the heap into gaps — and the PC, with gigabytes, never would.
  Its own workspace (like `firmware/`), since in `crates/` the VM would get
  the PC's features and a different heap; `.cargo/config.toml` there sets
  `host-tuple` to undo the firmware's RP2350 target. The PC's wider pointers
  make it the stricter host. `XA_RESERVE` and friends mirror `app.rs`.
  `cargo run --release --example frame_time` there splits a demo3d frame,
  scene by scene, into the VM, `draw3d`, `submit`, the overlay scan and the
  backend's `end` (`Scene3d::set_clock`, `timing()`); the board reports the
  same split in `game`'s `timing`. The PC gives proportions, the board the
  numbers: no flash cache to miss here, and 64-bit division is in hardware.
- `crates/audio/tests/docs.rs` guards the other direction from the corpus: every
  field name shown in an `instrument`/`sfx`/`fx` block in `docs/VM_AUDIO.md` or
  `docs/SYNTH.md` must be one `set_instrument_field` and friends accept. The
  corpus proves the keys games *use* work; nothing proved the keys the docs
  *promise* do, and four of them (`lfo`, `lfo_rate`, `lfo_depth`, `lfo_target`)
  never existed. A `track` block is deliberately exempt — every key there that
  is not `tempo`/`vel`/`loop` is an instrument name by design, so a typo and a
  channel are indistinguishable to the parser.
- `crates/vm/tests/games_audio.rs` guards what every game in `games/` *sounds*
  like: no trigger naming a declaration that does not exist, no note on a
  missing instrument, nothing non-finite, nothing past full scale, and no mix
  that keeps the master limiter engaged. The games that declare instruments must
  also be audible, and the ones that don't must be silent — otherwise the whole
  suite passes happily over silence.
- **What is in `games/` and what the guards run is one set**, held in
  `crates/vm/tests/common/mod.rs` (`GAMES`, `INCLUDES`) and shared by all three
  corpus test binaries. Sources are `include_str!`'d, so renaming a game breaks
  the build rather than silently skipping it — every included source
  (`games/lib/`, `games/outrun/`) is embedded the same way and written into the
  workspace before each game compiles, which is what makes the `#include` path
  part of the guard rather than beside it.

  `include_str!` cannot catch the other half. A rename is loud; an **addition**
  is silent, and a new `games/newgame.lua` that nobody registers skips every
  guard at once while the suite stays green — an untested example in the corpus
  the model is told to adapt from. So `every_game_and_include_is_registered`
  reads the directory instead of trusting the list, and prints the entry to
  paste. It also refuses a source nested two directories deep: Android's asset
  walk is one level, so that file would be unreachable on the device and fine
  under `kessel run`.
- `crates/vm/tests/games_compile.rs` guards every file in `games/`: each must
  compile with no diagnostics and survive 300 frames under both idle and rotating
  button input without faulting.
- `crates/vm/tests/player_games.rs` loads the same corpus the way a host with no
  filesystem must — hand every include over with `write_source`, then `load`.
  It lived in `player.rs` over a hand-picked seven games and a second copy of
  the include list, which drifted the moment shooter was split: the game most
  likely to break that path was the one it did not run.
- `crates/cli/src/mcp/server.rs` has a full write → assemble → load → run test
  over the MCP surface — the thing that actually has to work for a real host.
- `blit` in `play.rs` is tested separately (channel order, integer upscale,
  letterboxing, undersized window) because a wrong stride there produces a
  plausible-but-wrong picture rather than a crash. Its inverse
  (`window_to_console`, and `consoleTouch` in `Blit.kt`) is tested beside it for
  exactly the same reason: a margin left out puts a game's cursor a few pixels
  from the player's finger on every window size but the one it was tried at.

## Troubleshooting

**`kessel run` reports diagnostics and exits**: the game didn't compile. That's
deliberate — a blank window would be worse. Fix the source and re-run, or keep
the window open and press `R` to reload.

**An agent can't see the VM tools**: check the agent spawned `kessel mcp` (not
bare `kessel`) and that stdout isn't being polluted — the protocol lives there.
