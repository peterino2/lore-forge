#!/usr/bin/env python3
"""Check a portable Linux executable's loader, imports, and glibc symbol floor."""
import argparse
from pathlib import Path
import re
import subprocess

parser = argparse.ArgumentParser(description=__doc__)
parser.add_argument('binary', type=Path)
parser.add_argument('--glibc', default='2.35', help='maximum allowed glibc symbol version')
args = parser.parse_args()


def readelf(*options):
    return subprocess.check_output(['readelf', '--wide', *options, str(args.binary)], text=True)


program = readelf('-l')
dynamic = readelf('-d')
versions = readelf('--version-info')
symbols = readelf('--dyn-syms')
assert '/nix/store/' not in program + dynamic, 'Nix path in runtime loader or dynamic section'
assert 'Requesting program interpreter: /lib' in program, 'Expected a conventional Linux loader'
needed = re.findall(r'\(NEEDED\).*?\[(.*?)\]', dynamic)
assert needed, 'Expected dynamic libc for runtime desktop library loading'
for name in needed:
    assert not re.search(r'wayland|EGL|libGL|xkbcommon|dbus|decor', name), name
for line in symbols.splitlines():
    if ' UND ' in line:
        assert not re.search(r'\b(?:wl_|xdg_|egl|xkb_|dbus_)', line), line
floor = tuple(map(int, args.glibc.split('.')))
required = [tuple(map(int, v.split('.'))) for v in re.findall(r'Name: GLIBC_([0-9.]+)', versions)]
assert required and max(required) <= floor, required
print(f'{args.binary}: PASS; imports={needed}; maximum glibc symbol={".".join(map(str, max(required)))}')
