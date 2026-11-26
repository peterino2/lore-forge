# Linux Wayland preview

The first implementation targets KDE Plasma Wayland using standard protocols.
It implements window creation/destruction, titles, parent relationships, size
constraints, maximize/fullscreen/minimize requests, show/hide, close requests,
logical/pixel metrics, EGL desktop OpenGL, and local POSIX file references.
Keyboard/pointer input, cursor shapes, XKB composition, text-input-v3 IME,
clipboard, incoming file drops, portal dialogs/URLs/preferences, activation,
application icons, inotify file watches, Plasma app/window menu export, and
software-rendered context menus and StatusNotifier tray icons are also implemented.

A cursor-theme fallback, library-rendered client-side decorations, and X11
remain unsupported. Applications can disable native decoration and render their
own chrome. Protocol tests cover IME batching; a live Fcitx/IBus CJK
session and other desktops still need qualification. Missing optional protocols
or libraries disable their features without a desktop-name whitelist.

## Build and run

Normal builds require only Zig 0.17.1 on a glibc Linux target:

```sh
zig build
zig build check
zig build test
zig build -Dshared=true
```

These commands do not download dependencies or run Python, a protocol scanner,
pkg-config, Nix, or an external C compiler. Zig compiles the checked-in protocol
C files and translates the private headers at build time.

At runtime, UHDK opens `libwayland-client.so.0`. OpenGL also needs
`libwayland-egl.so.1`, `libEGL.so.1` and a working system graphics driver.
Keyboard layout/text processing needs `libxkbcommon.so.0`. Portal services need
`libdbus-1.so.3`, a session bus, and the desktop portal frontend/backend.
Missing EGL disables the OpenGL capability without preventing window creation.
No desktop libraries are linked or bundled. EGL 1.5 and desktop GL 3.3 core are
required for graphics; there is no OpenGL ES fallback. A non-null capability
means the mechanism is available, not that every context creation must succeed.

`AUTO` selects Wayland; explicit X11 requests return `UNSUPPORTED`. Before a
successful run, the Linux backend query returns `AUTO` and all capabilities are
false. Startup discovers the registry before `uhdk_open` returns. The protocol
handshake and initial window configure have five-second deadlines. Display
failure requests shutdown and cancels pending work; it never switches backends.

## NixOS development

NixOS does not normally expose every desktop library through the conventional
runtime linker search path. The optional package-owned shell supplies the pinned
scanner, Python, clang-format and runtime library paths:

```sh
nix-shell
# Run a native application from this shell.
zig build
```

Zig 0.17.1 should already be on PATH. The shell is optional for compilation.
Its nixpkgs revision and source hash live in `nix/pkgs.nix`. It also supports
maintainer [header/protocol refreshes](vendor/README.md). Running packaged apps
on NixOS should use the application's normal Nix wrapper and graphics setup.
UHDK first loads library SONAMEs, then checks the stable system profiles
`/run/current-system/sw/lib` and `/run/opengl-driver/lib`; it does not search
arbitrary Nix store directories or embed store paths.

## Portable executables

An executable built for the native NixOS target can name a Nix store loader.
For distribution on conventional glibc systems, build the application explicitly
for the chosen baseline, for example:

```sh
zig build -Dtarget=x86_64-linux-gnu.2.35 -Dcpu=baseline -Doptimize=safe
python3 src/linux/tools/audit-elf.py /path/to/application
```

The audit checks the executable's ELF interpreter, runtime dependencies and
required glibc symbol versions. This is not a substitute for running the artifact
on each supported distribution/driver. The current acceptance environment is
NixOS with Plasma 6.5.6 and Mesa 25.2.6; other systems are not runtime-qualified.

## Window and GL semantics

- A decorated window requires xdg-decoration server-side mode. A compositor that
  lacks it returns `UNSUPPORTED`; a libdecor adapter is future work. Undecorated
  windows remain possible, and `uhdk_window_set_style` can switch the
  decoration request at runtime. No desktop-name checks or Qt/KDE linkage are used.
- The application ID is copied from `uhdk_options` and sent as the xdg-toplevel
  app ID. Applications own their desktop-file and icon installation.
