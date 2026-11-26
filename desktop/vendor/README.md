# Vendored dependencies

All are unmodified copies, exported with `git archive` from the owner's UHDK repository
(`~/git/uhdk-internal`) at commit `19b892fa28e849090400f8b54985e440bc4a10c1` (2026-11-25).

| Path | What | Upstream | License | Checksums |
| --- | --- | --- | --- | --- |
| `uhdk/` | The UHDK package: windows, OpenGL, tray, menus | `uhdk/` in that repository | [MIT](uhdk/LICENSE) | [uhdk.SHA256SUMS](uhdk.SHA256SUMS) |
| `imgui/` | Dear ImGui `v1.92.9b-docking` (`b48d1af`) with its OpenGL 3 backend, as UHDK vendors it | `examples/vendor/imgui/` there; originally <https://github.com/ocornut/imgui> | [MIT](imgui/LICENSE.txt) | [imgui/SHA256SUMS](imgui/SHA256SUMS) (upstream's) |
| `fonts/` | IBM VGA 8x16 (`AcPlus_IBM_VGA_8x16.ttf`), the GUI's font, from The Ultimate Oldschool PC Font Pack v2.2 by VileR | `examples/vendor/` there; originally <https://int10h.org/oldschool-pc-fonts/> | [CC BY-SA 4.0](fonts/oldschool-pc-fonts-LICENSE.txt) | below |

| `fonts/` file | SHA-256 at import |
| --- | --- |
| `AcPlus_IBM_VGA_8x16.ttf` | `57f71fe16b57b5bd24c4f49c3414b99d7f3a2481f77096ef1d491f916ce429a6` |
| `oldschool-pc-fonts-LICENSE.txt` | `f50b4b5c45aa4096cd341b58b9390439fc5c27ea015262d381ad0c9d57a158de` |

The font is compiled into `forge-desktop` (`gui/src/embedded.cpp`), so its licence travels
with the binary: `forge-desktop --licenses` prints it with the MIT notices of Dear ImGui, UHDK
and glad.

`../gui/uhdk_imgui/` holds UHDK's example ImGui platform backend (`examples/imgui_impl_uhdk.*`
and `examples/UhdkPayload.hpp` from the same commit, MIT). It lives with the GUI because it is
example code that we may adapt; record any change there.

| File | SHA-256 at import |
| --- | --- |
| `imgui_impl_uhdk.h` | `d93be8056c2759bcd2242776c20cd19b3a7fe5545aa1e9ebccee55ca73b7445a` |
| `imgui_impl_uhdk.cpp` | `3ba5041fad5189a2422d22318516e0c92fcff7a2e183472dd10894c615d9e001` |
| `UhdkPayload.hpp` | `83864a4c00a338ddc87b9836b523d5032be71c41d65b1fc41c9e2a05fcfdeaf6` |

## Updating

Export the new commit the same way, replacing the directory whole, and regenerate the
checksums:

```sh
git -C ~/git/uhdk-internal archive <commit> uhdk | tar -x --strip-components=1 -C desktop/vendor/uhdk
(cd desktop/vendor/uhdk && find . -type f -print0 | sort -z | xargs -0 shasum -a 256 > ../uhdk.SHA256SUMS)
```

Then update the commit above. UHDK is unreleased, so read its changes to the public header
`include/uhdk.h` before updating.
