//! Optional Wayland activation and application icons. Activation is always a
//! compositor request, never a promise to bypass focus-stealing policy.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const Input = @import("Input.zig");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
const Activation = struct {
    next: ?*Activation = null,
    id: u64,
    window: *native.Window,
    token: ?*c.struct_xdg_activation_token_v1,
    deadline: u64,
};

const Icon = struct {
    proxy: ?*c.struct_xdg_toplevel_icon_v1,
    buffer: ?*c.struct_wl_buffer,
    mapping: *anyopaque,
    size: usize,
};

pub const State = struct {
    activation: ?*c.struct_xdg_activation_v1 = null,
    manager: ?*c.struct_xdg_toplevel_icon_manager_v1 = null,
    shm: ?*c.struct_wl_shm = null,
    icon: ?Icon = null,
    pending: ?*Activation = null,
    launch: ?[:0]u8 = null,
    tray_token: ?[:0]u8 = null,
    tray_token_deadline: u64 = 0,
};

fn backend() *native.Backend {
    return native.instance.?;
}

fn desktopState() *State {
    return &backend().desktop;
}

pub fn global(registry: ?*c.struct_wl_registry, name: u32, interface: []const u8, _: u32) void {
    if (std.mem.eql(u8, interface, "xdg_activation_v1")) desktopState().activation = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_xdg_activation_v1_interface, 1)) else if (std.mem.eql(u8, interface, "xdg_toplevel_icon_manager_v1")) {
        desktopState().manager = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_xdg_toplevel_icon_manager_v1_interface, 1));
        if (desktopState().manager != null) _ = c.xdg_toplevel_icon_manager_v1_add_listener(desktopState().manager, &icon_listener, null);
    } else if (std.mem.eql(u8, interface, "wl_shm")) {
        desktopState().shm = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wl_shm_interface, 1));
        if (desktopState().shm != null) _ = c.wl_shm_add_listener(desktopState().shm, &shm_listener, null);
    }

    native.setCapability(n.UHDK_CAP_APP_ICON, desktopState().manager != null and desktopState().shm != null);
}

fn iconSize(_: ?*anyopaque, _: ?*c.struct_xdg_toplevel_icon_manager_v1, _: i32) callconv(.c) void {}

fn iconDone(_: ?*anyopaque, _: ?*c.struct_xdg_toplevel_icon_manager_v1) callconv(.c) void {}
const icon_listener: c.struct_xdg_toplevel_icon_manager_v1_listener = .{ .icon_size = iconSize, .done = iconDone };
fn format(_: ?*anyopaque, _: ?*c.struct_wl_shm, _: u32) callconv(.c) void {}
const shm_listener: c.struct_wl_shm_listener = .{ .format = format };

var launch_token_read = false;
pub fn initialize() void {
    if (launch_token_read) return;
    launch_token_read = true;

    const token = c.getenv("XDG_ACTIVATION_TOKEN");
    if (token != null and token[0] != 0) {
        desktopState().launch = backend().app.gpa.dupeSentinel(
            u8,
            std.mem.span(token),
            0,
        ) catch null;
    }
}

// A tray host supplies provenance that a hidden application's own seat lacks.
// Consume it once, promptly, without modifying the process environment.
pub fn trayToken(token: []const u8) !void {
    const copy = if (token.len != 0) try backend().app.gpa.dupeSentinel(u8, token, 0) else null;
    if (desktopState().tray_token) |old| backend().app.gpa.free(old);
    desktopState().tray_token = copy;
    desktopState().tray_token_deadline = runtime.now(backend().app.io) + 5 * std.time.ns_per_s;
}

