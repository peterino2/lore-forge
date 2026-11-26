//! Small software-rendered xdg_popup menus. One active request owns a stack of
//! panels, with two wl_shm buffers per panel. Everything runs on the native thread.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const runtime = @import("../runtime.zig");
const Resource = @import("../Resource.zig");
const abi = @import("../abi.zig");
const Input = @import("Input.zig");
const Menu = @import("Menu.zig");
const Bitmap = @import("Bitmap.zig");
const Buffer = struct {
    proxy: ?*c.struct_wl_buffer = null,
    mapping: ?*anyopaque = null,
    size: usize = 0,
    busy: bool = false,
};

const Panel = struct {
    parent: ?*Panel,
    menu: *Resource,
    surface: ?*c.struct_wl_surface = null,
    xdg: ?*c.struct_xdg_surface = null,
    popup: ?*c.struct_xdg_popup = null,
    buffers: [2]Buffer = .{ .{}, .{} },
    width: i32 = 180,
    height: i32 = 32,
    scale: i32 = 1,
    pending_width: i32 = 180,
    pending_height: i32 = 32,
    total: i32 = 8,
    scroll: i32 = 0,
    selected: ?usize = null,
    pressed: ?usize = null,
    configured: bool = false,
    dirty: bool = true,
    deadline: u64 = 0,
};

pub const State = struct {
    window: ?*native.Window = null,
    root: ?*Resource = null,
    top: ?*Panel = null,
    pointer: ?*Panel = null,
    request: u64 = 0,
    serial: u32 = 0,
    hover_at: u64 = 0,
};

fn backend() *native.Backend {
    return native.instance.?;
}

fn popupState() *State {
    return &backend().popup;
}

pub fn active() bool {
    return popupState().request != 0;
}

pub fn capability() void {
    native.setCapability(n.UHDK_CAP_CONTEXT_MENU, backend().desktop.shm != null and Input.state().seat != null);
}

fn panel(raw: ?*anyopaque) *Panel {
    return @ptrCast(@alignCast(raw.?));
}

fn rowHeight(item: n.uhdk_menu_item) i32 {
    return if (item.flags & n.UHDK_MENU_SEPARATOR != 0) 9 else 26;
}

fn usable(item: n.uhdk_menu_item) bool {
    return item.flags & (n.UHDK_MENU_DISABLED | n.UHDK_MENU_SEPARATOR) == 0;
}

fn rowY(p: *Panel, index: usize) i32 {
    var y: i32 = 4;
    for (p.menu.payload.menu.items[0..index]) |item| y += rowHeight(item);
    return y - p.scroll;
}

fn lookup(surface: ?*c.struct_wl_surface) ?*Panel {
    var cursor = popupState().top;
    while (cursor) |p| : (cursor = p.parent) if (p.surface == surface) return p;
    return null;
}

pub fn owner(surface: ?*c.struct_wl_surface) ?*native.Window {
    return if (lookup(surface) != null) popupState().window else null;
}

fn freeBuffer(buf: *Buffer) void {
    if (buf.proxy != null) c.wl_buffer_destroy(buf.proxy);
    if (buf.mapping) |mapping| _ = c.munmap(mapping, buf.size);
    buf.* = .{};
}

fn destroy(p: *Panel) void {
    if (popupState().pointer == p) popupState().pointer = null;
    if (p.popup != null) c.xdg_popup_destroy(p.popup);
    if (p.xdg != null) c.xdg_surface_destroy(p.xdg);
    if (p.surface != null) c.wl_surface_destroy(p.surface);
    for (&p.buffers) |*buf| freeBuffer(buf);
    backend().app.gpa.destroy(p);
}

fn closeChildren(p: *Panel) void {
    while (popupState().top != p) {
        const top = popupState().top orelse return;
        popupState().top = top.parent;
        destroy(top);
    }
}

