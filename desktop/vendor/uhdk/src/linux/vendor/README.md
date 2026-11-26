# Linux ABI declarations

Only declarations, protocol XML, licenses, and generated protocol marshalling
code are vendored. No desktop library implementation or compiled library is
included. `manifest.json` records exact upstream URLs, source SHA-256 digests,
per-file digests, and the scanner version.

- Wayland 1.24.0: client/utility/EGL ABI headers and core XML. MIT license in
  `wayland/COPYING` and individual file notices.
- wayland-protocols 1.45: xdg-shell, xdg-decoration, viewporter, fractional-scale,
  cursor-shape, tablet descriptors, text-input-v3, xdg-foreign-v2, activation,
  toplevel icons, and pointer-constraints-v1.
  License in `wayland-protocols/COPYING` and each XML's copyright element.
- plasma-wayland-protocols revision `382dfabda886d3f2f5c067b22e5a22376685ba78`:
  KDE appmenu surface association; MIT license in `plasma-wayland-protocols/MIT.txt`.
- Khronos EGL-Registry revision `5961a7fe64cf8a126890ced6f13d69e0a1e1b83e`:
  EGL and platform ABI headers. Apache-2.0 text is in
  `khronos/LICENSE-2.0.txt`; copyright/SPDX and full MIT notices remain in the headers.

- libxkbcommon 1.11.0: keyboard and compose ABI declarations; MIT notices in
  `xkbcommon/LICENSE` and the headers.
- D-Bus 1.16.2: public ABI declarations; licenses in `dbus/COPYING`.

Upstream files are unmodified. `wayland-version.h` is produced by substituting
the release version into the upstream template. The D-Bus architecture header
is generated from its upstream template using fixed Linux integer widths and
the target compiler’s pointer size, rather than a build-machine configuration. The scanner generates client
headers and private descriptor C files. `private-symbols.h` gives the descriptors
UHDK-specific names at compilation, preventing collisions with other clients.

From the package directory:

```sh
python3 src/linux/tools/protocols.py --check
python3 src/linux/tools/protocols.py --verify-generation # needs scanner 1.24.0
python3 src/linux/tools/protocols.py --fetch             # restore pinned upstream files
python3 src/linux/tools/protocols.py --regenerate        # update generated files/hashes
```

Ordinary builds do not execute this tool. Dependency updates require deliberately
updating the source pins and file hashes, retaining license notices, and reviewing
the regenerated diff. `--fetch` verifies archive hashes before extracting only
explicitly listed members; it does not update pins or accept new checksums.
