# Desktop client

Status: milestone 1 (GUI and tray shell over a stub service) done on macOS. Last updated
2026-11-25.

lore-forge's desktop side: a tray application and a terminal UI for people working in Lore
repositories, both driven by one per-user **client service** that does the Lore work and runs
policies such as autosync.

## Decisions

| Decision | Choice | Source |
| --- | --- | --- |
| Shape | One per-user client service; the GUI and the TUI are frontends that connect to it | Owner, 2026-11-25 |
| How the service drives Lore | liblore, Lore's C API, pinned in `lore.lock` like the binaries | Owner, 2026-11-25 |
| Service and TUI language | Rust (tokio; ratatui for the TUI) | Owner, 2026-11-25 |
| GUI | C++ with a stylized Dear ImGui, on vendored UHDK (windows, OpenGL, tray) | Owner, 2026-11-25 |
| GUI look | Pixel art: a bitmap font, square bevelled widgets, hard shadows; terse, functional copy | Owner, 2026-11-25 |
| GUI layout | A file explorer with FILES, GRAPH (revision DAG) and TREE (branch > revision > changes) tabs | Owner, 2026-11-25 |
| Explorer data until liblore | A sample repository hard-coded in the GUI; the protocol methods come with liblore | Owner, 2026-11-25 |
| Location | `desktop/` in this repository, with its own Cargo workspace and `zig build` | Owner, 2026-11-25 |
| First milestone | GUI and tray shell, talking to a stub service | Owner, 2026-11-25 |
| Frontend protocol | JSON-RPC 2.0, one message per line, over a per-user local socket | Implementation choice |

## Why a service

- Policies run with no window open. Autosync, lock reminders and notification watching belong
  to something that outlives the GUI. The tray app then only reflects and steers it.
- One owner per working copy. The GUI and the TUI never run Lore operations themselves, so
  two frontends cannot race on the same repository.
- Separate toolchains. The service links liblore, built with MSVC on Windows; the GUI links
  UHDK, which targets `x86_64-windows-gnu`. As separate processes they never share a link.

Lore has its own `lore service`, verified in `docs/tutorials/run-commands-through-the-service.md`
at `6b12f00`:

- It is a per-user process that carries out CLI commands over a local socket.
- It has no policies or frontend protocol.

Our service is a liblore client like the CLI, so Lore's service settings apply to it too.

## Components

| Component | Language | Built by | Contents |
| --- | --- | --- | --- |
| `forge-service` | Rust | Cargo (`desktop/Cargo.toml`) | Local socket server, workspaces, policies, liblore calls |
| `forge-protocol` | Rust | Cargo | Message types, socket location; the protocol's reference |
| `forge-tui` | Rust | Cargo | ratatui frontend. Not started |
| `forge-desktop` | C++17 | `zig build` (`desktop/build.zig`) | UHDK window and tray, Dear ImGui UI, protocol client |

`zig build` in `desktop/` also runs Cargo for the service and installs both programs side by
side in `desktop/zig-out/bin/`, so the GUI can start the service it was built with.

## Frontend protocol

- **Transport:** a local socket private to the user.
  - **macOS:** `~/Library/Application Support/lore-forge/service.sock`.
  - **Linux:** `$XDG_RUNTIME_DIR/lore-forge/service.sock`, falling back to
    `~/.local/state/lore-forge/service.sock`.
  - **Windows:** the named pipe `\\.\pipe\lore-forge-service-<user name>`.
  - On Unix the directory is mode 700.
- **Framing:** one JSON-RPC 2.0 message per line, UTF-8, no embedded newlines.
- **Handshake:** a client's first request is `hello` with the protocol version it speaks. The
  service answers with its own version and refuses versions it does not speak.
- **Events:** the service sends JSON-RPC notifications (no `id`) to every connected client
  after its `hello`: workspace changes, activity progress, policy decisions.
- **Single instance:** a service that finds the socket live exits. It removes a stale socket
  left by a crashed service.
- **Starting the service:** a frontend that cannot connect starts `forge-service` from its own
  directory, then retries.
- **Lifetime:** quitting a frontend leaves the service running. `shutdown` stops it.

