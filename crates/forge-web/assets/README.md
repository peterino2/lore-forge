# Web UI assets

Served from memory under `/static/` (`src/pages/mod.rs` includes them at build time).

| File | What | Source | License | SHA-256 |
| --- | --- | --- | --- | --- |
| `app.css` | The stylesheet: the desktop client's pixel look (Sweetie 16 palette, VGA font) | written here | the project's | |
| `vga-8x16.ttf` | IBM VGA 8x16 (`AcPlus_IBM_VGA_8x16.ttf`) from The Ultimate Oldschool PC Font Pack v2.2 by VileR | copied from `desktop/vendor/fonts/`; originally <https://int10h.org/oldschool-pc-fonts/> | [CC BY-SA 4.0](vga-8x16-LICENSE.txt) | `57f71fe16b57b5bd24c4f49c3414b99d7f3a2481f77096ef1d491f916ce429a6` |
| `vga-8x16-LICENSE.txt` | The font pack's licence | the same | | `f50b4b5c45aa4096cd341b58b9390439fc5c27ea015262d381ad0c9d57a158de` |

`/licenses` shows the font's licence, linked from every page's footer. The content security
policy allows fonts from `'self'` only, so the font must stay served from here.