fn finish(status: u32) void {
    if (!active()) return;

    const request_id = popupState().request;
    while (popupState().top) |top| {
        popupState().top = top.parent;
        destroy(top);
    }

    const root = popupState().root.?;
    popupState().* = .{};
    runtime.release(root);
    n.z_complete(runtime.toAppHandle(backend().app), request_id, status, null);
}

pub fn forget(w: *native.Window) void {
    if (popupState().window == w) finish(abi.CANCELLED);
}

pub fn cancel(id: u64) bool {
    if (popupState().request != id or !active()) return false;

    finish(abi.CANCELLED);
    return true;
}

pub fn deinit() void {
    finish(abi.CANCELLED);
}

pub fn request(cmd: *const n.z_command, id: u64) u32 {
    if (active()) return n.UHDK_STATUS_BUSY;
    if (backend().desktop.shm == null or Input.state().seat == null) return n.UHDK_STATUS_UNSUPPORTED;

    const w: *native.Window = @ptrCast(@alignCast(n.z_object_native(cmd.other) orelse return abi.UNAVAILABLE));
    const input = Input.state();
    if (!w.visible or !w.configured or input.popup_window != w or input.popup_serial == 0 or runtime.now(backend().app.io) -| input.popup_time > 5 * std.time.ns_per_s) return abi.UNAVAILABLE;

    const root: *Resource = @ptrCast(@alignCast(cmd.target.?));
    if (root.payload.menu.items.len == 0) return abi.CANCELLED;

    popupState().window = w;
    popupState().root = root;
    popupState().serial = input.popup_serial;
    runtime.retain(root);

    const point: n.uhdk_point = .{ .x = std.math.clamp(cmd.point.x, 0, @as(f32, @floatFromInt(@max(0, w.width - 1)))), .y = std.math.clamp(cmd.point.y, 0, @as(f32, @floatFromInt(@max(0, w.height - 1)))) };
    const p = create(root, null, @intFromFloat(point.x), @intFromFloat(point.y), 1) catch {
        runtime.release(root);
        popupState().* = .{};
        return abi.OOM;
    };

    popupState().top = p;
    popupState().request = id;
    Input.beginPopup();
    input.popup_serial = 0; // A root grab consumes its triggering action.
    return n.Z_DEFERRED;
}

fn create(menu: *Resource, parent: ?*Panel, x: i32, y: i32, anchor_height: i32) !*Panel {
    const p = try backend().app.gpa.create(Panel);
    p.* = .{ .parent = parent, .menu = menu, .scale = @intCast(std.math.clamp((popupState().window.?.scale + 119) / 120, 1, 4)), .deadline = runtime.now(backend().app.io) + 5 * std.time.ns_per_s };
    errdefer destroy(p);
    for (menu.payload.menu.items) |item| {
        var buffer: [96]u8 = undefined;
        p.width = @max(p.width, 60 + Bitmap.width(abi.textBytes(item.label)) + Bitmap.width(Menu.shortcut(item, &buffer)));
        p.total += rowHeight(item);
    }

    p.width = @min(p.width, 480);
    p.height = @min(p.total, 480);
    p.pending_width = p.width;
    p.pending_height = p.height;
    p.surface = c.wl_compositor_create_surface(backend().compositor) orelse return error.OutOfMemory;
    if (c.wl_surface_add_listener(p.surface, &surface_listener, p) != 0) return error.OutOfMemory;

    p.xdg = c.xdg_wm_base_get_xdg_surface(backend().shell, p.surface) orelse return error.OutOfMemory;
    if (c.xdg_surface_add_listener(p.xdg, &xdg_listener, p) != 0) return error.OutOfMemory;

    const pos = c.xdg_wm_base_create_positioner(backend().shell) orelse return error.OutOfMemory;
    defer c.xdg_positioner_destroy(pos);
    c.xdg_positioner_set_size(pos, p.width, p.height);
    c.xdg_positioner_set_anchor_rect(pos, x, y, 1, @max(1, anchor_height));
    c.xdg_positioner_set_anchor(pos, if (parent != null) c.XDG_POSITIONER_ANCHOR_TOP_RIGHT else c.XDG_POSITIONER_ANCHOR_BOTTOM_LEFT);
    c.xdg_positioner_set_gravity(pos, c.XDG_POSITIONER_GRAVITY_BOTTOM_RIGHT);
    c.xdg_positioner_set_constraint_adjustment(pos, c.XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_FLIP_X | c.XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_X | c.XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_SLIDE_Y | c.XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_RESIZE_X | c.XDG_POSITIONER_CONSTRAINT_ADJUSTMENT_RESIZE_Y);
    p.popup = c.xdg_surface_get_popup(p.xdg, if (parent) |v| v.xdg else popupState().window.?.xdg, pos) orelse return error.OutOfMemory;
    if (c.xdg_popup_add_listener(p.popup, &popup_listener, p) != 0) return error.OutOfMemory;

    c.xdg_popup_grab(p.popup, Input.state().seat, popupState().serial);
    c.wl_surface_commit(p.surface);
    return p;
}