pub fn focus(w: *native.Window, id: u64) u32 {
    if (desktopState().activation == null) return n.UHDK_STATUS_UNSUPPORTED;
    if (desktopState().tray_token) |token| {
        const fresh = runtime.now(backend().app.io) < desktopState().tray_token_deadline;
        if (fresh) c.xdg_activation_v1_activate(desktopState().activation, token, w.surface);
        backend().app.gpa.free(token);
        desktopState().tray_token = null;
        if (fresh) return abi.OK;
    }
    if (desktopState().launch) |token| {
        c.xdg_activation_v1_activate(desktopState().activation, token, w.surface);
        backend().app.gpa.free(token);
        desktopState().launch = null;
        return abi.OK;
    }

    const input = Input.state();
    if (input.serial == 0 or input.key_focus == null or
        runtime.now(backend().app.io) -| input.serial_time > 5 * std.time.ns_per_s)
        return abi.UNAVAILABLE;
    const p = backend().app.gpa.create(Activation) catch return abi.OOM;
    const token = c.xdg_activation_v1_get_activation_token(desktopState().activation) orelse {
        backend().app.gpa.destroy(p);
        return abi.OOM;
    };

    p.* = .{
        .next = desktopState().pending,
        .id = id,
        .window = w,
        .token = token,
        .deadline = runtime.now(backend().app.io) + 5 * std.time.ns_per_s,
    };

    desktopState().pending = p;
    _ = c.xdg_activation_token_v1_add_listener(token, &activation_listener, p);
    c.xdg_activation_token_v1_set_serial(token, input.serial, input.seat);
    c.xdg_activation_token_v1_set_surface(token, input.key_focus.?.surface);

    const app_id = backend().app.gpa.dupeSentinel(u8, backend().app.application_id, 0) catch {
        finish(p, abi.OOM);
        return n.Z_DEFERRED;
    };
    defer backend().app.gpa.free(app_id);
    c.xdg_activation_token_v1_set_app_id(token, app_id);
    c.xdg_activation_token_v1_commit(token);
    return n.Z_DEFERRED;
}

fn activated(raw: ?*anyopaque, _: ?*c.struct_xdg_activation_token_v1, token: [*c]const u8) callconv(.c) void {
    const p: *Activation = @ptrCast(@alignCast(raw.?));
    c.xdg_activation_v1_activate(desktopState().activation, token, p.window.surface);
    finish(p, abi.OK);
}

const activation_listener: c.struct_xdg_activation_token_v1_listener = .{ .done = activated };
fn finish(p: *Activation, status: u32) void {
    var link = &desktopState().pending;
    while (link.* != p) link = &link.*.?.next;
    link.* = p.next;
    c.xdg_activation_token_v1_destroy(p.token);
    n.z_complete(runtime.toAppHandle(backend().app), p.id, status, null);
    backend().app.gpa.destroy(p);
}

pub fn tick() i32 {
    var cursor = desktopState().pending;
    while (cursor) |p| {
        cursor = p.next;
        if (runtime.now(backend().app.io) >= p.deadline) finish(p, abi.UNAVAILABLE);
    }

    return if (desktopState().pending != null) 100 else -1;
}

pub fn cancel(id: u64) bool {
    var cursor = desktopState().pending;
    while (cursor) |p| : (cursor = p.next) if (p.id == id) {
        finish(p, abi.CANCELLED);
        return true;
    };
    return false;
}

pub fn forget(w: *native.Window) void {
    var cursor = desktopState().pending;
    while (cursor) |p| {
        cursor = p.next;
        if (p.window == w) finish(p, abi.CANCELLED);
    }
}

pub fn applyIcon(w: *native.Window) void {
    if (desktopState().icon) |icon|
        c.xdg_toplevel_icon_manager_v1_set_icon(desktopState().manager, w.top, icon.proxy);
}

/// Public pixels are straight RGBA; wl_shm ARGB8888 uses native-endian,
/// premultiplied channels. Pad rectangular images to a transparent square.
pub fn pixels(destination: []u32, side: usize, image: n.uhdk_image) void {
    @memset(destination, 0);

    const source = abi.bytes(image.pixels);
    const x0 = (side - image.width) / 2;
    const y0 = (side - image.height) / 2;
    for (0..image.height) |y| for (0..image.width) |x| {
        const offset = (y * image.width + x) * 4;
        const a: u32 = source[offset + 3];
        const r = (@as(u32, source[offset]) * a + 127) / 255;
        const g = (@as(u32, source[offset + 1]) * a + 127) / 255;
        const blue = (@as(u32, source[offset + 2]) * a + 127) / 255;
        destination[(y + y0) * side + x + x0] = a << 24 | r << 16 | g << 8 | blue;
    };
}

