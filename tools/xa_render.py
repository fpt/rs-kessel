#!/usr/bin/env python3
"""Draw xa words with xa-pico-gpu's own reference model, to a PPM.

  tools/xa_render.py FRAME.words OUT.ppm [XA_REPO]

FRAME.words is little-endian u32s (kessel-xa's translate_words example). The
model is ../xa-pico-gpu/tools/model/gpu_model.py, the one its RTL is checked
against, so this is what the board would show. The PPM is the surface on
display: 640x480, or 320x240 for words that select QVGA (translate_words
--qvga), before the board doubles it to HDMI. Prints the model's FRAME_CRC.
"""
import os
import struct
import sys
import zlib

words_path, out = sys.argv[1], sys.argv[2]
repo = sys.argv[3] if len(sys.argv) > 3 else os.path.join(os.path.dirname(__file__), "..", "..", "xa-pico-gpu")
sys.path.insert(0, os.path.join(repo, "tools", "model"))
import gpu_model  # noqa: E402

data = open(words_path, "rb").read()
words = list(struct.unpack(f"<{len(data) // 4}I", data))
m = gpu_model.Model()
m.run(words)
pix = m.displayed565()
w, h = gpu_model.screen_size(m.fb_qvga)
rgb = bytearray()
for p in pix:
    r, g, b = p >> 11, (p >> 5) & 63, p & 31
    rgb += bytes(((r << 3) | (r >> 2), (g << 2) | (g >> 4), (b << 3) | (b >> 2)))
with open(out, "wb") as f:
    f.write(b"P6\n%d %d\n255\n" % (w, h) + bytes(rgb))
print(f"{out}: {w}x{h}, error={m.error}, ppm crc32 0x{zlib.crc32(bytes(rgb)):08x}")