fn configure(raw: ?*anyopaque, _: ?*c.struct_xdg_popup, _: i32, _: i32, width: i32, height: i32) callconv(.c) void {
    const p = panel(raw);
    if (width < 1 or height < 1 or width > 1024 or height > 1024) {
        finish(n.UHDK_STATUS_OS_ERROR);
        return;
    }

    // Geometry belongs to the next xdg_surface.configure, which can arrive in
    // another socket read. Do not render/commit it before acknowledging that.
    p.pending_width = width;
    p.pending_height = height;
    p.configured = false;
    p.deadline = runtime.now(backend().app.io) + 5 * std.time.ns_per_s;
}

fn configured(raw: ?*anyopaque, _: ?*c.struct_xdg_surface, serial: u32) callconv(.c) void {
    const p = panel(raw);
    c.xdg_surface_ack_configure(p.xdg, serial);
    if (p.width != p.pending_width or p.height != p.pending_height) {
        for (&p.buffers) |*buf| freeBuffer(buf);
        p.width = p.pending_width;
        p.height = p.pending_height;
        p.scroll = std.math.clamp(p.scroll, 0, @max(0, p.total - p.height));
    }

    p.configured = true;
    p.deadline = 0;
    p.dirty = true;
    render(p) catch finish(abi.OOM);
}

fn done(raw: ?*anyopaque, _: ?*c.struct_xdg_popup) callconv(.c) void {
    const p = panel(raw);
    if (p.parent) |parent| {
        closeChildren(parent);
        popupState().hover_at = 0;
    } else finish(abi.CANCELLED);
}

fn repositioned(_: ?*anyopaque, _: ?*c.struct_xdg_popup, _: u32) callconv(.c) void {}
const popup_listener: c.struct_xdg_popup_listener = .{ .configure = configure, .popup_done = done, .repositioned = repositioned };
const xdg_listener: c.struct_xdg_surface_listener = .{ .configure = configured };
fn enter(_: ?*anyopaque, _: ?*c.struct_wl_surface, _: ?*c.struct_wl_output) callconv(.c) void {}

fn scale(raw: ?*anyopaque, _: ?*c.struct_wl_surface, value: i32) callconv(.c) void {
    const p = panel(raw);
    const next = std.math.clamp(value, 1, 4);
    if (next == p.scale) return;
    p.scale = next;
    for (&p.buffers) |*buf| freeBuffer(buf);
    p.dirty = true;
}

fn transform(_: ?*anyopaque, _: ?*c.struct_wl_surface, _: u32) callconv(.c) void {}
const surface_listener: c.struct_wl_surface_listener = .{ .enter = enter, .leave = enter, .preferred_buffer_scale = scale, .preferred_buffer_transform = transform };
fn released(raw: ?*anyopaque, proxy: ?*c.struct_wl_buffer) callconv(.c) void {
    const p = panel(raw);
    for (&p.buffers) |*buf| if (buf.proxy == proxy) {
        buf.busy = false;
    };
}

