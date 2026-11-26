//! System DLLs used by the Win32 backend in native.c.
//!
//! A shared Windows UHDK build links no C runtime. `linkSystemLibrary` would
//! bring the MinGW runtime back on windows-gnu, so instead one extern
//! declaration per DLL makes Zig link that DLL's import library; the C sources
//! resolve their own references against the same libraries. These are never
//! called, so their Zig signatures are placeholders. Add a DLL here when the
//! backend starts importing from a new one: the link fails until it is listed.

const Anchor = fn () callconv(.winapi) void;

extern "kernel32" fn GetModuleHandleW() callconv(.winapi) void;
extern "user32" fn DefWindowProcW() callconv(.winapi) void;
extern "gdi32" fn SwapBuffers() callconv(.winapi) void;
extern "opengl32" fn wglGetProcAddress() callconv(.winapi) void;
extern "shell32" fn Shell_NotifyIconW() callconv(.winapi) void;
extern "ole32" fn CoCreateInstance() callconv(.winapi) void;
extern "imm32" fn ImmGetContext() callconv(.winapi) void;
extern "shlwapi" fn PathCreateFromUrlW() callconv(.winapi) void;
extern "advapi32" fn RegGetValueW() callconv(.winapi) void;
extern "api-ms-win-core-synch-l1-2-0" fn WaitOnAddress() callconv(.winapi) void;

comptime {
    for ([_]*const Anchor{
        &GetModuleHandleW,
        &DefWindowProcW,
        &SwapBuffers,
        &wglGetProcAddress,
        &Shell_NotifyIconW,
        &CoCreateInstance,
        &ImmGetContext,
        &PathCreateFromUrlW,
        &RegGetValueW,
        &WaitOnAddress,
    }) |anchor| _ = anchor;
}