pub fn setIcon(image: n.uhdk_image) u32 {
    if (desktopState().manager == null or desktopState().shm == null) return n.UHDK_STATUS_UNSUPPORTED;

    const side = @max(image.width, image.height);
    const size: usize = @as(usize, side) * side * 4;
    const fd = c.memfd_create("uhdk-icon", c.MFD_CLOEXEC);
    if (fd < 0) return n.UHDK_STATUS_OS_ERROR;
    defer _ = c.close(fd);
    if (c.ftruncate(fd, @intCast(size)) != 0) return n.UHDK_STATUS_OS_ERROR;

    const mapping = c.mmap(null, size, c.PROT_READ | c.PROT_WRITE, c.MAP_SHARED, fd, 0);
    if (mapping == c.MAP_FAILED) return n.UHDK_STATUS_OS_ERROR;

    var retained = false;
    defer if (!retained) {
        _ = c.munmap(mapping, size);
    };

    const words: [*]u32 = @ptrCast(@alignCast(mapping.?));
    pixels(words[0 .. size / 4], side, image);

    const pool = c.wl_shm_create_pool(desktopState().shm, fd, @intCast(size)) orelse return abi.OOM;
    defer c.wl_shm_pool_destroy(pool);

    const buffer = c.wl_shm_pool_create_buffer(
        pool,
        0,
        @intCast(side),
        @intCast(side),
        @intCast(side * 4),
        c.WL_SHM_FORMAT_ARGB8888,
    ) orelse return abi.OOM;

    const proxy = c.xdg_toplevel_icon_manager_v1_create_icon(desktopState().manager) orelse {
        c.wl_buffer_destroy(buffer);
        return abi.OOM;
    };

    c.xdg_toplevel_icon_v1_add_buffer(proxy, buffer, 1);
    const old = desktopState().icon;
    desktopState().icon = .{ .proxy = proxy, .buffer = buffer, .mapping = mapping.?, .size = size };
    retained = true;

    var cursor = backend().windows;
    while (cursor) |w| : (cursor = w.next) applyIcon(w);
    if (old) |icon| destroyIcon(icon);
    return abi.OK;
}

fn destroyIcon(icon: Icon) void {
    c.xdg_toplevel_icon_v1_destroy(icon.proxy);
    c.wl_buffer_destroy(icon.buffer);
    _ = c.munmap(icon.mapping, icon.size);
}

pub fn deinit() void {
    while (desktopState().pending) |p| finish(p, abi.CANCELLED);
    if (desktopState().icon) |icon| destroyIcon(icon);
    if (desktopState().launch) |token| backend().app.gpa.free(token);
    if (desktopState().tray_token) |token| backend().app.gpa.free(token);
    if (desktopState().manager != null) c.xdg_toplevel_icon_manager_v1_destroy(desktopState().manager);
    if (desktopState().shm != null) c.wl_shm_destroy(desktopState().shm);
    if (desktopState().activation != null) c.xdg_activation_v1_destroy(desktopState().activation);
}

test "icons premultiply RGBA and pad rectangular images" {
    const rgba = [_]u8{ 255, 128, 0, 128, 0, 255, 0, 255 };
    var image = std.mem.zeroes(n.uhdk_image);
    image.width = 2;
    image.height = 1;
    image.pixels = .{ .ptr = &rgba, .len = rgba.len };

    var result: [4]u32 = undefined;
    pixels(&result, 2, image);
    try std.testing.expectEqualSlices(u32, &.{ 0x80804000, 0xff00ff00, 0, 0 }, &result);
}