- `uhdk_open` returns a primary window with visibility requested;
  `uhdk_window_create` returns an additional hidden native window. Showing
  requests mapping; the first committed buffer supplies its content. `visible`
  is the application's show/hide intent, not proof that the compositor displays it.
- Size/state commands acknowledge submission. Confirmed geometry and focus arrive
  through metrics. Wayland cannot report minimized state, force focus, or directly
  undo minimization. Metrics expose known resizing and (xdg-shell v6+) suspension
  observations. Suspension is a rendering hint, not minimized/occluded state;
  those two observation bits remain unset. Advertised unsupported window-manager
  requests complete with `UNSUPPORTED`; older protocol versions remain best effort.
  Activation requests use a launch token or a recent focused
  input serial; the compositor can decline to focus the window.
- Fractional scale uses fractional-scale-v1 plus viewporter; otherwise preferred
  integer buffer scale is used when wl_surface v6 is available. Older compositors
  without those mechanisms currently use scale 1. Fractional/mixed-DPI behavior
  still needs runtime validation.
- Native requests, protocol dispatch and application GL work run on OS main.
  The session frame boundaries release GL ownership before pumping native work.
  File execution/watch preparation use an independent internal worker. Long
  application updates delay native dispatch; there is no attached render thread.

- Hiding replaces the EGL presentation surface so an outstanding frame callback
  cannot hang remapping. The GL context and its application-owned resources
  survive. Hidden windows still receive events; `uhdk_end_frame` does not present
  iterations whose `frame.drawable` is false.
- In GL sessions, the context is current after `uhdk_open` and between iterations
  until `uhdk_close`. Create and destroy GL resources on OS main, including
  before the first frame and after the loop. `uhdk_next_frame` releases GL
  ownership while pumping native work and restores it before returning. Draw
  to the window only when `frame.drawable` is true, and pair each successful
  `uhdk_next_frame` with `uhdk_end_frame`. Framebuffer dimensions describe the
  presentation target; applications own their viewport and rendering resources.

## Input and desktop services

- One active seat owns keyboard, pointer, and clipboard state. The keyboard uses
  the compositor's XKB layout/masks, USB HID physical usages, client-side repeat,
  and locale-aware compose tables. Raw events use the post-event modifier mask;
  text lookup retains the pre-event state for latched modifiers. A Wayland sync
  boundary flushes keys without modifier changes. Focus loss releases tracked
  keys and stops repeat.
- Text input uses text-input-v3 when available and local XKB composition for
  forwarded keys. IME batches retain their surrounding-text revision and UTF-8
  offsets until `done`. Surrounding text is cropped to the protocol's 4000-byte
  limit; selections too large to fit disable surrounding-text edits for that
  snapshot. Ctrl editing shortcuts produce native edit events, including word
  deletion, paragraph/page navigation, Backtab, Shift+Enter, and menu-independent
  clipboard actions. Shift extends only movement; Alt/Super combinations are left
  to text/layout or desktop handling. Document/selection-changing commands retire
  old IME snapshot serials, and an acknowledged snapshot publishes the new basis.
  Escape first cancels composition before becoming an application action.
- Pointer motion, buttons, wheel/touchpad frames and cursor-shape-v1 are supported.
  Capture acknowledges Wayland's implicit button grab during a selection drag;
  requests without a held button/focused pointer are ignored at native dispatch.
  The last button release or focus loss restores normal mode. Confinement uses
  pointer-constraints-v1 when `UHDK_CAP_POINTER_CONFINEMENT` is available. It
  requires a visible window with keyboard/pointer focus and uses the complete
  content input region, including after resizing. `POINTER_MODE_CHANGED` reports
  actual activation; the compositor may defer or decline it. Focus loss, hiding,
  minimization, seat loss, or compositor cancellation also cancels pending
  confinement. Applications must explicitly request it again. There is no pointer
  lock, relative motion, touch, tablet, or themed-cursor fallback yet.
- Clipboard writes require keyboard focus and a triggering input serial. They
  never wait for an unrelated future key. Reads negotiate UTF-8/plain text,
  enforce the caller's byte limit without truncation, and reject invalid UTF-8.
  Transfers use nonblocking reads/writes with ten-second deadlines and preserve
  source/offer ownership across cancellation and selection changes. Incoming
  drops accept local `text/uri-list` files using copy-only negotiation, bounded
  to 16 MiB. Remote/KIO URIs are not local file references.
