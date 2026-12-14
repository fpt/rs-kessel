# Accelerator boundary

**Status: the agreed direction (2026-12-10; section 11 and the `Vertex` and
guard-band changes it forced, 2026-12-12; xa's 320×240 build dropped,
2026-12-13). Implemented so far: the guard band of 11.2.2, a first stage
of the xa backend that translates tang's words (11.6, stage 0), and step 1 of
section 8 — the trait, with `Vertex.w`, and the `tang` backend (2026-12-15).**
It revises two decisions `CLAUDE.md` listed under Kessel3D as settled; section 9
names them, and `CLAUDE.md` now says the same.

Kessel3D today *is* tang-verilog's 3D GPU: the engine writes that GPU's command
words, and the picture comes from a bit-exact port of that GPU's reference
model. That was the right first step — it proved "the PC shows what the board
shows" — but it welds the console to one GPU's details, and there is now more
than one GPU (tang-tiny-gpu at 320×240, and xa-pico-gpu at 640×480 with a
different command set and memory map, on two boards since ice-pico-gpu merged
into it).

The goal of this design is a boundary across which neither side's mess travels:

- **Kessel can grow on its own terms** — new screens, new 3D features, a
  different overlay — without asking what a particular FPGA does with SDRAM.
- **An FPGA offers only acceleration** — generic mechanisms a host can use —
  without learning what a sprite, a bank or a `cls` is.

## 1. What leaks today

GPU details inside Kessel:

| Where | What it knows |
|---|---|
| `crates/3d/src/cmd.rs` | The GPU's opcodes, word layouts, 320×240 |
| `crates/3d/src/raster.rs` | The GPU's arithmetic, step for step (17-bit reciprocal, wrapping accumulators), its 4,096 / 1,024 limits, its `FRAME_CRC` |
| `crates/3d/src/gte.rs` | `TEX_BASE` / `TEX_END` (SDRAM word addresses), the "base is a multiple of the size" rule, the guard band `-512..+831`, screen centre `160, 120` |
| `gte::TexCache` | That a row-major 4bpp sprite *is* the GPU's block order, so tiles upload unchanged |
| `gte::clut_from_palette` | That texel `0x0000` is the GPU's transparent colour, and black must be nudged to `0x0020` |
| `crates/vm/src/scene3d.rs` | That the overlay is sent as runs of `FILL_RECT`, after `END_SCENE`, before `SWAP` |
| `docs/VM_3D.md`, `CLAUDE.md` | "Textured faces fog toward black" — a limit of one GPU's modulate, written as the console's rule |

Kessel details inside the GPU (tang-tiny-gpu): the VDP's K1–K5a features exist
"for running rs-kessel", and its specification spells out `spr_scaled`.

Each of these is small. Together they mean a change on either side is a change
on both.

## 2. Three layers