`forge-protocol` is the reference. Milestone 1 methods:

| Method | Result |
| --- | --- |
| `hello {protocol, client}` | `{protocol, service, pid}` |
| `status` | `{workspaces: [{id, name, path, remote, state, autosync}], uptime_s}` |
| `sync_now {workspace}` | `{}`; progress follows as `activity` events |
| `shutdown` | `{}`, then the service exits |

| Event | Data |
| --- | --- |
| `activity` | `{workspace, kind, phase, progress, message}` |
| `workspaces` | The `status` workspaces list, after any change |

In milestone 1 the service **simulates** sync, and its workspaces come from
`desktop.toml` in the service's config directory. liblore replaces both in milestone 2.

## liblore

Verified against the v0.14.0 release and `lore-capi/lore.h` at `6b12f00`:

- Each release publishes `liblore-<version>-<target>` for `aarch64-apple-darwin`,
  `x86_64-unknown-linux-gnu`, `aarch64-unknown-linux-gnu` (tar.gz) and
  `x86_64-pc-windows-msvc` (zip).
- The API has about 180 operations, all `_async`, covering auth, repositories, branches,
  revisions, files, locks, links, notifications, storage and Lore's own service.
- Each operation takes `lore_global_args_t`, its own arguments and a
  `lore_event_callback_config_t`. Progress and results arrive as events, ending with an END
  event, on Lore's worker threads.
- Structures must be zeroed before use. Strings in events are valid only during the callback.

Assumed, to check in milestone 2:

- liblore shares the CLI's stored logins (`LORE_AUTH_PATH`, the keychain-held key), so a
  `lore auth login` also signs the service in.
- Generating Rust bindings from `lore.h` at the pinned version is enough; we need no
  hand-written ABI.

## UHDK

Vendored from `~/git/uhdk-internal` (the owner's library, MIT) into `desktop/vendor/uhdk/`; its
`VENDOR.md` records the revision and checksums. Verified in its README and headers:

- Zig 0.17.1 with a C99 API. It provides windows, input and IME, clipboard, menus, tray
  icons and an OpenGL context.
- `uhdk_open`, then a `uhdk_next_frame` / `uhdk_end_frame` loop on the main thread.
  `uhdk_wake` is the one call that is safe from other threads, which is how the protocol
  thread wakes the UI.
- The tray works on macOS (`NSStatusItem`), Windows (`Shell_NotifyIconW`) and Linux
  (StatusNotifierItem plus D-BusMenu). It needs a StatusNotifier host on Linux, and reports
  `UHDK_CAP_TRAY` false without one.
- **Linux is Wayland only.** X11 is unsupported.
- **Windows builds target `x86_64-windows-gnu`.**
- Dear ImGui runs on UHDK through the UHDK example backend, which `desktop/gui/` carries a
  copy of. It supports one native window, docking inside it and asynchronous clipboard
  reads; no OS multi-viewports.

## Look

The owner asked for a "crunchier", pixel-art look with little copy. `gui/src/theme.*` holds it:

- **Font:** IBM VGA 8x16 from VileR's Oldschool PC Font Pack, at its native 16 px (32 px for the
  title), compiled in with `#embed`. It is CC BY-SA 4.0, which asks for attribution;
  `forge-desktop --licenses` prints it.
- **Palette:** Sweetie 16, by GrafxKid. Orange is the accent and primary buttons.
- **Shapes:** no rounding or anti-aliasing. Buttons are bevelled blocks with a 2 px hard shadow
  that press in when held; cards have a 3 px shadow; progress is a row of cells.
- **Icons:** one 16x16 anvil, scaled by whole numbers: a black template for the macOS menu bar,
  outlined in colour elsewhere, and on a tile for the app icon.
- **Copy:** labels are short and uppercase (ONLINE, SYNC, STOP SERVICE); status lines are
  short and lowercase (fetching, no service at ...). No sentences where a word does.

## Explorer

A draft, drawn over a sample repository (`gui/src/sample_repo.cpp`) and labelled SAMPLE DATA.
Workspaces in the sidebar are real (from the service); everything about their contents is not.

