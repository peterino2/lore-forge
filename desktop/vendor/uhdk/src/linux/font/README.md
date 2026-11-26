# Linux menu bitmap

`roboto-16.fontatlas` contains Roboto Regular rasterized at 16 pixels, with 4-bit
antialiased coverage. It is embedded into the Linux backend; no font parser,
font discovery, image decoder, runtime allocation, or runtime rasterizer is
linked into UHDK. Each glyph is decoded directly while it is drawn.

Coverage is printable ASCII. Other codepoints use `?`; broader coverage is
intended to come from optional Unicode font packages. There is no shaping, bidi,
kerning, or combining-mark placement. Larger output scales enlarge the bitmap;
they do not rerasterize the font. This is an intentionally fixed, small menu font.

The source is the unmodified Google Fonts Roboto variable TTF, pinned in
`manifest.json`, with weight 400 and width 100. The generated bitmap is a font
derivative distributed under the accompanying SIL Open Font License (`OFL.txt`).
The TTF is downloaded only for maintainer regeneration and is not shipped here.
The Python generator rasterizes the TTF and writes the packed `.fontatlas`
directly, with no intermediate file format or separate packing tool.

Binary format, little-endian: `FAP1`, u16 glyph count, u16 fallback glyph index,
then sorted 12-byte records (u16 codepoint, u16 absolute data offset, u16 data
size, u8 width/height, i8 x/y bearing relative to the baseline, u8 advance, one
reserved byte). Row-major coverage uses two 4-bit samples per byte, low nibble
first. A byte with its high bit set encodes 1–128 zero bytes; otherwise it gives
the number of following literal bytes. The low seven bits hold length minus one.

To check the bundled bitmap or regenerate it:

```sh
python3 src/linux/tools/bitmap-font.py --check
# Optional nix-shell provides pinned Pillow/FreeType:
python3 src/linux/tools/bitmap-font.py --verify-generation
python3 src/linux/tools/bitmap-font.py --regenerate
```

Source URLs/checksums, rasterizer versions and output checksum are recorded in
`manifest.json`. Normal builds require only the checked-in bitmap and Zig.
