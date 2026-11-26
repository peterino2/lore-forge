//! xdg-shell state values from protocols/xml/xdg-shell.xml. Kept separate from
//! Wayland objects so version/unknown-state behavior can be tested on any host.
const std = @import("std");
const n = @import("native");

pub const Observation = struct {
    geometry: u32 = n.UHDK_WINDOW_NORMAL,
    focused: bool = false,
    resizing: bool = false,
    suspended: bool = false,
    known: u32 = n.UHDK_WINDOW_OBSERVE_RESIZING,
};

pub fn observe(version: u32, states: []const u32) Observation {
    var result: Observation = .{};
    if (version >= 6) result.known |= n.UHDK_WINDOW_OBSERVE_SUSPENDED;
    for (states) |state| switch (state) {
        1 => if (result.geometry != n.UHDK_WINDOW_FULLSCREEN) {
            result.geometry = n.UHDK_WINDOW_MAXIMIZED;
        },
        2 => result.geometry = n.UHDK_WINDOW_FULLSCREEN,
        3 => result.resizing = true,
        4 => result.focused = true,
        9 => result.suspended = version >= 6,
        else => {},
    };
    return result;
}

pub const Capabilities = struct {
    // Before v5 there is no advertisement; preserve best-effort requests.
    minimize: bool = true,
    maximize: bool = true,
    fullscreen: bool = true,

    pub fn announced(values: []const u32) Capabilities {
        var result: Capabilities = .{ .minimize = false, .maximize = false, .fullscreen = false };
        for (values) |value| switch (value) {
            2 => result.maximize = true,
            3 => result.fullscreen = true,
            4 => result.minimize = true,
            else => {},
        };
        return result;
    }
};

test "Wayland observations do not invent minimization or occlusion" {
    const old = observe(5, &.{ 1, 2, 3, 4, 9, 999 });
    try std.testing.expectEqual(@as(u32, n.UHDK_WINDOW_FULLSCREEN), old.geometry);
    try std.testing.expect(old.focused and old.resizing and !old.suspended);
    try std.testing.expectEqual(@as(u32, n.UHDK_WINDOW_OBSERVE_RESIZING), old.known);

    const modern = observe(6, &.{ 9, 2, 1 });
    try std.testing.expect(modern.suspended and !modern.resizing);
    try std.testing.expectEqual(@as(u32, n.UHDK_WINDOW_FULLSCREEN), modern.geometry);
    try std.testing.expectEqual(@as(u32, n.UHDK_WINDOW_OBSERVE_RESIZING | n.UHDK_WINDOW_OBSERVE_SUSPENDED), modern.known);

    const resumed = observe(6, &.{});
    try std.testing.expect(!resumed.suspended and !resumed.focused and !resumed.resizing);
    try std.testing.expectEqual(@as(u32, n.UHDK_WINDOW_NORMAL), resumed.geometry);

    const caps = Capabilities.announced(&.{ 2, 999 });
    try std.testing.expect(caps.maximize and !caps.minimize and !caps.fullscreen);
    try std.testing.expect(!Capabilities.announced(&.{}).maximize);
}
