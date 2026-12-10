# Accelerator boundary

**Status: the agreed direction (2026-12-10). Nothing here is implemented yet.**
It revises two decisions `CLAUDE.md` listed under Kessel3D as settled; section 9
names them, and `CLAUDE.md` now says the same.

Kessel3D today *is* tang-verilog's 3D GPU: the engine writes that GPU's command
words, and the picture comes from a bit-exact port of that GPU's reference
model. That was the right first step — it proved "the PC shows what the board
shows" — but it welds the console to one GPU's details, and there is now more
than one GPU (tang-tiny-gpu and ice-pico-gpu at 320×240, xa-pico-gpu at 640×480
with a different command set and memory map).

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
    fn palette(&mut self, colors: &[Rgb565; 256], transparent: &BitSet256);
    fn texture(&mut self, id: TextureId, desc: TextureDesc);
    fn update(&mut self, id: TextureId, rect: Rect, pixels: &[u8], mask: Option<&[u8]>);
    fn invalidate(&mut self);            // the device lost its memory

    // A frame.
    fn begin(&mut self, clear: Rgb565);
    fn tri(&mut self, v: &[Vertex; 3], m: Material);
    fn end(&mut self) -> FrameStats;     // draws and presents

    // The result.
    fn words(&self) -> &[u32];           // what a board would be sent
    fn display(&self) -> Option<&[u16]>; // pixels, when the backend can model them
}
```

- **Units are Kessel's.** A `Vertex` is in logical screen pixels with 4
  fraction bits, depth 16-bit, texture coordinates in texels with 6 fraction
  bits. These happen to be tang's formats; they stay because they are good
  fixed-point choices, not because a GPU uses them. A backend for a 640×480
  device scales by two.
- **`Material` is what a face means, not how a GPU says it**: texture handle,
  sprite bank, Gouraud or flat, depth test, and one of the four PS1 blend
  equations. A backend maps the equation to `TRI` flags or to a state word.
- **Transparency is explicit, and the console may say it either way.** A
  texture is transparent where the console says so, in one of two forms:
  - **keyed** — by value: palette entries marked transparent (a sprite's
    nibble 0, today's every `16k`);
  - **masked** — by position: one bit per pixel beside the pixels (`update`'s
    `mask`), whatever colour is underneath.

  Both mean the same thing to a `Material`: that pixel is not drawn, and writes
  no depth. Which one an accelerator *has* is not the console's concern. A
  backend converts to what its device takes — a key colour (`0x0000`, with real
  black nudged), a 1-bit alpha format, a block format with a transparent code —
  and converts either console form to it. An accelerator needs only one
  mechanism; a backend that has both picks the cheaper per texture.
- **Order is submission order.** The engine keeps sorting semi-transparent
  faces far to near; a backend draws what it is given, in order.
- **`caps` covers** logical size, maximum texture side, texture formats,
  triangles per frame, and whether textured faces can fog toward a colour.
  `FrameStats` covers what was dropped and how many words the frame took, so
  "the limits are reported, not hidden" survives — the numbers just come from
  the backend instead of from constants.

### Minimum profile

Capabilities must not change the draw list, or two backends would disagree
about what the *console* did. So Kessel3D states what it requires and clips to
that, whatever a backend could do beyond it:

- guard band at least `-480..+800` logical pixels around a 320×240 screen
- 4,096 triangles a frame
- 4bpp indexed textures, sides 8..256, through a 256-entry palette
- transparency, keyed and masked (the backend may implement both with one
  device mechanism)
- the four blend equations, a 16-bit depth buffer, flat and Gouraud shading
- a rewritable texture the size of the screen, 8-bit indices through the
  palette as the console sees it (the 2D layer; the backend may split it and
  may convert it to direct colour)

A backend that cannot meet the profile is not a Kessel3D backend. A backend
that exceeds it gets nothing extra until the *console* grows a feature that
needs it, and then the profile grows with it.

## 4. The overlay, as a texture

The 2D API on Kessel3D stays what it is: an overlay, drawn by the ordinary 2D
rasterizer into an index layer. What changes is how it reaches the screen.

Today `scene3d.rs` sends it as runs of `FILL_RECT` — a 2D command the
accelerator must have. Instead:

1. The console owns the overlay as a **masked texture it updates**: the index
   layer is the pixels, `drawn` is the mask, and `update` carries the frame's
   dirty rectangle. Nothing about the layer changes to suit a device — all 256
   colours stay usable, and a drawn colour 0 stays a drawn pixel.
2. After the scene's triangles it submits **quads** — pairs of triangles, depth
   test off — that cover the overlay's drawn area.

The accelerator then needs no 2D commands at all, only what it already has for
3D: textures that can be rewritten, and textured triangles with transparency.
"Dynamic texture" is a mechanism any host could use; "HUD" is not.

This is a helper on the console side (`overlay.rs`), written against the trait,
and it handles two things:

- **Size.** 320×240 does not fit a 256-pixel texture. The helper splits by
  `caps().max_texture`, so a backend sees only textures it can hold.
- **Fill cost.** A full-screen quad costs a full screen of pixels even where it
  is transparent — about 30% of a 60 Hz frame on xa-pico-gpu at 640×480. The
  helper tracks which 32×32 cells the 2D API touched and emits quads for those
  cells only.

How the mask reaches the device is the backend's choice (section 3,
*Transparency*). On a device with only a key colour, that is direct RGB565 with
undrawn pixels set to the key; with a 1-bit alpha format, that; with indexed
textures and a spare palette entry, that. The overlay is the first masked
texture, not a special case: a game-visible masked texture later would take the
same path.

### The 2D screens, the same way (decided 2026-12-10)

On a board whose FPGA is a 3D accelerator and nothing else, the three 2D
screens (`Square240`, `Portrait320`, `Landscape320`) reach the display by the
same mechanism: **the console draws, the accelerator shows.**

- The VM's own 2D rasterizer draws the 8-bit index framebuffer on the host, as
  it does on the PC. Nothing about the 2D API changes.
- The framebuffer is a texture the console updates — unmasked, every pixel
  drawn — read through the palette.
- A frame is a scene with no 3D in it: quads that cover the screen, depth test
  off, then present. A 2D screen is a Kessel3D frame with an empty scene and an
  opaque layer.

What this buys:

- **The 2D picture is the console's alone.** The accelerator copies it 1:1, so
  there is nothing to keep bit-exact between a 2D rasterizer in Rust and one in
  RTL. Every rule that had to be written into a GPU's specification for
  Kessel's sake — how `spr_scaled` picks texels, `hspan`, the 2D light layer,
  the 8-bit surface itself (tang-tiny-gpu's K1–K5a) — stops being the
  accelerator's business. A new 2D feature is a change in this repository only.
- **Palette semantics hold.** The layer stays indices until it is shown, so
  `pal()` after drawing, and a frame that draws over the last one without
  `cls`, mean what they mean on the PC.
- **One path.** Overlay and 2D screen differ by a mask and by what is under
  them; the splitting helper and the backend's conversion are shared.

What it asks of an accelerator: a rewritable texture, and a textured quad.
Indexed 8-bit textures through a 256-entry palette are the cheap form (one byte
a pixel on the link); a device without them gets direct colour from the
backend, converted on the host. A side over `caps().max_texture` is split by
the helper (320 = 256 + 64); `Portrait320` on a landscape display is the same
quads with the texture turned; `Square240` leaves the sides clear.

Rejected: turning 2D calls into the accelerator's primitives (`spr` and `map`
as textured quads, `rect` as flat ones). It looks more like acceleration, and
it does not fit what the 2D API means:

- the accelerator writes colours, not indices, so the palette would apply when
  a pixel is drawn rather than when it is shown;
- a tile-based, double-buffered device has no "last frame's picture" to draw
  over;
- `pset` and small rects pass a scene's primitive limit quickly — a 40×30 map
  alone is 1,200 quads;
- scaling and edge rules would have to match the device's, which is the leak
  this design exists to close.

A screen where the *accelerator* owns layers and sprites — background planes,
scaled and rotated sprites, blending — would be a new kind of screen with its
own meaning, not a backend for the existing 2D API. It is not planned.

Costs, estimated and not yet measured:

- **Link**: a full 320×240 layer is 77 KB; at 60 fps, 4.6 MB/s — about an
  eighth of HSTX's 36.9 MB/s, less with dirty rectangles.
- **Fill**: one screen of textured pixels at 1:1, read in order. Far less than
  a 3D scene.
- **Host**: the 2D rasterizer now runs on the RP2350 every frame. Whether it
  holds 60 fps beside the VM and audio is the number to measure first
  (section 10).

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
2. **Move the leaks behind it**: texture addresses, the block-order assumption,
   the CLUT nudge, the limit constants, the guard band (replaced by the minimum
   profile). Same words, same pixels.
3. **Overlay as a texture.** The words change; the pixels must not. The parity
   scene gains an overlay so this is pinned.
   Then the 2D screens through the same path (section 4): an unmasked layer
   over an empty scene. The backend's picture must equal the 2D rasterizer's
   own, pixel for pixel through the palette — a test that needs no board.
4. **Level-1 checksum** in the observation record and in `kessel shot`.
5. **Split the crate**: `tang` becomes its own crate in this workspace, then
   moves to the accelerator's repository once that side wants it.
6. **A second backend** (xa-pico-gpu). This is the test of the design: it should
   need no change in `kessel-vm` or in `gte`.

Steps 1–4 are in this repository only and change nothing on any board.

## 9. What this revises

From `CLAUDE.md`, *Kessel3D*, "decisions that should not be re-litigated":

- *"The rasterizer is a port of `raster.py` and `gpu_model.py`, and stays one."*
  Still true of the code — but the code moves to a backend crate, and staying a
  port becomes that crate's rule (section 5).
- *"The 2D API is an overlay … sent over the scene as `FILL_RECT` runs."* Still
  an overlay; no longer `FILL_RECT` (section 4).

Added there: transparency is the console's to state, keyed or masked, and a
backend converts (section 3).

Unchanged: integers only, `no_std`, no dependencies; a texture is a sprite;
uploads are deltas and the cache is derived state; 16-bit angles; limits are
reported.

"Textured faces fog toward black" becomes a capability rather than a rule — but
the console keeps today's behaviour until it decides otherwise, so that the
draw list does not depend on the backend (section 3, *Minimum profile*).

## 10. Open questions

- **The cost of a masked texture on a keyed device.** Converting the overlay to
  direct RGB565 is 2 bytes a pixel and a palette lookup per pixel on the host,
  every frame the layer changes. Whether that is cheap enough on an RP2350, or
  the backend should prefer an indexed form when the layer uses under 256
  colours, is to be measured.
- **The 2D rasterizer's cost on an RP2350.** With the 2D screens drawn on the
  host (section 4), a full frame of `map` + `spr` + `text` at 320×240 has to
  fit in a 60 Hz frame beside the VM and audio. Unmeasured; it decides whether
  the layer needs dirty-rectangle tracking in the rasterizer or only in the
  upload. RAM too: the layer is 77 KB of the Pico 2's 520 KB.
- **The palette on the device.** The 2D layer uses all 256 entries with none
  transparent; sprite textures in a 3D scene use the same palette with every
  `16k` transparent. A device with one CLUT and a key colour cannot hold both
  readings at once, which matters for the overlay on Kessel3D (already masked,
  so the backend converts) and not for a pure 2D screen. To be checked against
  each backend's formats.
- **Logical size on a 640×480 device.** Doubling coordinates is not the same
  picture as a doubled 320×240 frame: edges and texture steps are finer. Either
  that is simply what that backend's picture is, or Kessel3D gains a
  640×480 screen and the profile says so.
- **The reference backend.** Which one the PC shows by default, and whether
  `kessel run` / `kessel shot` take a `--backend`.
- **`kessel shot --words`.** It dumps a backend's words; the file needs to say
  whose they are.
- **Where a backend crate lives and how it is versioned** once it leaves this
  workspace (git dependency on the accelerator's repository, or a published
  crate).
- **Running the VM on an RP2350** is a separate piece of work — `kessel-vm`
  depends on `std` (`serde`, `parking_lot`, files, the assembler, an `f64`
  sine in `device.rs`). This design only makes sure the 3D half is ready for it.