const buffer_listener: c.struct_wl_buffer_listener = .{ .release = released };
fn allocateBuffer(p: *Panel, buf: *Buffer) !void {
    const size: usize = @intCast(p.width * p.height * p.scale * p.scale * 4);
    const fd = c.memfd_create("uhdk-menu", c.MFD_CLOEXEC);
    if (fd < 0) return error.OutOfMemory;
    defer _ = c.close(fd);
    if (c.ftruncate(fd, @intCast(size)) != 0) return error.OutOfMemory;

    const mapping = c.mmap(null, size, c.PROT_READ | c.PROT_WRITE, c.MAP_SHARED, fd, 0);
    if (mapping == c.MAP_FAILED) return error.OutOfMemory;

    buf.mapping = mapping;
    buf.size = size;
    errdefer freeBuffer(buf);

    const pool = c.wl_shm_create_pool(backend().desktop.shm, fd, @intCast(size)) orelse return error.OutOfMemory;
    defer c.wl_shm_pool_destroy(pool);
    buf.proxy = c.wl_shm_pool_create_buffer(pool, 0, p.width * p.scale, p.height * p.scale, p.width * p.scale * 4, c.WL_SHM_FORMAT_ARGB8888) orelse return error.OutOfMemory;
    if (c.wl_buffer_add_listener(buf.proxy, &buffer_listener, p) != 0) return error.OutOfMemory;
}

fn render(p: *Panel) !void {
    if (!p.configured or !p.dirty) return;

    const buf: *Buffer = for (&p.buffers) |*value| {
        if (!value.busy) break value;
    } else return;
    if (buf.proxy == null) try allocateBuffer(p, buf);

    const words: [*]u32 = @ptrCast(@alignCast(buf.mapping.?));
    const canvas: Bitmap.Canvas = .{ .pixels = words[0 .. buf.size / 4], .width = p.width, .height = p.height, .scale = p.scale };
    paint(canvas, p.menu.payload.menu.items, p.selected, p.scroll, backend().portal.preferences.appearance == n.UHDK_APPEARANCE_LIGHT);
    c.wl_surface_set_buffer_scale(p.surface, p.scale);
    c.xdg_surface_set_window_geometry(p.xdg, 0, 0, p.width, p.height);
    c.wl_surface_attach(p.surface, buf.proxy, 0, 0);
    c.wl_surface_damage_buffer(p.surface, 0, 0, p.width * p.scale, p.height * p.scale);
    c.wl_surface_commit(p.surface);
    buf.busy = true;
    p.dirty = false;
}

