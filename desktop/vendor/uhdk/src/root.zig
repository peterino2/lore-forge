//! Uhdk C ABI. Runtime state lives in Application; platform backends own native resources.
const std = @import("std");
const c = @import("native");

comptime {
    checkExports(@import("api/app.zig"));
    checkExports(@import("api/session.zig"));
    checkExports(@import("api/windows.zig"));
    checkExports(@import("api/input.zig"));
    checkExports(@import("api/files.zig"));
    checkExports(@import("api/menus.zig"));
    checkExports(@import("api/desktop.zig"));
    checkExports(@import("api/tray.zig"));
    _ = @import("callbacks.zig");
    if (@import("builtin").os.tag == .linux) _ = @import("linux/native.zig");
    if (@import("builtin").os.tag == .windows) _ = @import("windows/imports.zig");
}

test {
    std.testing.refAllDecls(@import("abi.zig"));
    std.testing.refAllDecls(@import("FileOperation.zig"));
    std.testing.refAllDecls(@import("MinimalIo.zig"));
    _ = @import("core_tests.zig");
    _ = @import("Cycles.zig");
    _ = @import("arenas.zig");
    if (@import("builtin").os.tag == .linux) {
        _ = @import("linux/Files.zig");
        _ = @import("linux/Keyboard.zig");
        _ = @import("linux/Text.zig");
        _ = @import("linux/Watch.zig");
        _ = @import("linux/Desktop.zig");
        _ = @import("linux/Bitmap.zig");
    }
}

fn checkExports(comptime module: type) void {
    for (@typeInfo(module).@"struct".decl_names) |declaration| {
        if (!std.mem.startsWith(u8, declaration, "uhdk_")) continue;
        if (@TypeOf(@field(module, declaration)) != @TypeOf(@field(c, declaration))) {
            @compileError("C signature mismatch: " ++ declaration.name);
        }
    }
}

comptime {
    std.debug.assert(@sizeOf(c.uhdk_bool) == 1);
    std.debug.assert(@sizeOf(c.uhdk_status) == 4);
    std.debug.assert(@sizeOf(c.uhdk_request_tag) == 8);
    std.debug.assert(@sizeOf(@FieldType(c.uhdk_point, "x")) == 4);
    std.debug.assert(@sizeOf(c.uhdk_event) == c.Z_EVENT_SIZE);
    std.debug.assert(@alignOf(c.uhdk_event) == c.Z_EVENT_ALIGNMENT);
    std.debug.assert(@offsetOf(c.uhdk_event, "data") == c.Z_EVENT_DATA_OFFSET);
    std.debug.assert(@sizeOf(c.uhdk_request_result) == c.Z_RESULT_SIZE);
}
