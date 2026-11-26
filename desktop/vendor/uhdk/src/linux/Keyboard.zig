const std = @import("std");
const c = @import("linux_c");
const n = @import("native");

/// evdev keyboard codes to USB HID keyboard-page usages. Values describe
/// physical positions, independently of the compositor-supplied XKB layout.
pub fn physical(code: u32) u32 {
    const map = comptime blk: {
        var t: [256]u16 = @splat(0);
        const pairs = [_][2]u16{
            .{ 1, 41 },   .{ 12, 45 },  .{ 13, 46 },   .{ 14, 42 },   .{ 15, 43 },   .{ 26, 47 },  .{ 27, 48 },  .{ 28, 40 },  .{ 29, 224 },
            .{ 39, 51 },  .{ 40, 52 },  .{ 41, 53 },   .{ 42, 225 },  .{ 43, 49 },   .{ 51, 54 },  .{ 52, 55 },  .{ 53, 56 },  .{ 54, 229 },
            .{ 55, 85 },  .{ 56, 226 }, .{ 57, 44 },   .{ 58, 57 },   .{ 69, 83 },   .{ 70, 71 },  .{ 71, 95 },  .{ 72, 96 },  .{ 73, 97 },
            .{ 74, 86 },  .{ 75, 92 },  .{ 76, 93 },   .{ 77, 94 },   .{ 78, 87 },   .{ 79, 89 },  .{ 80, 90 },  .{ 81, 91 },  .{ 82, 98 },
            .{ 83, 99 },  .{ 86, 100 }, .{ 87, 68 },   .{ 88, 69 },   .{ 96, 88 },   .{ 97, 228 }, .{ 98, 84 },  .{ 99, 70 },  .{ 100, 230 },
            .{ 102, 74 }, .{ 103, 82 }, .{ 104, 75 },  .{ 105, 80 },  .{ 106, 79 },  .{ 107, 77 }, .{ 108, 81 }, .{ 109, 78 }, .{ 110, 73 },
            .{ 111, 76 }, .{ 119, 72 }, .{ 125, 227 }, .{ 126, 231 }, .{ 127, 101 },
        };

        for (pairs) |p| t[p[0]] = p[1];
        for (0..10) |i| t[2 + i] = 30 + i;
        for (0..10) |i| t[59 + i] = 58 + i;
        for (0..12) |i| t[183 + i] = 104 + i;
        for ("qwertyuiop", 16..) |letter, code_| t[code_] = letter - 'a' + 4;
        for ("asdfghjkl", 30..) |letter, code_| t[code_] = letter - 'a' + 4;
        for ("zxcvbnm", 44..) |letter, code_| t[code_] = letter - 'a' + 4;
        break :blk t;
    };
    return if (code < map.len) map[code] else 0;
}

pub fn logical(sym: u32) u32 {
    return switch (sym) {
        c.XKB_KEY_Escape => n.UHDK_KEY_ESCAPE,
        c.XKB_KEY_Return, c.XKB_KEY_KP_Enter => n.UHDK_KEY_ENTER,
        c.XKB_KEY_Tab, c.XKB_KEY_ISO_Left_Tab => n.UHDK_KEY_TAB,
        c.XKB_KEY_BackSpace => n.UHDK_KEY_BACKSPACE,
        c.XKB_KEY_Delete, c.XKB_KEY_KP_Delete => n.UHDK_KEY_DELETE,
        c.XKB_KEY_Insert, c.XKB_KEY_KP_Insert => n.UHDK_KEY_INSERT,
        c.XKB_KEY_Left, c.XKB_KEY_KP_Left => n.UHDK_KEY_LEFT,
        c.XKB_KEY_Right, c.XKB_KEY_KP_Right => n.UHDK_KEY_RIGHT,
        c.XKB_KEY_Up, c.XKB_KEY_KP_Up => n.UHDK_KEY_UP,
        c.XKB_KEY_Down, c.XKB_KEY_KP_Down => n.UHDK_KEY_DOWN,
        c.XKB_KEY_Home, c.XKB_KEY_KP_Home => n.UHDK_KEY_HOME,
        c.XKB_KEY_End, c.XKB_KEY_KP_End => n.UHDK_KEY_END,
        c.XKB_KEY_Page_Up, c.XKB_KEY_KP_Page_Up => n.UHDK_KEY_PAGE_UP,
        c.XKB_KEY_Page_Down, c.XKB_KEY_KP_Page_Down => n.UHDK_KEY_PAGE_DOWN,
        c.XKB_KEY_F1...c.XKB_KEY_F24 => @as(u32, n.UHDK_KEY_F1) + sym - c.XKB_KEY_F1,
        else => c.z_xkb_keysym_to_utf32.?(sym),
    };
}

pub fn edit(key: u32, mods: u32) u32 {
    return n.z_edit_key(key, mods);
}

test "physical positions and editor shortcuts" {
    try std.testing.expectEqual(@as(u32, 4), physical(30));
    try std.testing.expectEqual(@as(u32, 29), physical(44));
    try std.testing.expectEqual(@as(u32, 0), physical(500));
    try std.testing.expectEqual(@as(u32, n.UHDK_EDIT_COPY), edit('c', n.UHDK_MOD_CONTROL));
    try std.testing.expectEqual(@as(u32, 0), edit('c', n.UHDK_MOD_CONTROL | n.UHDK_MOD_ALT));
    try std.testing.expectEqual(@as(u32, n.UHDK_EDIT_DOCUMENT_START), edit(n.UHDK_KEY_HOME, n.UHDK_MOD_CONTROL));
}