pub fn paint(canvas: Bitmap.Canvas, items: []const n.uhdk_menu_item, selected: ?usize, scroll_offset: i32, light: bool) void {
    const background: u32 = if (light) 0xf6f6f6 else 0x292c30;
    const foreground: u32 = if (light) 0x202124 else 0xf1f2f3;
    const border: u32 = if (light) 0xc4c7ca else 0x53585e;
    canvas.rect(0, 0, canvas.width, canvas.height, background);

    var y: i32 = 4 - scroll_offset;
    for (items, 0..) |item, i| {
        const height = rowHeight(item);
        defer y += height;
        if (y + height <= 4 or y >= canvas.height - 4) continue;
        if (item.flags & n.UHDK_MENU_SEPARATOR != 0) {
            canvas.rect(8, y + 4, canvas.width - 16, 1, border);
            continue;
        }

        const color: u32 = if (item.flags & n.UHDK_MENU_DISABLED != 0) (if (light) @as(u32, 0x85888c) else 0x8d939a) else if (selected == i) 0xffffff else foreground;
        if (selected == i and usable(item)) canvas.rect(3, y, canvas.width - 6, height, 0x2969b0);
        if (item.flags & n.UHDK_MENU_CHECKED != 0) {
            for (0..4) |j| canvas.rect(10 + @as(i32, @intCast(j)), y + 12 + @as(i32, @intCast(j)), 2, 2, color);
            for (0..7) |j| canvas.rect(13 + @as(i32, @intCast(j)), y + 15 - @as(i32, @intCast(j)), 2, 2, color);
        }

        var storage: [96]u8 = undefined;
        const shortcut = Menu.shortcut(item, &storage);
        const shortcut_width = @min(Bitmap.width(shortcut), @max(0, @divTrunc(canvas.width, 2) - 30));
        const label_width = @max(0, canvas.width - 52 - (if (shortcut.len != 0) shortcut_width + 18 else 0));
        canvas.text(abi.textBytes(item.label), 28, y + 18, label_width, color);
        if (shortcut.len != 0) canvas.text(shortcut, canvas.width - 22 - shortcut_width, y + 18, shortcut_width, color);
        if (item.submenu != null) for (0..5) |j| {
            const offset: i32 = @intCast(j);
            canvas.rect(canvas.width - 13 + offset, y + 8 + offset, 1, 9 - 2 * offset, color);
        };
    }

    // Padding masks partially scrolled rows and keeps the border intact.
    canvas.rect(0, 0, canvas.width, 4, background);
    canvas.rect(0, canvas.height - 4, canvas.width, 4, background);
    canvas.rect(0, 0, canvas.width, 1, border);
    canvas.rect(0, canvas.height - 1, canvas.width, 1, border);
    canvas.rect(0, 0, 1, canvas.height, border);
    canvas.rect(canvas.width - 1, 0, 1, canvas.height, border);
    if (scroll_offset > 0) canvas.rect(@divTrunc(canvas.width, 2) - 5, 1, 10, 2, foreground);
    if (y > canvas.height - 4) canvas.rect(@divTrunc(canvas.width, 2) - 5, canvas.height - 3, 10, 2, foreground);
}

fn choose(p: *Panel, index: ?usize) void {
    if (p.selected == index) return;
    closeChildren(p);
    p.selected = index;
    p.pressed = null;
    p.dirty = true;
    popupState().hover_at = if (index != null and p.menu.payload.menu.items[index.?].submenu != null) runtime.now(backend().app.io) + 200 * std.time.ns_per_ms else 0;
}

fn hit(p: *Panel, x: f32, y: f32) ?usize {
    if (x < 3 or x >= @as(f32, @floatFromInt(p.width - 3)) or y < 4 or y >= @as(f32, @floatFromInt(p.height - 4))) return null;

    var top: i32 = 4 - p.scroll;
    for (p.menu.payload.menu.items, 0..) |item, i| {
        const bottom = top + rowHeight(item);
        if (y >= @as(f32, @floatFromInt(top)) and y < @as(f32, @floatFromInt(bottom))) return if (usable(item)) i else null;

        top = bottom;
    }

    return null;
}

pub fn pointerEnter(surface: ?*c.struct_wl_surface, x: f32, y: f32, serial: u32) bool {
    popupState().pointer = lookup(surface);

    const p = popupState().pointer orelse return false;
    const input = Input.state();
    if (input.cursor_device != null) c.wp_cursor_shape_device_v1_set_shape(input.cursor_device, serial, c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT);
    choose(p, hit(p, x, y));
    return true;
}

pub fn pointerLeave() void {
    popupState().pointer = null;
    popupState().hover_at = 0;
}

pub fn motion(x: f32, y: f32) void {
    if (popupState().pointer) |p| choose(p, hit(p, x, y));
}

pub fn button(code: u32, down: bool, serial: u32) void {
    if (down) popupState().serial = serial;

    const p = popupState().pointer orelse {
        if (down) finish(abi.CANCELLED);
        return;
    };

    if (code != 0x110) return;
    if (down) p.pressed = p.selected else if (p.pressed != null and p.pressed == p.selected) select(p);
}

