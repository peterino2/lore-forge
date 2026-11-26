#!/usr/bin/env python3
"""Maintainer-only generation/checking of the Linux menu's 16px Roboto bitmap.

Ordinary builds embed the checked-in bytes. Generation needs Pillow/FreeType
from the optional shell.nix and downloads only checksum-pinned font sources.
"""
import argparse
import hashlib
import io
import json
from pathlib import Path
import struct
import urllib.request

ROOT = Path(__file__).resolve().parents[1] / 'font'


def digest(data):
    return hashlib.sha256(data).hexdigest()


def generate(manifest, font_path):
    import PIL
    from PIL import Image, ImageDraw, ImageFont, features
    versions = {'pillow': PIL.__version__, 'freetype': features.version('freetype2')}
    if versions != manifest['rasterizer']:
        raise SystemExit('Use the pinned shell.nix rasterizer: ' + str(manifest['rasterizer']))
    source = manifest['sources'][0]
    data = Path(font_path).read_bytes() if font_path else urllib.request.urlopen(source['url'], timeout=30).read()
    assert digest(data) == source['sha256'], 'Font source checksum differs'
    font = ImageFont.truetype(io.BytesIO(data), manifest['size'], layout_engine=ImageFont.Layout.BASIC)
    # Explicit variation axes: regular weight and normal width, in font order.
    axes = font.get_variation_axes()
    font.set_variation_by_axes([400 if a['name'] == b'Weight' else 100 if a['name'] == b'Width' else a['default'] for a in axes])
    codepoints = list(range(32, 127))
    records = bytearray(12 * len(codepoints))
    streams = bytearray()
    for index, cp in enumerate(codepoints):
        character = chr(cp)
        x, y, right, bottom = font.getbbox(character, anchor='ls')
        width, height = right - x, bottom - y
        image = Image.new('L', (width, height))
        if width and height:
            ImageDraw.Draw(image).text((-x, -y), character, font=font, fill=255, anchor='ls')
        advance = int(font.getlength(character) + .5)
        samples = [(value + 8) // 17 for value in image.tobytes()]
        samples += [0] * (len(samples) % 2)
        nibbles = bytes(samples[i] | samples[i + 1] << 4 for i in range(0, len(samples), 2))
        encoded = zero_rle(nibbles)
        offset = 8 + len(records) + len(streams)
        assert offset <= 0xffff and len(encoded) <= 0xffff
        struct.pack_into('<HHHBBbbBB', records, index * 12, cp, offset, len(encoded), width, height, x, y, advance, 0)
        streams += encoded
    fallback = codepoints.index(ord('?'))
    result = b'FAP1' + struct.pack('<HH', len(codepoints), fallback) + records + streams
    assert len(result) <= 0xffff
    return result


def zero_rle(data):
    result = bytearray()
    index = 0
    while index < len(data):
        zero = data[index] == 0
        length = 1
        while index + length < len(data) and (data[index + length] == 0) == zero and length < 128:
            length += 1
        result.append((0x80 if zero else 0) | (length - 1))
        if not zero:
            result += data[index:index + length]
        index += length
    return result


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    mode = parser.add_mutually_exclusive_group(required=True)
    mode.add_argument('--check', action='store_true')
    mode.add_argument('--regenerate', action='store_true')
    mode.add_argument('--verify-generation', action='store_true')
    parser.add_argument('--font', help='Use a local copy of the pinned TTF')
    args = parser.parse_args()
    manifest = json.loads((ROOT / 'manifest.json').read_text())
    if args.regenerate or args.verify_generation:
        data = generate(manifest, args.font)
        if args.verify_generation:
            assert data == (ROOT / 'roboto-16.fontatlas').read_bytes(), 'Generated bitmap differs'
        else:
            (ROOT / 'roboto-16.fontatlas').write_bytes(data)
            manifest['generated'] = {'roboto-16.fontatlas': digest(data)}
            (ROOT / 'manifest.json').write_text(json.dumps(manifest, indent=2) + '\n')
    for filename, checksum in manifest['generated'].items():
        assert digest((ROOT / filename).read_bytes()) == checksum, filename
    assert digest((ROOT / 'OFL.txt').read_bytes()) == manifest['sources'][1]['sha256']
    print('Pinned Roboto bitmap and license verified.')


if __name__ == '__main__':
    main()