| Layer | Owns | Must not know |
|---|---|---|
| **Console** (`kessel-vm`, `kessel-3d`'s engine) | The VM, the 3D API (meshes, camera, light, fog), the 2D API, the geometry engine | Command words, memory addresses, texture layouts, a GPU's limits as numbers |
| **Backend** (one per accelerator) | Encoding, memory allocation, format conversion, splitting to fit limits, capability reporting, and the software model of that accelerator | Sprites, banks, the VM's ports, which screen a ROM chose |
| **Accelerator** (FPGA) | Its command specification, reference model, RTL | Who the host is |

The console talks to a backend through one trait. A backend talks to its
accelerator in whatever words that accelerator takes. The console never sees
those words except as an opaque buffer to send or dump.

```text
VM ──► scene3d ──► gte ──► draw list ──► Backend ──► words ──► link ──► FPGA
                              │             │
                              │             └──► software model ──► pixels (PC)
                              └── level-1 checksum (section 6)
```

## 3. The trait

A sketch, to fix the shape rather than the names. `no_std` + `alloc`, integers
only, as `kessel-3d` is now.

```rust
pub trait Accelerator {
    /// What this accelerator can do. Constant for its lifetime.
    fn caps(&self) -> Caps;

    // Resources. Handles are the console's; where they live is the backend's.
    fn palette(&mut self, colors: &[Rgb888; 256], transparent: &BitSet256);
    fn texture(&mut self, id: TextureId, desc: TextureDesc);
    fn update(&mut self, id: TextureId, rect: Rect, pixels: &[u8]);
    fn invalidate(&mut self);            // the device lost its memory

    // A frame.
    fn begin(&mut self, start: Start);   // Clear(index) or Keep (the last frame shown)
    fn tri(&mut self, v: &[Vertex; 3], m: Material); // Vertex: x, y, z, w, rgb, u, v

    // 2D primitives (section 4): logical pixels, on screen, depth off,
    // in submission order with each other and after every triangle.
    fn fill(&mut self, r: Rect, color: u8);  // a palette index, resolved at end()
    fn blit(&mut self, b: &Blit);            // a rectangle of texels
    fn light(&mut self, layer: &LightLayer); // the light layer, last (section 4)

    fn end(&mut self) -> FrameStats;     // resolves colours, draws and presents

    // The result.
    fn words(&self) -> &[u32];           // what a board would be sent
    fn display(&self) -> Option<&[u16]>; // pixels, when the backend can model them
}
```

- **Units are Kessel's.** A `Vertex` is in logical screen pixels with 4
  fraction bits, depth 16-bit, texture coordinates in texels with 6 fraction
  bits, and the projective **w** (view depth, VM units × 16) — so a backend
  that corrects for perspective derives its own `1/w` format, and one that
  does not ignores it (section 11.2.1). These happen to be tang's formats; they stay because they are good
  fixed-point choices, not because a GPU uses them. A backend for a 640×480
  device scales by two.
- **`Material` is what a face means, not how a GPU says it**: texture handle,
  sprite bank, Gouraud or flat, depth test, and one of the four PS1 blend
  equations. A backend maps the equation to `TRI` flags or to a state word.
- **Transparency is explicit, and the console states it.** A texture is
  transparent where the console says so: **keyed**, by value, as palette
  entries marked transparent (a sprite's nibble 0, every `16k`). Such a pixel
  is not drawn and writes no depth. Which mechanism an accelerator *has* is not
  the console's concern. A backend converts to what its device takes — a key
  colour (`0x0000`, with real black nudged), a 1-bit alpha format, a block
  format with a transparent code.

  The other form, **masked** (one bit per pixel, whatever colour is under it),
  was there for the overlay texture. Section 4 removes the overlay texture, and
  nothing else needs a mask, so `update` has no mask argument. Masking comes
  back with the first console feature that needs it, and the rule then is the
  same: the console states it, the backend converts.
- **Colours stay indices until `end()`.** A `fill` names a palette entry, and
  the backend resolves it with the palette as it stands when the frame ends,
  just as textures read the CLUT at the end of a scene. That is what keeps
  `pal()` meaning "recolour what this frame drew", on every backend.
- **`Blit` is what a texture rectangle means**: a texture handle and its CLUT
  offset, a destination rectangle in whole pixels, the texture coordinate at
  the first pixel's centre in 1/64 texel, and a per-pixel step in signed
  1/1024 texel (a flip is a negative step). Pixel `i` samples texel
  `(16·u0 + i·du) >> 10`, and v likewise, wrapped and nearest, with keyed
  transparency. Like `Vertex`, these units are xa's because they are good
  fixed-point choices: a step reaches ±32 texels a pixel, and a 1:1 blit is
  `du = 1024` from a texel's corner.
- **Order is submission order.** The engine keeps sorting semi-transparent
  faces far to near; a backend draws what it is given, in order.
- **`caps` covers** logical size, maximum texture side, texture formats,
  primitives per frame, and whether textured faces can fog toward a colour.
  `FrameStats` covers what was dropped and how many words the frame took, so
  "the limits are reported, not hidden" survives — the numbers just come from
  the backend instead of from constants.

### Minimum profile

Capabilities must not change the draw list, or two backends would disagree
about what the *console* did. So Kessel3D states what it requires and clips to
that, whatever a backend could do beyond it:

- guard band at least one screen beyond each edge: x `-320..+639`, y
  `-240..+479` logical pixels around a 320×240 screen (was `-480..+800`,
  which xa-pico-gpu at 2× cannot hold; section 11.2.2)
- 4,096 triangles a frame. 2D primitives are not capped by the console; the
  backend splits a scene that passes its limits and reports that it did
- 4bpp indexed textures, sides 8..256, through a 256-entry palette
- keyed transparency
- the four blend equations, a 16-bit depth buffer, flat and Gouraud shading
- fill rectangles and texture rectangles in the scene, drawn in submission
  order after its triangles, sampling exactly as `Blit` states (section 3)
- a frame that starts from the picture last shown, not only from a clear
- a modulating blend for the light layer (section 4; the gain is open)

A backend that cannot meet the profile is not a Kessel3D backend. A backend
that exceeds it gets nothing extra until the *console* grows a feature that
needs it, and then the profile grows with it.

## 4. The 2D API as primitives (decided 2026-12-12)

**Every 2D call becomes an accelerator primitive in the frame's scene**,
the way the N64's RDP drew 2D as fill and texture rectangles in the pipeline
that drew its triangles. On every screen, `Square240`, `Portrait320`,
`Landscape320` and the 2D over Kessel3D, a frame is one scene: the triangles
(if any), then the 2D primitives in call order, then the light layer.

This replaces the 2026-12-10 decision, *the console draws, the accelerator
shows*, together with the overlay as a masked texture. Section 9 lists what it
revises.

The VM's own 2D rasterizer stays. It is the **reference** that a backend's 2D
picture is tested against, and it is still what observations, snapshots and
`framebuffer_hash` read on the PC. On a board it does not run.

### Why it fits Kessel's 2D API

Kessel's 2D API has no line, circle or 2D triangle. Every call is an
axis-aligned rectangle, either of one colour or of texels:

| Call | Primitive |
|---|---|
| `cls(c)` | the frame's start, `Clear(c)`. A `cls` after other draws drops the primitives before it and clears; the result is the same |
| `rect`, `hline`, `vline` | `fill`: w×h, a row, a column |
| `pset` | a 1×1 `fill`. For a few pixels. A pixel *effect* is a texture the game generates (below) |
| `spr`, `sspr` | `blit` at 1:1 from the sheet atlas. A flip is a negative step |
| `sprn` | one `blit` per tile row of the block (a row is consecutive ids, so it is contiguous in the atlas unless it crosses a page row) |
| `map` | one `blit` per drawn cell; map cells are bytes, so all of them come from the first atlas page |
| `text`, `number` | one `blit` per glyph from the font atlas |
| `spr_scaled` | `blit` with `du = 8192 / dst` and `u0 = du >> 5`. This **redefines** the sampling rule in `docs/VM_GRAPHICS.md`, which is in 16.16 and was chosen to match tang's VDP (`STRETCH_BLIT`), now dropped. The new rule is the rectangle's own arithmetic, so it is exact on xa. The old one cannot be written in 1/1024 steps |
| `camera` | an offset the console applies before it submits anything |
| `ambient`, `light`, `light_rect`, `shadow_rect` | the light layer, below. On Kessel3D they still do nothing: a 3D scene lights itself |

An axis-aligned rectangle at whole pixels, sampled at pixel centres with the
nearest texel, has exactly one correct picture on any rasterizer that follows
those rules. So the old worry, that edge and scaling rules would have to match
the device's, comes down to one shared rule: the texture rectangle's origin
and step, which `Blit` states. xa's `RECT` (0x24) computes exactly that rule.
It is generic: the N64's texture rectangle has the same shape.

### The four reasons this was rejected, answered

- **The palette applied when drawing rather than when showing.** Colours stay
  indices until `end()` (section 3). A fill is resolved with the palette as it
  stands at the end of the frame, and textures read the CLUT at the end of the
  scene. `pal()` late in a frame therefore recolours what the frame drew
  earlier, on every backend. What does not survive is a pixel kept from an
  *earlier* frame: on a board it is already a colour, so a `pal()` change does
  not recolour it, while on the PC reference it does. No game in the corpus
  depends on both keeping the last frame and recolouring it. The difference is
  accepted and documented in `docs/VM_GRAPHICS.md`.
- **No last frame to draw over.** A tile-based, double-buffered device draws
  into the buffer it showed two frames ago. `games/paint.lua` depends on the
  last frame: it calls `cls` only when A is pressed. Hence `Start::Keep` and
  the profile's "a frame that starts from the picture last shown". On a
  tile-based device this is cheap. A scene that does not clear already loads
  each tile before drawing it, so this only changes the address it loads from:
  the shown buffer rather than the draw buffer. It is generic (EGL calls it a
  preserved buffer) and is asked of xa in 11.7.
- **Primitive limits.** A full 40×30 map is 1,200 blits, inside 4,096. A
  pixel loop is not drawn with `pset`. A game that computes pixels writes them
  into sheet tiles, which already live in VM memory at the tileset base, and
  draws those tiles. The atlas then uploads only the tiles that changed (a tile
  is one 8-word block). A whole generated 320×240 picture is 1,200 tiles,
  about 12k words, under a tenth of a 60 Hz frame on HSTX. That is the same
  delta rule 3D textures already follow. The console does not cap 2D. A
  backend splits a scene that passes its per-scene or per-tile limit, and
  `FrameStats` reports the splits.
- **Scaling and edge rules.** See above: one stated rule, `spr_scaled`'s step.
  At scale 1 the picture is exact. At a scale of 2 (a 640×480 device), every
  call is exactly doubled except `spr_scaled`, which is sampled at device
  resolution and comes out finer than the PC's doubled picture. The same is
  true of 3D on such a device, and it is that backend's picture (section 5).

### Console-side helpers

These are written against the trait and name no backend.

- **Clipping.** Every rectangle is clipped to the screen (after `camera`)
  before it is submitted, and a clipped blit's origin is advanced by exactly
  the steps it skipped (`du · skipped`). A backend only ever sees on-screen
  rectangles, so the guard band does not apply to 2D. xa clips `RECT` the same
  way, so on xa this is belt and braces, and it keeps the draw list
  independent of the backend.
- **The sheet atlas.** The sprite sheet is uploaded as 256×256 4bpp textures,
  1,024 tiles each, updated per changed tile. This is also how generated
  pixels travel: a tile the game rewrote is a tile re-sent. A raw `sspr(addr)`
  tile goes the same way through a scratch page, compared per frame by
  content. A frame's 2D uses one texture
  entry per (page, bank) rather than one per sprite, which is what keeps a
  busy 2D frame within a device's table (xa's holds 64, 11.3.3). 3D faces keep
  their own per-sprite textures, because they wrap.
- **The font atlas.** The 3×5 glyphs, stored sixteen times, once for each low
  nibble, so `text(…, c)` is bank `c >> 4` of copy `c & 15`. A colour whose low
  nibble is 0 would be nibble 0, which is transparent, so those glyphs are sent
  as fills instead (at most five a glyph).
- **Order.** On Kessel3D, all 2D comes after all triangles with depth off.
  "3D under, 2D over" is now a matter of order. There is no overlay layer, no
  `drawn` mask, and no overlay texture to split.

### The light layer

Light stays presentation and stays the console's meaning. The layer is
composed on the host exactly as today: flood, then walls, then lamps, with
shadows propagated. It is then drawn **last**, as a light texture over the
whole picture with a modulating blend (`light()` in the trait). A frame that
only uses `ambient` and `light_rect` has no texture to send: it becomes flat,
modulating fills.

What this asks of a device is a "destination × source" blend with a gain,
because 64 is neutral and the layer reaches 4×. xa's state blend gives 1× in
one pass (source × destination) or 2× (source × destination + destination ×
source). Reaching 4× needs either a second pass or a ×4 factor. This is open,
and is asked of xa generically in 11.7.

This is the one 2D call whose picture is per backend. The device multiplies
565 colours, where the PC multiplies RGBA, and the two round in a different
order.

The costs are not measured yet:

- **Link.** A full 320×240 light texture at 16 bits is 150 KB, about 9 MB/s
  if it changes every frame, or a quarter of HSTX. Only the dirty rectangle is
  sent.
- **RAM.** The light layer is 3 bytes a pixel today, 230 KB at 320×240, out of
  the Pico 2's 520 KB.

A light texture at half resolution with bilinear filtering would cut both by
four and would no longer be exact. That is a decision for when the numbers
exist.

### What this buys

- **No 2D rasterizer and no index framebuffer on the board.** The 77 KB layer
  and its CPU time were the first thing section 10 said to measure. They are
  gone, except for lit games' light layer.
- **One frame, one path.** A 2D screen, a 3D scene, and 3D with a HUD are the
  same thing: a scene of primitives. Nothing has to be split by
  `max_texture`.
- **A test that needs no board.** For every game in the corpus, the
  backend's model must equal the VM's index rasterizer through the palette
  (truncated to 565), pixel for pixel, on unlit frames: at scale 1 as it is,
  and at scale 2 doubled, on frames without `spr_scaled` (11.5). This replaces
  "the accelerator copies the layer 1:1" as the guarantee that the 2D picture
  is the console's.

Removed: the overlay as a masked texture, the 2D screen as an 8-bit texture,
`overlay.rs`, and `update`'s mask.

A screen where the *accelerator* owns layers and sprites, with background
planes, rotated sprites and blending, would still be a new kind of screen,
not the 2D API. It is not planned.

## 5. Who owns the software model

"The PC shows what the board shows, bit for bit" is worth keeping. Keeping it
does not require Kessel to *own* a port of a GPU's reference model.

- `cmd.rs`, `raster.rs`, `TexCache`'s address allocation and
  `clut_from_palette`'s nudge move out of the engine into a **backend crate**.
- That crate belongs with the accelerator. Its software model is pinned to the
  accelerator's own reference (the Python model's CRCs), in the accelerator's
  repository, so the specification, the model and the encoder change in one
  commit there.