fn openChild(p: *Panel) void {
    popupState().hover_at = 0;

    const index = p.selected orelse return;
    const item = p.menu.payload.menu.items[index];
    if (!usable(item) or item.submenu == null) return;
    closeChildren(p);

    const menu: *Resource = @ptrCast(@alignCast(item.submenu.?));
    if (menu.payload.menu.items.len == 0) return;

    const y = std.math.clamp(rowY(p, index), 0, p.height - 1);
    const child = create(menu, p, p.width - 1, y, @min(26, p.height - y)) catch {
        finish(abi.OOM);
        return;
    };

    popupState().top = child;
}

fn select(p: *Panel) void {
    const index = p.selected orelse return;
    const item = &p.menu.payload.menu.items[index];
    if (!usable(item.*)) return;
    if (item.submenu != null) {
        openChild(p);
        return;
    }

    Menu.activate(popupState().window.?, item, Input.id());
    finish(abi.OK); // Command event must precede request completion.
}

fn reveal(p: *Panel) void {
    const index = p.selected orelse return;
    const y = rowY(p, index);
    if (y < 4) p.scroll -= 4 - y;
    if (y + 26 > p.height - 4) p.scroll += y + 26 - (p.height - 4);
    p.scroll = std.math.clamp(p.scroll, 0, @max(0, p.total - p.height));
    p.dirty = true;
}

fn move(p: *Panel, forward: bool) void {
    const items = p.menu.payload.menu.items;
    if (items.len == 0) return;

    var index = p.selected orelse (if (forward) items.len - 1 else 0);
    for (0..items.len) |_| {
        index = if (forward) (index + 1) % items.len else (index + items.len - 1) % items.len;
        if (usable(items[index])) {
            choose(p, index);
            popupState().hover_at = 0;
            reveal(p);
            return;
        }
    }
}

pub fn key(logical: u32, down: bool, serial: u32) void {
    if (!down) return;

    const p = popupState().top orelse return;
    popupState().serial = serial;
    switch (logical) {
        n.UHDK_KEY_ESCAPE => finish(abi.CANCELLED),
        n.UHDK_KEY_UP => move(p, false),
        n.UHDK_KEY_DOWN, n.UHDK_KEY_TAB => move(p, true),
        n.UHDK_KEY_HOME => {
            choose(p, null);
            move(p, true);
        },
        n.UHDK_KEY_END => {
            choose(p, null);
            move(p, false);
        },
        n.UHDK_KEY_RIGHT => {
            openChild(p);
            if (popupState().top != p and popupState().top != null) move(popupState().top.?, true);
        },
        n.UHDK_KEY_LEFT => if (p.parent) |parent| {
            closeChildren(parent);
            popupState().hover_at = 0;
        },
        n.UHDK_KEY_ENTER, ' ' => select(p),
        else => {},
    }
}

pub fn scroll(delta: f32) void {
    const p = popupState().pointer orelse return;
    closeChildren(p);
    p.scroll = std.math.clamp(p.scroll + @as(i32, @intFromFloat(std.math.clamp(delta, -480, 480))), 0, @max(0, p.total - p.height));
    p.selected = null;
    p.pressed = null;
    p.dirty = true;
    popupState().hover_at = 0;
}

pub fn flags() void {
    var cursor = popupState().top;
    while (cursor) |p| : (cursor = p.parent) {
        p.dirty = true;
        if (p.selected) |index| if (!usable(p.menu.payload.menu.items[index])) {
            closeChildren(p);
            p.selected = null;
            p.pressed = null;
        };
    }
}

pub fn tick() i32 {
    if (!active()) return -1;

    const now = runtime.now(backend().app.io);
    if (popupState().hover_at != 0 and now >= popupState().hover_at) {
        if (popupState().pointer) |p| openChild(p);
        popupState().hover_at = 0;
    }

    var cursor = popupState().top;
    var timeout: i32 = if (popupState().hover_at != 0) 25 else -1;
    while (cursor) |p| : (cursor = p.parent) {
        if (!p.configured) {
            if (now >= p.deadline) {
                finish(abi.UNAVAILABLE);
                return -1;
            }

            timeout = 100;
        }

        render(p) catch {
            finish(abi.OOM);
            return -1;
        };
    }

    return timeout;
}
