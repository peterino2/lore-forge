//! Stable handle storage. The active payload determines which fields are valid.
const Resource = @This();

const std = @import("std");
const c = @import("native");
const Application = @import("Application.zig");

app: *Application,
gpa: std.mem.Allocator,
arena: std.heap.ArenaAllocator,
next: ?*Resource = null,
alive: bool = true,
ready: bool,
creation_status: u32 = 0,
refs: usize = 1,
native: ?*anyopaque = null,
payload: Payload,

pub const Kind = enum(u32) {
    window = c.Z_KIND_WINDOW,
    file = c.Z_KIND_FILE,
    menu = c.Z_KIND_MENU,
    watch = c.Z_KIND_WATCH,
    tray = c.Z_KIND_TRAY,
};

pub const Payload = union(Kind) {
    window: Window,
    file: File,
    menu: Menu,
    watch: Watch,
    tray: Tray,
};

pub const Window = struct {
    cycles: @import("Cycles.zig") = .{},
    parent: ?*Resource = null,
    metrics: c.uhdk_window_metrics = std.mem.zeroes(c.uhdk_window_metrics),
    gl_requested: bool = false,
    gl_ready: bool = false,
    gl_status: u32 = 0,
    bracket: bool = false,
    frame_cpu_start: u64 = 0,
    swap_cpu_time: u64 = 0,
    presented: bool = false,
};

pub const File = struct {
    native_path: []const u8 = &.{},
    path: [:0]const u8 = "",
    uri: []const u8 = "",
    display: []const u8 = "",
};

pub const Menu = struct {
    owns_submenus: bool = false,
    items: []c.uhdk_menu_item = &.{},
};

pub const Watch = struct {
    owner: ?*Resource = null,
};

pub const TraySnapshot = struct {
    arena: std.heap.ArenaAllocator,
    desc: c.uhdk_tray_desc,
};

pub const Tray = struct {
    snapshot: ?*TraySnapshot = null,
    state: c.uhdk_tray_state = .{
        .struct_size = @sizeOf(c.uhdk_tray_state),
        .status = c.UHDK_STATUS_UNAVAILABLE,
        .available = 0,
    },
};

pub fn init(application: *Application, resource_kind: Kind) Resource {
    return .{
        .app = application,
        .gpa = application.gpa,
        .arena = .init(application.gpa),
        .ready = resource_kind != .window,
        .payload = switch (resource_kind) {
            .window => .{ .window = .{} },
            .file => .{ .file = .{} },
            .menu => .{ .menu = .{} },
            .watch => .{ .watch = .{} },
            .tray => .{ .tray = .{} },
        },
    };
}

pub fn kind(self: *const Resource) u32 {
    return @intFromEnum(std.meta.activeTag(self.payload));
}
