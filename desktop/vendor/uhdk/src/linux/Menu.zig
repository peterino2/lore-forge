//! Linux menu role dispatch and shortcut names shared by desktop exports/popups.
const std = @import("std");
const n = @import("native");
const native = @import("native.zig");
const runtime = @import("../runtime.zig");
const Input = @import("Input.zig");
const Text = @import("Text.zig");
pub fn activate(window: *native.Window, item: *const n.uhdk_menu_item, input_id: u64) void {
    var event = std.mem.zeroes(n.z_event);
    if (item.role == n.UHDK_MENU_ROLE_QUIT) {
        event.type = n.UHDK_EVENT_QUIT_REQUESTED;
        n.z_emit(runtime.toAppHandle(window.owner), &event);
    } else if (item.role >= n.UHDK_MENU_ROLE_COPY and item.role <= n.UHDK_MENU_ROLE_REDO) {
        Text.editCommand(window, @as(u32, n.UHDK_EDIT_COPY) + item.role - n.UHDK_MENU_ROLE_COPY, 0, input_id);
    } else {
        event.type = n.UHDK_EVENT_MENU_COMMAND;
        event.data.menu.command_id = item.command_id;
        Input.send(window, &event);
    }
}

pub fn keyName(key: u32, buffer: *[32]u8) ?[:0]const u8 {
    if (key >= n.UHDK_KEY_F1 and key < n.UHDK_KEY_F1 + 24) return std.mem.printSentinel(buffer, "F{d}", .{key - n.UHDK_KEY_F1 + 1}, 0) catch unreachable;

    switch (key) {
        n.UHDK_KEY_ESCAPE => return "Escape",
        n.UHDK_KEY_ENTER => return "Return",
        n.UHDK_KEY_TAB => return "Tab",
        n.UHDK_KEY_BACKSPACE => return "BackSpace",
        n.UHDK_KEY_DELETE => return "Delete",
        n.UHDK_KEY_INSERT => return "Insert",
        n.UHDK_KEY_LEFT => return "Left",
        n.UHDK_KEY_RIGHT => return "Right",
        n.UHDK_KEY_UP => return "Up",
        n.UHDK_KEY_DOWN => return "Down",
        n.UHDK_KEY_HOME => return "Home",
        n.UHDK_KEY_END => return "End",
        n.UHDK_KEY_PAGE_UP => return "Page_Up",
        n.UHDK_KEY_PAGE_DOWN => return "Page_Down",
        ' ' => return "space",
        else => {},
    }

    if (key < 0x21 or key > 0x10ffff) return null;

    const k = if (key >= 'a' and key <= 'z') key - ('a' - 'A') else key;
    const len = std.unicode.utf8Encode(@intCast(k), buffer) catch return null;
    buffer[len] = 0;
    return buffer[0..len :0];
}

pub fn shortcut(item: n.uhdk_menu_item, buffer: *[96]u8) []const u8 {
    var key_buffer: [32]u8 = undefined;
    const key = keyName(item.shortcut_key, &key_buffer) orelse return "";
    var end: usize = 0;
    inline for (.{ .{ n.UHDK_MOD_CONTROL, "Ctrl+" }, .{ n.UHDK_MOD_ALT, "Alt+" }, .{ n.UHDK_MOD_SHIFT, "Shift+" }, .{ n.UHDK_MOD_SUPER, "Super+" } }) |mod| {
        if (item.shortcut_modifiers & mod[0] != 0) {
            @memcpy(buffer[end..][0..mod[1].len], mod[1]);
            end += mod[1].len;
        }
    }

    @memcpy(buffer[end..][0..key.len], key);
    end += key.len;
    return buffer[0..end];
}