- Kessel depends on a backend crate at a version. "The rasterizer is a port and
  stays one" stops being Kessel's upkeep; it becomes the backend's contract.

What stays in `kessel-3d`: `gte`, `mesh`, `fixed`, and the trait with its types.

A consequence to accept: **a Kessel3D picture is a property of (ROM, backend)**.
Screen hashes in observations are per backend. The console picks one backend as
its reference for agents; the others are checked against their own boards.

## 6. Two levels of difference

The boundary gives two places to compare, and they fail for different reasons:

| Level | Compared | A mismatch means |
|---|---|---|
| 1. Draw list | Checksum of the calls made on the trait, per frame, PC vs. RP2350 | The console is not deterministic across hosts (the VM or the engine) |
| 2. Pixels | The board's `FRAME_CRC` vs. the backend's model, for the same words | The accelerator and its model disagree |

Level 1 needs no accelerator at all. Level 2 needs no VM — it is what the GPU
projects already do with their scenarios. A Kessel game on a board is correct
when both hold, and when one breaks it says which side to look at.

## 7. Rules for growing either side

Before an accelerator gains a feature for Kessel's sake:

- Could a different host — a Glide-like library, another console — use it
  unchanged?
- Does its specification read without the word "Kessel"?

Before Kessel gains a feature for an accelerator's sake:

- Does the VM mean the same thing on a backend that lacks it?
- Is it expressed through the trait and `caps`, with no backend named in the
  console's code or its documentation?

## 8. Steps

Each step keeps `crates/3d/tests/parity.rs` passing with the same CRC, except
where noted.

1. **Introduce the trait and the draw list.** `gte` calls the trait instead of
   pushing words. One backend, `tang`, wraps today's `cmd` + `SoftGpu` + `TexCache`
   unchanged. Same words, same pixels.

   *Done (2026-12-15)*: `kessel-3d`'s `accel` (the trait, `Vertex` with w,
   `Material`) and `tang` (`Tang`). demo3d and gates are byte-identical,
   words and pictures, over eleven frames, and the parity CRC holds. Three
   things differ from the sketch in section 3, each for a reason:
   - **Resources come before `begin`**, and the engine names every texture
     the frame uses first, so a backend whose GPU wants uploads ahead of the
     scene (tang's, xa's) writes them as they come rather than holding the
     frame's triangles back — on the RP2350 that second copy of the scene
     is heap the game does not have.
   - **`texture` takes a sheet reader** (`tile(t)`), not a `TextureDesc` and
     `update`: the delta cache stays the backend's, as it was. Step 2.
   - **The software model is still `scene3d`'s** (`SoftGpu` behind its
     `raster` feature), so the board's build is unchanged. `display()` joins
     the trait when the model moves into the backend.

   `w` costs 4 bytes a corner in the engine's queue: about 11 KB at the soak
   test's peak (`firmware/soak`).
2. **Move the leaks behind it**: texture addresses, the block-order assumption,
   the CLUT nudge, the limit constants, the guard band (replaced by the minimum
   profile). Same words, same pixels.
3. **2D as primitives** (section 4). The 2D calls feed `fill`/`blit`/`light`
   as well as the VM's index rasterizer, through the clipping, atlas and font
   helpers. The `tang` backend has no texture rectangle, so it draws the
   primitives into an index layer itself and sends today's `FILL_RECT` runs:
   same words, same pixels, and the parity scene gains a HUD so this is pinned.
   The test that needs no board — a backend's 2D picture equals the index
   rasterizer's through the palette — runs over the corpus here, against
   whichever backend models texture rectangles first.
4. **Level-1 checksum** in the observation record and in `kessel shot`.
5. **Split the crate**: `tang` becomes its own crate in this workspace, then
   moves to the accelerator's repository once that side wants it.
6. **A second backend** (xa-pico-gpu). This is the test of the design: it should
   need no change in `kessel-vm` or in `gte`. Designed in section 11; it needs
   step 3, and xa's rectangle commands (11.7).

Steps 1–4 are in this repository only and change nothing on any board.

## 9. What this revises

From `CLAUDE.md`, *Kessel3D*, "decisions that should not be re-litigated":

- *"The rasterizer is a port of `raster.py` and `gpu_model.py`, and stays one."*
  Still true of the code — but the code moves to a backend crate, and staying a
  port becomes that crate's rule (section 5).
- *"The 2D API is an overlay … sent over the scene as `FILL_RECT` runs."* Still
  "3D under, 2D over", but by order. Every 2D call is a fill or texture
  rectangle in the scene (section 4). There is no overlay layer, and there is
  no longer a plan to send it as a masked texture.
- From this document's own 2026-12-10 revision, *the console draws, the
  accelerator shows* for the 2D screens. Replaced by the same primitives
  (section 4). The VM's 2D rasterizer is kept as the reference, not as the
  board's renderer.

Added there: transparency is the console's to state and a backend converts
(section 3). Keyed is the one form in use; masked returns with a feature that
needs it.

Unchanged: integers only, `no_std`, no dependencies; a texture is a sprite;
uploads are deltas and the cache is derived state; 16-bit angles; limits are
reported.

"Textured faces fog toward black" becomes a capability rather than a rule — but
the console keeps today's behaviour until it decides otherwise, so that the
draw list does not depend on the backend (section 3, *Minimum profile*).

## 10. Open questions

- **The light layer on a device** (section 4): the blend's gain (4× in one
  pass, or two passes), and whether a full-resolution light texture's link and
  RAM costs are affordable on an RP2350, or it goes to half resolution and
  stops being exact.
- **Generated-texture cost on an RP2350.** Pixel effects are tiles the game
  writes, and the atlas compares the frame's tiles to find the changed ones.
  Comparing only the tiles a frame draws, as `TexCache` does, is the expected
  answer. It is not measured.