- **Sidebar:** workspaces with their sync state, then the branches. Picking a branch selects
  its head in the history tabs.
- **Workspace bar:** name, current branch and head revision, sync progress, SYNC.
- **FILES:** breadcrumbs with UP, a folder tree, and a list with size, last revision and state
  (MOD and NEW for working-copy changes, LOCK for locks: blue when yours). Below, the
  selected file's details and the revisions that changed it.
- **GRAPH:** revisions newest first with lanes. Each lane holds the revision it leads to; a
  revision takes the first lane leading to it, and a parent already waited for is joined
  rather than given a new lane. Lines take the branch's colour, merges are hollow nodes, and
  branch heads carry a tag. Below, the selected revision's parents and changes.
- **TREE:** branches, each opening to its revisions, each opening to its changes.
- A change or history row jumps to the file or the revision.

For milestone 2 the protocol needs, roughly: a workspace's branches and current revision, a
directory listing with working-copy state and locks, and a page of revisions with parents and
changes. `ThinClientService` (`RevisionTree`, `RevisionInfo`) and liblore's revision and file
operations are the likely sources. The web browser now reads the same views from
`ThinClientService` and `RevisionService` (see "Reading repositories" in
[lore-integration.md](lore-integration.md)); liblore's side is still unchecked. The web GRAPH
uses the same lane layout, ported to Rust in `crates/forge-web/src/pages/graph.rs`.

## Verified so far

On macOS (Apple silicon), 2026-11-25:

- `zig build test` passes. It runs:
  - the Rust tests (protocol, config, and the service's protocol handling over in-memory
    streams);
  - `forge-desktop --test`, which starts a private service in a fresh temporary directory,
    completes `hello` and `status`, draws, and stops that service.
- With two sample workspaces (`--config-from`), the self-test starts a sync from the GUI,
  sees the `activity` and `workspaces` events, and captures the window mid-sync with
  `--screenshot`. `--tab` captures each explorer tab. Clicking through the explorer has not
  been automated.
- The tray item registers: the window offers HIDE, which it does only when UHDK reports the
  tray available.
- **A sleeping display.** On macOS the window cannot open while the display sleeps, most
  likely because UHDK's display link needs an active display. `--test` then fails with "open
  session: Operating system error"; waking the display (`caffeinate -u`) is enough.

Compiled and linked only, not run:

- **GUI:** `zig build -Dtarget=x86_64-windows-gnu` (a GUI-subsystem PE) and `x86_64-linux-gnu`.
- **Service on Windows:** the named-pipe code path has not been compiled; the Rust Windows
  target is not installed here.
- **GUI pipe client:** the Windows code path compiles, but no Windows run has exercised it.

Found while building:

- **Unix socket path length.** A socket path must fit `sun_path`: 103 bytes on macOS, 107 on
  Linux. The default locations fit. A long `LORE_FORGE_DESKTOP_DIR` does not, and both sides
  then say so rather than failing vaguely.

## Milestones

1. **GUI and tray shell.** Done.
   - A UHDK window with a stylized ImGui UI.
   - A tray icon whose menu offers Open, Sync all and Quit. Closing the window hides it to the
     tray when one is available.
   - The protocol client: connects to the service, starting it when needed, and shows its
     workspaces and live activity.
   - A stub service in Rust that speaks the protocol.
2. **liblore in the service.**
   - Bindings and the fetch of liblore from `lore.lock`.
   - Protocol methods for the explorer, replacing the sample repository.
   - Real status and sync now, and login state.
   - Workspaces added from the GUI.
3. **Policies.** Autosync (on an interval, on file change, never), with conflict handling to
   design. Then notifications from `NotificationService`.
4. **TUI.** ratatui over the same protocol.
5. **lore-forge integration.** Repository lists and permissions from the forge; sign-in
   through the forge's device flow.

## Open

- What autosync does on a conflict or with unstaged local changes.
- Whether the service should start at login (launch agent, systemd user unit, Run key), and
  who installs that.
- Packaging and signing per platform.
- Whether to adopt Epic's desktop client once it is open source. Lore's roadmap promises it
  for 2027; today it is a closed binary.