- File dialogs and URL opening use `org.freedesktop.portal.Desktop`, never KDE's
  backend service directly. Dialogs export their parent through xdg-foreign-v2,
  support filters, initial directories, suggested names and multiple selection.
  A private D-Bus connection subscribes before submission, correlates early
  responses, closes cancelled requests, and handles portal-owner changes.
  Portal discovery is asynchronous, so its capability can appear after `uhdk_open` returns.
  Connection/method setup is bounded; human interaction has no timeout. URL
  handoff includes an activation token when recent focused input permits it.
- Portal Settings supplies appearance, contrast and reduced-motion preferences
  and live changes. Unknown/unavailable values retain neutral defaults. See the
  [Settings contract](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Settings.html)
  and [request lifecycle](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.Request.html).
- Icons use xdg-toplevel-icon with square, premultiplied ARGB shared-memory
  buffers; rectangular public images receive transparent padding. App IDs and
  installed desktop entries still govern normal desktop application identity.
- Plasma app/window menus use `com.canonical.dbusmenu` on the session bus and
  KDE's `org_kde_kwin_appmenu_manager` surface association. `APP_MENU` appears
  after bus discovery when the compositor offers that protocol; it does not
  promise a visible panel widget. Configure Plasma's Global Menu widget or an
  application-menu titlebar button to display the export. No Qt or libdbusmenu
  dependency is required. Other desktops can use this adapter if they implement
  the same protocols; otherwise the menu capability remains false.
- An app menu supplies each window's default. A window menu overrides it;
  clearing the override restores the default. New windows inherit the app menu.
  Attachments retain the menu tree after callers release their references.
  Each replacement has a new object path; stale calls cannot activate a new
  menu. Enabled/checked changes are signalled to consumers, and disabled parents
  block their descendants. Labels are literal UTF-8, with mnemonic markers
  escaped. The current API has no separate checkable/radio or RTL setting.
- Tray icons use `org.kde.StatusNotifierWatcher`/`org.kde.StatusNotifierItem` and
  the same D-BusMenu exporter. They do not require KDE's Wayland appmenu protocol.
  A compatible StatusNotifier host is required (for example Plasma's tray or a
  configured Waybar tray); desktops without one report `UHDK_CAP_TRAY` false.
  Registration is asynchronous and recovers when the watcher or host returns.
  Each item owns a private bus identity so hiding/destroying one unregisters it
  independently. Full session-bus replacement requires reopening the session.
  Hosts render menus themselves; a host that only calls `ContextMenu` without
  supporting D-BusMenu cannot display the tray menu. Secondary activation and
  the primary-menu hint depend on host support. Host-supplied Wayland activation
  tokens are consumed once by the next window focus request within five seconds.
  RGBA pixels are exported as network-order ARGB; no icon installation is needed.
- Menu accelerators use logical keys and Shift/Control/Alt/Super, ignoring lock
  flags and ASCII letter case. They dispatch menu/edit/quit events before raw
  keys or text; matching key releases and repeats are consumed. They remain
  active without a menu consumer. COPY through REDO roles emit edit commands for
  the associated window; QUIT requests application quit. Ordinary commands keep
  their full 64-bit IDs. Menu export is bounded to 65,535 item occurrences per
  window. Session-bus loss removes exports/capability but keeps local shortcuts;
  reconnecting to a replaced session bus requires restarting the application.
  Restarting just the menu consumer does not require reattachment.
- Context menus use an internal software renderer and `xdg_popup`, with a
  checked-in 16px Roboto bitmap. They need `wl_shm` and a seat,
  independently of KDE appmenu export or a session bus. No Qt/GTK, runtime font
  library, image decoder, or application GL context is used for menu drawing.
  `CONTEXT_MENU` reports protocol availability; opening also requires a visible,
  configured parent and a recent button/key press from that window. Call the
  popup API while handling that input event; missing provenance returns
  `UNAVAILABLE`. One popup request can be active; another returns `BUSY`.