- **Logical size on a 640×480 device.** Doubling coordinates is not the same
  picture as a doubled 320×240 frame: edges, texture steps and `spr_scaled` are
  finer. For now that is simply what that backend's picture is. xa dropped its
  320×240 build on 2026-12-12, so there is no build at the logical size to
  sidestep this with (11.5).
- **The reference backend.** Which one the PC shows by default, and whether
  `kessel run` / `kessel shot` take a `--backend`. The proposal is in 11.5.
- **`kessel shot --words`.** It dumps a backend's words; the file needs to say
  whose they are.
- **Where a backend crate lives and how it is versioned** once it leaves this
  workspace (git dependency on the accelerator's repository, or a published
  crate).
- **Running the VM on an RP2350** is a separate piece of work — `kessel-vm`
  depends on `std` (`serde`, `parking_lot`, files, the assembler, an `f64`
  sine in `device.rs`). This design only makes sure the 3D half is ready for it.

## 11. The xa-pico-gpu backend (designed 2026-12-12)

Step 6, designed. Not implemented. It is why section 3's `Vertex` carries w
and why the minimum profile's guard band is one screen.

xa-pico-gpu (`../xa-pico-gpu`, `docs/SPECIFICATION.md` there) is now the board
Kessel3D targets. tang-verilog was planned to provide 3D and a VDP, but the
Colorlight i9+ has its SDRAM's DQM tied to ground, so it cannot write single
bytes, and a VDP needs that. xa is 3D only. It is a 640×480, tile-based,
Voodoo1-class rasterizer. It takes triangles in screen coordinates and does
their edge and gradient setup itself, but nothing before that: transform,
lighting, clipping, projection, culling and sorting are all the host's job, as
they are for tang. Unlike tang, it can correct textures for perspective, so it
needs one thing that a projected vertex no longer carries: **w**.