- Context menus display labels, shortcut hints, checked/disabled items and
  separators. Pointer hover or Right opens submenus, Left closes a submenu,
  Up/Down/Home/End navigate, Enter/Space select, and Escape dismisses. Tall menus
  scroll with the wheel or keyboard. Positioners let the compositor adjust menus
  at screen edges. Popup input is consumed; activation emits its menu/edit/quit
  event before successful request completion. Dismissal, cancellation, parent
  hiding/destruction and seat removal complete as `CANCELLED`.
- This small menu has its own light/dark palette, selected from portal appearance
  preferences when available. It does not reproduce arbitrary KDE widget themes
  or expose an accessibility tree. The bitmap covers printable ASCII and uses
  `?` for unsupported codepoints; no shaping or bidi is implemented. Output
  scales enlarge the 16px bitmap instead of rerasterizing it. Font provenance,
  license and regeneration instructions are in [font/README.md](font/README.md).
  The renderer and font stay entirely inside the Linux backend.
- File watches use inotify. A document watch follows its named path through
  atomic replacement by observing its parent. Directory watches observe immediate
  children. Queue overflow requests a rescan; lost roots are invalidated. Each
  watch owns an inotify descriptor and is subject to the host's instance limits.

## Not yet implemented

Release readiness is the first supported Linux milestone; until then the backend
remains a preview. The remaining milestones, in order:

- Release readiness: run the identical portable artifact on at least two clean
  non-Nix Plasma distributions, for example a Kubuntu LTS and Fedora KDE, without
  the Nix shell. Check launch, graphics, clipboard and portal dialogs rather than
  linkage alone, and confirm native NixOS launches outside `nix-shell`. Report
  unverified IME, fractional-scale or hardware cases separately. Shared builds
  limit exports with `exports.map`, but no Linux check compares them with the
  public header yet.
- Other Wayland desktops: test GNOME, Sway and Hyprland with their portal and IME
  setups and broaden GPU coverage, including NVIDIA. Compositors without
  server-side decorations need a libdecor adapter that owns toplevel role
  creation, because libdecor cannot wrap an independently created `xdg_toplevel`.
  Compositors without cursor-shape-v1 need a `libwayland-cursor.so.0` theme
  fallback. These fallbacks must work before those desktops are claimed.
- X11: add `src/linux/x11/`, reuse the portal, file, watch and keyboard code, and
  choose EGL or GLX from its own driver matrix. `AUTO` may then try X11 after
  Wayland startup fails; explicit preferences never fall back. Backend-selection
  and Xorg/XWayland tests arrive with it. Until then builds contain no X11
  sources or dependencies.

## Tradeoffs

- Runtime verification concentrates on one Plasma Wayland session. Behavior
  follows advertised standard protocols and services, with KDE-specific adapters
  optional, which keeps GNOME and wlroots compositors reachable; those desktops
  and X11 remain follow-on support rather than advertised parity.
- Graphics use EGL on Wayland only, which matches the observed driver stack. X11
  graphics choices remain open.
- Zig owns state machines, allocations and lifetimes; C is limited to generated
  protocol code and the small `libraries.c` loader. This costs more binding work
  than a large C bridge but keeps lifetime and test logic in the library's
  primary language.
- Vendored ABI headers and runtime-loaded host libraries give clone-and-build
  with Zig alone. UHDK maintains small loaders and a declared runtime baseline
  instead of library implementations; host libraries, drivers and loader
  compatibility still need validation on each target.
- Server-side decorations avoid a libdecor dependency on KWin; compositors without
  them need the adapter above. Library-drawn decorations would add rendering, hit
  testing, move/resize and accessibility responsibilities.
- Portals share one asynchronous integration and the sandbox path but depend on
  installed portal services. Toolkit dialogs would add dependencies and
  event-loop complexity.
- Global-menu export neither guarantees a visible consumer nor supplies context
  menus. Accelerators therefore work without a consumer, and context menus use
  the internal renderer: no toolkit or font library, but no theme matching,
  complex text shaping or accessibility tree.
- XKB composition gives basic typing without an input method; text-input-v3 adds
  protocol, range, ordering and interoperability work. `UHDK_CAP_TEXT_INPUT`
  reports keyboard text entry, not a working input method.

## Validation

From the package directory:

```sh
zig build check                       # compile the library and core tests
zig build test                        # non-graphical core and file URI tests
python3 src/linux/tools/protocols.py --check
python3 src/linux/tools/bitmap-font.py --check
```