ice-pico-gpu (iCESugar-Pro, ECP5) merged into the xa repository on 2026-12-12
(xa PR #15) as a second board for the same GPU: one shared `rtl/common/`, and
the **same 640×480 screen**, tiles, limits and SDRAM map. The 320×240 build
once planned for it was dropped. The boards differ only in the `CAPS` register
(0x48: bit0 bilinear, bit1 exact perspective mip derivatives; i9+ `0x03`,
iCESugar-Pro `0x00`) and in speed (62.5 vs 50 MHz). Kessel's words use
neither capability, so **both boards draw them identically**. So this is **one
backend for both boards**. It reads `CAPS` at start-up to report the board,
not to change what it emits.

xa now has `RECT` (0x24, xa PR #14): an axis-aligned rectangle, flat or
textured, binned and drawn like a triangle. Section 4 makes it the whole of
Kessel's 2D. 11.7 lists what is still to ask.

### 11.1 How xa differs from tang, as far as Kessel can tell

| | tang (today) | xa | Who absorbs it |
|---|---|---|---|
| Screen | 320×240 | 640×480 on both boards | backend: logical → device scale, `caps().scale` |
| Guard band | −512..+831 px | x −640..+1279, y −480..+959 device px = **−320..+639, −240..+479 logical** | **profile** (11.2.2) |
| Perspective | none (affine) | `TRI` bit6: per vertex `q = 1/w`, normalised so the largest in the triangle is 65535, and `s' = u·q`, `t' = v·q` | **trait**: `Vertex.w` (11.2.1); the backend does the rest |
| 2D | `FILL_RECT` | `RECT` (0x24): integer, inclusive corners, flat or textured; uv 10.6 at the first pixel's centre, du/dx and dv/dy in signed 1/1024 texel; clipped with uv advanced; no rotation | console: 2D as primitives (step 3); `Blit` is defined in these units |
| Last frame | — | a scene that doesn't clear draws over the *draw* buffer, two frames old | **asked of xa** (11.7) |
| Texture binding | `SET_TEX` takes effect immediately | a table of 64 entries, **read at `END_SCENE`**; rewriting an entry mid-scene changes earlier triangles | backend: one entry per (texture, bank) per scene; split the scene when the table is full (11.3.3) |
| 4bpp layout | 8×8 blocks, one word a row, texel 0 in `[31:28]` | the same (`tex_index` is the same formula) | nothing: a sprite tile is still one 8-word block |
| Transparent texel | CLUT colour `0x0000` | the same for CLUT and RGB565; ARGB1555/4444 only through an alpha test | backend: same CLUT rule as tang |
| Modulate | 128 = 1× | 128 = 1× (combiner off, state 0) | nothing |
| Blend | PS1's four equations, `TRI` flags | the same bits | nothing |
| Depth | 16-bit, `z < buf` | the same, and equal depths keep the earlier triangle | nothing |
| Fog | none on the GPU | a 64-entry table indexed by z, toward a colour, textured faces included | nothing yet: the engine keeps baking fog into vertices (11.4) |
| Texture memory | `0xA0000..0xE0000` | `0x140000..0x200000` (3 MiB), base a multiple of the size | backend |
| Writes | bytes are possible | **whole 32-bit words only** | backend: `UPLOAD` already is |
| Limits | 4,096 a scene, 1,024 a tile (32×32) | the same numbers. A tile is 32 *device* pixels, i.e. 16 logical | backend reports them |
| Link | — | HSTX ≈ 37 MB/s, ≈ 150k words a 60 Hz frame | backend reports words |

Apart from the last frame, which is a request to xa, everything below
"Perspective" in that table is either identical or the backend's own business.
Only the guard band and w reach the console's side of the boundary.

### 11.2 What changes at the boundary

#### 11.2.1 `Vertex` carries w

```rust
pub struct Vertex {
    /// Logical screen position, 12.4 pixels.
    pub x: i16,
    pub y: i16,
    /// Depth for the depth test, 0 at the near plane .. 65535 far,
    /// linear in 1/w. The console's definition, unchanged.
    pub z: u16,
    /// The projective w: view-space depth in the engine's units
    /// (VM units × 16). Always ≥ the near plane after clipping.
    pub w: u32,
    /// 128 = 1× on a textured face; the face's colour on an untextured one.
    pub rgb: [u8; 3],
    /// Texels, 10.6, as authored. Not divided by w.
    pub u: u16,
    pub v: u16,
}
```

**Why w and not q.** q is a device format. xa wants a 16-bit q normalised per
triangle so that the largest is 65535, and wants u·q / 2¹⁶ in place of u. A
different GPU would want a float, a per-scene scale, or nothing. w is the
geometric fact every one of those can be derived from, and the derivation is
plain integer arithmetic:

```text
w_min = min(w0, w1, w2)
q_i   = (65535 · w_min) / w_i          (≤ 65535, the largest is exactly 65535)
s'_i  = (u_i · q_i) >> 16,  t'_i = (v_i · q_i) >> 16
```

`gte` already has w: it is `p[2]` after clipping, which it divides by and
throws away in `project`. Passing it costs nothing and moves no GPU knowledge
into the engine.

**Why `z` stays.** Depth is the console's meaning ("near is 0, monotonic in
1/w, near plane at `lens`'s `near`"). If the backend derived z from w, it would
have to know the near plane, and two backends could disagree about what
occludes what. w is for interpolation only.

**What a backend without perspective does with w.** It ignores it and draws
affinely, which is what tang does today. It may instead subdivide in screen
space, which w makes possible: the backend can compute the correct u, v at a
split point without the engine. Either way the draw list is the same, which is
the minimum profile's rule.

**Constant w means affine.** A triangle whose three w are equal is
screen-linear, and a backend may draw it without perspective, saving the
`{q, z}` word on xa when depth is off too.

**Cost on the link.** For a Z-buffered textured face, xa's `{q, z}` word is
sent anyway, so perspective changes u, v into s', t' and adds **no** words.
Turning it on for every textured 3D face is free on HSTX.

**No per-vertex alpha.** xa has one; Kessel has no use for it. Per the growth
rules (section 7), the field arrives with the first console
feature that needs it, not because a GPU has the bits.

`Material` does not gain a perspective flag. Whether textures are corrected is
part of the picture, and a picture is a property of (ROM, backend).
`caps().perspective` says which kind of picture a backend draws.

#### 11.2.2 The guard band in the minimum profile shrinks to one screen each side

The profile asked for at least −480..+800 logical pixels. At xa's scale of two,
the hardware gives **−320..+639 × −240..+479**, so xa cannot be a Kessel3D
backend under the profile as it stands. There are two ways to fix that:

- **Shrink the profile** to "one screen beyond each edge": x −320..+639,
  y −240..+479 for the 320×240 Kessel3D screen. tang (−512..+831) contains it,
  and both xa boards share the band.
- Let the backend re-clip whatever goes past its band.

**Shrink the profile.** Clipping belongs in the engine. It clips in view space,
where every attribute interpolates exactly, and it cuts a shared edge from the
inside vertex so neighbouring faces agree. A second clipper in each backend
would be a second chance to crack a seam, and it would run in screen space,
where attributes only interpolate correctly *because* of w. A narrower band
costs a few more near-screen cuts. That is all.

This changes `gte`'s `GB_LO`/`GB_HI` (−480/800 → per-axis −320/639 and
−240/479) and the projection clamp. The change belongs in step 2 ("move the
leaks behind it"). It changes tang's words for any triangle that crosses the
old band but not the new one. If the parity scene has such a triangle, its CRC
is re-derived through tang's model in the same commit, and that commit says
so.

**Done (2026-12-13).** `GB_X` = −320..639 and `GB_Y` = −240..479, as clip
planes and as the projection clamp. The parity scene had such a triangle: its
CRC moved from `4326a16f` to `59939b14`, and tang-verilog's `gpu_model.py`
computes `59939b14` from the same words. On xa it is what put the floor and
sky of `games/gates.lua` back: under the old band, four of its triangles were
past xa's at 2×.

#### 11.2.3 `Caps`, filled in

| Field | tang | xa (i9+) | xa (iCESugar-Pro) |
|---|---|---|---|
| `device` (px) | 320×240 | 640×480 | 640×480 |
| `scale` (device / logical) | 1 | 2 | 2 |
| `max_texture` | 256 | 256 | 256 |
| `formats` | Indexed4 | Indexed4, Rgb565 (light) | same as xa |
| `perspective` | no | yes | yes |
| `textured_fog_color` | no | yes (unused, 11.4) | yes |
| `tris_per_scene` / `per_tile` | 4,096 / 1,024 | 4,096 / 1,024 | 4,096 / 1,024 |
| `texture_memory` (words) | 256 Ki | 768 Ki | 768 Ki (same map; only the first 8 MB of its 32 MB) |
| `CAPS` (0x48) | — | `0x03` | `0x00` (no bilinear, approximate mip derivatives; neither is used) |

`Caps` is information. The draw list does not read it, except for the atlas
helper, which sizes its pages by `max_texture`.

#### 11.2.4 `FrameStats` gains two counters

- `scene_splits`: how many times the backend had to end and restart a scene
  (11.3.3). Each split costs a tile write-back and read-back, about 300K clocks at
  VGA. An agent that sees a slow frame should be able to name the reason —
  a 2D frame of thousands of `pset`s will show up here.
- `persp_inexact`: triangles whose w ratio exceeds what the device corrects
  exactly. For xa that is 1:1,000 within one triangle (≈ 0.06 texel). They are
  still drawn; the count reports it.

### 11.3 The backend

#### 11.3.1 Words for one frame

```text
[UPLOAD …]                  deltas: changed sprite textures, atlas tiles, the light texture's dirty blocks
CLUT_WRITE 0, 256           the palette, keyed (11.3.4)
SET_TEX i, …                one per (texture or atlas page, bank) the scene uses, numbered 0..
BEGIN_SCENE clear|clearZ, clear  — or keep: start from the shown picture (11.7)
  TRI …                     in submission order: opaque, then semi far→near
  RECT …                    the 2D primitives, in call order: flat (fill) or bit1 (blit), no Z
  (light)                   the light texture or flat rects, modulating (11.7)
END_SCENE
SWAP
```

`SET_TEX` is written before the primitives that name it and is never
rewritten within a scene. Because the table is read at `END_SCENE`, every
primitive keeps the entry that was current when it was submitted, so a backend
does not need to group by texture. The console's order stands.

A fill's colour is the palette entry resolved to 565 here, at `end()`, with
the frame's final palette (section 3). It goes into `RECT` as a colour,
not through the CLUT, so no palette entry has to give up being opaque.

A `blit` becomes `RECT` with flags `Tex` (plus `Semi` if a later feature asks
for it). At scale 2 the corners become `2·x0` and `2·x1 + 1` (they are inclusive). `{v, u}` is `Blit`'s origin, and
`{dv/dy, du/dx}` its step, halved at scale 2. Four words for a fill, six for a
blit.

State 0 (all defaults) is all Kessel needs: no alpha test, no state blend,
modulate, Z writes on. Semi-transparency uses the `TRI` flags, as on tang. The
backend therefore sends no `SET_STATE` at all. If one is ever needed, it goes
in once at start-up, not per frame.

#### 11.3.2 A triangle

```text
flags = Z (3D faces) | Gouraud (if the vertices differ, or textured and not neutral)
      | Tex | Semi + equation | Persp (textured, Z, w not all equal)
xy    = (x, y) << 1                       12.4 logical → 12.4 device
rgb   = {0xFF, r, g, b}                   a is unused under state 0
{q,z} = (q from w, z)                     when Z or Persp
uv    = Persp ? (t', s') : (v, u)         after the wrap shift below
```

- **Wrap shift.** Device uv must lie in 0..1023.98 texels and wraps at the
  texture's size, so the backend subtracts a multiple of the width (and height)
  shared by the three vertices to bring the smallest to 0..size. Kessel's uv
  are already 0..0xFFFF, so this almost never fires. It is the device's rule,
  so it lives here.
- **Sub-pixel.** Doubling 12.4 snaps edges to 1/8 *device* pixel instead of
  1/16. That is invisible, and it is the honest consequence of "logical units";
  see 11.5.
- **A texture with no room** draws Gouraud and bare, as `gte::emit` does today.
  `tex_overflow` moves into the backend's `FrameStats` with the rest of the
  allocation.

#### 11.3.3 The texture table, and splitting a scene

Entries are allocated per scene from 0, one per distinct (texture, bank),
because the bank is the entry's CLUT offset. A 2D frame uses one entry per
(atlas page, bank) and one per font bank, so a busy frame needs a dozen, not
a hundred. A scene that needs a 65th entry, or would pass 4,096 primitives or
a tile's 1,024, is **split**:

```text
END_SCENE                       (with Z written back: BEGIN_SCENE bit2 on the first half)
BEGIN_SCENE  no clear, Z read   (bit1 off), bit2 on
  …continue in submission order, table entries reused from 0
```

Order, depth and blending all mean what they meant in one scene, because the
second half draws over the first half's finished pixels and reads its Z. Only
the cost changes, and `scene_splits` reports it. For 2D this is how the
uncapped primitive count is honoured. For triangles the profile keeps its
4,096, because that is the console's promise to the game, not the device's.

#### 11.3.4 Formats

| What | Form | xa format | Through |
|---|---|---|---|
| Sprite textures (3D faces) | keyed (nibble 0) | 4bpp, CLUT offset `bank·16` | the keyed CLUT: `16k` → `0x0000`, other blacks → `0x0020` (tang's `clut_from_palette`, moved here) |
| Sheet atlas pages, font | keyed | the same | the same |
| `fill` | opaque | `RECT` colour | resolved to 565 at `end()`, no CLUT |
| Light texture | opaque | RGB565 | not the CLUT; blended (11.7) |

Since 2D no longer goes through a texture of the whole screen, the one-CLUT
question (one palette read keyed for sprites and opaque for the 2D layer) is
gone. The CLUT is only ever read keyed, and an opaque colour never touches it.

Uploads are whole words, in xa's block order: 4×4 texels for 16bpp, 4×8 for
8bpp, 8×8 for 4bpp. A dirty rectangle is rounded out to blocks. No byte masks
are needed anywhere, which is the reason xa exists.

#### 11.3.5 The 2D screens on a 640×480 display

| Screen | At 2× | Device area |
|---|---|---|
| `Landscape320` | every rectangle doubled | 640×480, full |
| `Square240` | doubled, offset 80 px | 480×480, sides cleared |
| `Portrait320` | doubled and turned a quarter: fills transpose; blits read a **transposed atlas** | 640×480 |

`RECT` has no rotation, because u follows x and v follows y. A turned screen is
therefore the backend's own business. It keeps a second, transposed copy of
each atlas page and swaps the rectangle's axes. A transposed 4bpp tile is
still one 8-word block, so this costs memory and upload, not exactness.

A doubled rectangle with a halved step is exact for 1:1 blits: `du = 512` from
a texel's corner gives texel `t0 + (i >> 1)`.
`spr_scaled` is the exception (section 4).

#### 11.3.6 The software model

The model is a Rust port of xa's `tools/model/raster.py` and `gpu_model.py`,
under the same rule as tang's: every odd integer step mirrors theirs, and a
parity test pins its CRC to the one their model computes from the same words.

It ports **only what the backend emits**: flat and Gouraud shading, Z, the
four semi equations, 4bpp and RGB565 textures, nearest sampling, perspective
(the `RECIP` table and its 1st-order correction), `RECT` (`rect_setup`), the
kept-picture scene start, the light blend, `CLIP`, tiles and their limits,
and `FRAME_CRC`. Mipmaps, bilinear filtering, DXT1, ARGB formats, the
combiner, other `SET_STATE` blending and alpha test, fog and dither are
**not** ported. A word that uses them increments an
`unsupported` counter rather than drawing something approximate. The model's
contract is to match the board for the words the backend emits, not to be a
second implementation of xa.

Both boards are 640×480, so `device` is not a parameter. `CAPS` is, as in
xa's `Model(caps)`, but only bilinear and mip derivatives depend on it, and
neither is ported. One port therefore serves both boards, and the same words
have one CRC on both.

### 11.4 Deliberately not used yet

xa can fog textured faces toward a colour, filter, mipmap, and blend by state.
Kessel uses none of these, and per the minimum profile it gets nothing extra
until the *console* has a feature that needs one:

- **Textured fog toward a colour.** The engine keeps fogging textured faces
  toward black in the vertex colours. xa's fog table is indexed by z (which is
  linear in 1/w) while the engine's fog is linear in view depth. Matching them
  is a table the backend could build, but doing so would make the fog colour
  depend on the backend. That is a console decision for later, with
  `textured_fog_color` in `caps` already in place.
- **Bilinear filtering and mipmaps** would blur a 16-pixel sprite, which is the
  opposite of what a sprite is. If they are wanted, they should come as a
  per-texture material choice.

### 11.5 Open questions this backend raises

- **Presented size, and the reference.** `display()` is 640×480 on both
  boards, but `dim` (touch, every host's inverse blit) is the logical size.
  The earlier proposal, xa's model as a 320×240 build, went with that build
  (2026-12-12). Running the port at 320×240 anyway would model no board. The
  proposal now: **the PC keeps its logical-size picture**, so nothing in a
  host changes. xa's 640×480 picture is a board variant, checked against the
  board by level 2 and shown by `kessel shot --backend xa`. The 2D corpus test
  still needs no board. At scale 2, every 2D call except `spr_scaled` is
  exactly doubled, so the model's frame must equal the index rasterizer's
  frame doubled, on unlit frames without `spr_scaled`. Showing 640×480 live on
  the PC would need `present_size()` beside `screen_size()` in `VmConsole`, the
  ffi and both hosts' blits, and is not planned.
- **Sub-pixel precision.** If 1/8 device pixel ever shows (a slowly rotating
  thin edge), `Vertex` can move to 12.5. That fits in `i16` for the new guard
  band (−320·32..639·32) and costs tang one shift.
- **The perspective-ratio limit.** The near plane is 16 units, so a floor that
  runs to the horizon passes 1:1,000 within one triangle. `persp_inexact` will
  show how often. If it is often, the backend subdivides those triangles,
  which w also allows.

### 11.6 Order of work

**Stage 0, done (2026-12-13): `crates/xa` (`kessel-xa`) translates tang's
frame words into xa's**, so a Kessel3D game runs on the board before the trait
exists. It is what the RP2350 firmware (`firmware/`) sends. It does what the
encoder will do: doubled coordinates, uploads moved to xa's texture memory,
one table entry per binding a scene, the overlay as `RECT`s inside the scene
after the triangles, and a scene split at 4,096 primitives, 1,024 in a tile or
64 textures. What it cannot do is what tang's words do not carry: w, so
textures stay affine. Its check is xa's own model, not yet a parity CRC:
`tools/xa_render.py` draws a translated frame with `gpu_model.py`, and
`games/demo3d.lua` and `games/gates.lua` come out as the PC's picture at 2×.
Since 2026-12-15 it also draws on xa's 320×240 QVGA surface (`Mode::Qvga`,
where `CAPS` has it), at 1×, and there they come out pixel-identical to the
PC's picture. It also draws textured faces perspective-correct. Since step
1 of section 8 it is an `Accelerator` itself (`kessel_xa::Xa`, 2026-12-15):
it wraps `Tang`, takes each textured triangle's q from `Vertex.w` as it
passes, and translates tang's words with them; the firmware installs it in
the scene. Over a word dump, with no w, the translation still recovers q from
z (`65535 − z` is 1/w up to a constant), which is close but coarse far away.
The steps below replace its input, not its output.

1. Steps 1–2 of section 8, with the guard band of 11.2.2 and `Vertex.w` in the trait
   from the start. Any `Vertex` without w would be changed twice.
2. Step 3 of section 8 (2D as primitives), on `tang` with today's words,
   including the `spr_scaled` rule change (section 4), which changes the VM's
   own picture for scaled sprites and therefore `games/outrun.lua`'s frames. In
   parallel, the kept-picture start (11.7) lands in xa's specification and
   model.
3. The `xa` backend crate in this workspace: encoder, allocator, table and
   scene splitting, and the model subset (11.3.6). Its parity test uses words
   whose CRC was computed with xa's `gpu_model.py`, including a perspective
   scene, a split scene and a 2D frame (xa's `g17_rect` is a starting point). The corpus test of step 3 then runs
   against it at scale 2, against the doubled index picture (11.5).
4. `kessel shot --backend xa`. The `--words` header names the backend and the
   board (section 10).
5. Move the crate to `../xa-pico-gpu`, where the specification, the model and
   the encoder can change in one commit (section 5).

If step 3 needs a change in `kessel-vm` or in `gte` beyond what steps 1–2
already made, the trait is wrong, and that is the thing to fix.

### 11.7 What Kessel asks of xa

These are worded so that they pass section 7: another host could use them
unchanged, and none of them needs the word "Kessel".

- **Done: `RECT`** (0x24). It gives Kessel everything section 4 needs: flat
  and textured, keyed transparency through the same texel path, the same
  flags, in submission order with triangles, about 20 setup clocks against a
  triangle's 175, and one list entry. Its sampling rule is now `Blit`'s.
- **A kept-picture scene start**: a `BEGIN_SCENE` that loads each tile from the
  *displayed* surface (`FB_BASE`), not the draw surface. A scene that does not
  clear already loads its tiles, so this only adds another load address —
  what EGL calls a preserved buffer. Without it, `games/paint.lua` shows the
  frame from two frames ago.
- **A modulating blend with a gain**: `dst × src × 2^k`, k up to 2, for a light
  map where mid-grey is 1×. It is a state-blend factor ("2× source colour"),
  not a new pipeline stage. If it cannot be had, the backend uses two 2× passes
  and reports the cost.

Not asked: rotation in `RECT`. A turned screen is a transposed atlas in the
backend (11.3.5), and no 2D call rotates.
