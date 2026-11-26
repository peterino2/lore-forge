//! Core Wayland selection and copy-only URI drops. Transfers keep their offers
//! and sources alive until the nonblocking pipe closes, independent of focus.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const Input = @import("Input.zig");
const Files = @import("Files.zig");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
const Offer = struct {
    next: ?*Offer = null,
    proxy: ?*c.struct_wl_data_offer,
    refs: usize = 1,
    text: ?[*:0]const u8 = null,
    uris: bool = false,
    actions: u32 = 0,
    action: u32 = 0,
};

const Source = struct {
    next: ?*Source = null,
    proxy: ?*c.struct_wl_data_source,
    bytes: []u8,
    refs: usize = 1,
};

const Transfer = struct {
    next: ?*Transfer = null,
    fd: c_int,
    request: u64 = 0,
    offer: ?*Offer = null,
    source: ?*Source = null,
    window: ?*native.Window = null,
    position: n.uhdk_point = .{ .x = 0, .y = 0 },
    bytes: std.ArrayList(u8) = .empty,
    offset: usize = 0,
    limit: u64 = 0,
    deadline: u64,
};

pub const State = struct {
    manager: ?*c.struct_wl_data_device_manager = null,
    device: ?*c.struct_wl_data_device = null,
    offers: ?*Offer = null,
    sources: ?*Source = null,
    selection: ?*Offer = null,
    drag: ?*Offer = null,
    drag_window: ?*native.Window = null,
    drag_serial: u32 = 0,
    position: n.uhdk_point = .{ .x = 0, .y = 0 },
    transfers: ?*Transfer = null,
};

fn backend() *native.Backend {
    return native.instance.?;
}

fn dataState() *State {
    return &backend().data;
}

fn data(comptime T: type, raw: ?*anyopaque) *T {
    return @ptrCast(@alignCast(raw.?));
}

pub fn global(registry: ?*c.struct_wl_registry, name: u32, interface: []const u8, version: u32) void {
    if (std.mem.eql(u8, interface, "wl_data_device_manager") and version >= 3)
        dataState().manager = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wl_data_device_manager_interface, 3));
}

pub fn setup() void {
    if (dataState().manager != null and Input.state().seat != null and dataState().device == null) {
        dataState().device = c.wl_data_device_manager_get_data_device(dataState().manager, Input.state().seat);
        if (dataState().device != null) _ = c.wl_data_device_add_listener(dataState().device, &device_listener, null);
    }

    native.setCapability(n.UHDK_CAP_CLIPBOARD, dataState().device != null);
    native.setCapability(n.UHDK_CAP_DROP_FILES, dataState().device != null);
}

fn unref(o: *Offer) void {
    o.refs -= 1;
    if (o.refs != 0) return;

    var link = &dataState().offers;
    while (link.* != o) link = &link.*.?.next;
    link.* = o.next;
    c.wl_data_offer_destroy(o.proxy);
    backend().app.gpa.destroy(o);
}

fn offer(_: ?*anyopaque, _: ?*c.struct_wl_data_device, proxy: ?*c.struct_wl_data_offer) callconv(.c) void {
    const o = backend().app.gpa.create(Offer) catch {
        c.wl_data_offer_destroy(proxy);
        return;
    };

    o.* = .{ .next = dataState().offers, .proxy = proxy };
    dataState().offers = o;
    _ = c.wl_data_offer_add_listener(proxy, &offer_listener, o);
}

fn mime(raw: ?*anyopaque, _: ?*c.struct_wl_data_offer, name: [*c]const u8) callconv(.c) void {
    const o = data(Offer, raw);
    const str = std.mem.span(name);
    if (std.mem.eql(u8, str, "text/plain;charset=utf-8")) o.text = "text/plain;charset=utf-8" else if (std.mem.eql(u8, str, "text/plain") and o.text == null) o.text = "text/plain";
    if (std.mem.eql(u8, str, "text/uri-list")) o.uris = true;
}

fn actions(raw: ?*anyopaque, _: ?*c.struct_wl_data_offer, value: u32) callconv(.c) void {
    data(Offer, raw).actions = value;
}

fn action(raw: ?*anyopaque, _: ?*c.struct_wl_data_offer, value: u32) callconv(.c) void {
    data(Offer, raw).action = value;
}

const offer_listener: c.struct_wl_data_offer_listener = .{ .offer = mime, .source_actions = actions, .action = action };
fn lookup(proxy: ?*c.struct_wl_data_offer) ?*Offer {
    var o = dataState().offers;
    while (o) |item| : (o = item.next) if (item.proxy == proxy) return item;
    return null;
}

fn selection(_: ?*anyopaque, _: ?*c.struct_wl_data_device, proxy: ?*c.struct_wl_data_offer) callconv(.c) void {
    if (dataState().selection) |old| unref(old);
    dataState().selection = lookup(proxy); // Takes the initial offer reference.
}

fn enter(_: ?*anyopaque, _: ?*c.struct_wl_data_device, serial: u32, surface: ?*c.struct_wl_surface, x: i32, y: i32, proxy: ?*c.struct_wl_data_offer) callconv(.c) void {
    leave(null, null);
    dataState().drag = lookup(proxy);
    dataState().drag_window = Input.find(surface);
    dataState().drag_serial = serial;
    dataState().position = .{ .x = @as(f32, @floatFromInt(x)) / 256, .y = @as(f32, @floatFromInt(y)) / 256 };
    negotiate();
}

fn negotiate() void {
    const o = dataState().drag orelse return;
    const accepted = o.uris and dataState().drag_window != null and dataState().drag_window.?.drop_enabled;
    c.wl_data_offer_accept(o.proxy, dataState().drag_serial, if (accepted) "text/uri-list" else null);
    c.wl_data_offer_set_actions(o.proxy, if (accepted) c.WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY else 0, if (accepted) c.WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY else 0);
}

fn leave(_: ?*anyopaque, _: ?*c.struct_wl_data_device) callconv(.c) void {
    if (dataState().drag) |o| unref(o);
    dataState().drag = null;
    dataState().drag_window = null;
}

fn motion(_: ?*anyopaque, _: ?*c.struct_wl_data_device, _: u32, x: i32, y: i32) callconv(.c) void {
    dataState().position = .{ .x = @as(f32, @floatFromInt(x)) / 256, .y = @as(f32, @floatFromInt(y)) / 256 };
}

fn drop(_: ?*anyopaque, _: ?*c.struct_wl_data_device) callconv(.c) void {
    const o = dataState().drag orelse return;
    const w = dataState().drag_window orelse return;
    if (!w.drop_enabled or !o.uris or o.action != c.WL_DATA_DEVICE_MANAGER_DND_ACTION_COPY) return;
    _ = receive(o, "text/uri-list", 0, 16 * 1024 * 1024, w);

    // drop ends the drag session; no leave is required after a successful drop.
    leave(null, null);
}

const device_listener: c.struct_wl_data_device_listener = .{ .data_offer = offer, .enter = enter, .leave = leave, .motion = motion, .drop = drop, .selection = selection };
pub fn enable(w: *native.Window, enabled: bool) u32 {
    if (dataState().device == null) return n.UHDK_STATUS_UNSUPPORTED;

    w.drop_enabled = enabled;
    if (dataState().drag_window == w) negotiate();
    return abi.OK;
}

fn sourceUnref(source: *Source) void {
    source.refs -= 1;
    if (source.refs != 0) return;

    var link = &dataState().sources;
    while (link.* != source) link = &link.*.?.next;
    link.* = source.next;
    backend().app.gpa.free(source.bytes);
    backend().app.gpa.destroy(source);
}

fn target(_: ?*anyopaque, _: ?*c.struct_wl_data_source, _: [*c]const u8) callconv(.c) void {}

fn send(raw: ?*anyopaque, _: ?*c.struct_wl_data_source, name: [*c]const u8, fd: i32) callconv(.c) void {
    const source = data(Source, raw);
    const str = std.mem.span(name);
    if ((!std.mem.eql(u8, str, "text/plain;charset=utf-8") and !std.mem.eql(u8, str, "text/plain")) or c.z_linux_nonblock(fd) != 0) {
        _ = c.close(fd);
        return;
    }

    const transfer = backend().app.gpa.create(Transfer) catch {
        _ = c.close(fd);
        return;
    };

    source.refs += 1;
    transfer.* = .{ .next = dataState().transfers, .fd = fd, .source = source, .deadline = runtime.now(backend().app.io) + 10 * std.time.ns_per_s };
    dataState().transfers = transfer;
}

fn cancelled(raw: ?*anyopaque, proxy: ?*c.struct_wl_data_source) callconv(.c) void {
    const source = data(Source, raw);
    c.wl_data_source_destroy(proxy);
    source.proxy = null;
    sourceUnref(source);
}

fn unused(_: ?*anyopaque, _: ?*c.struct_wl_data_source) callconv(.c) void {}

fn unusedAction(_: ?*anyopaque, _: ?*c.struct_wl_data_source, _: u32) callconv(.c) void {}
const source_listener: c.struct_wl_data_source_listener = .{ .target = target, .send = send, .cancelled = cancelled, .dnd_drop_performed = unused, .dnd_finished = unused, .action = unusedAction };
pub fn write(text: n.uhdk_text) u32 {
    if (dataState().device == null) return n.UHDK_STATUS_UNSUPPORTED;

    const input = Input.state();
    // Selection changes require an actual input serial. Never queue a write to
    // hijack an unrelated future keystroke when the app has no input focus.
    if (input.key_focus == null or input.serial == 0) return abi.UNAVAILABLE;

    const source = backend().app.gpa.create(Source) catch return abi.OOM;
    const bytes = backend().app.gpa.dupe(u8, abi.textBytes(text)) catch {
        backend().app.gpa.destroy(source);
        return abi.OOM;
    };

    const proxy = c.wl_data_device_manager_create_data_source(dataState().manager) orelse {
        backend().app.gpa.free(bytes);
        backend().app.gpa.destroy(source);
        return abi.OOM;
    };

    source.* = .{ .next = dataState().sources, .proxy = proxy, .bytes = bytes };
    dataState().sources = source;
    _ = c.wl_data_source_add_listener(proxy, &source_listener, source);
    c.wl_data_source_offer(proxy, "text/plain;charset=utf-8");
    c.wl_data_source_offer(proxy, "text/plain");
    c.wl_data_device_set_selection(dataState().device, proxy, input.serial);
    return abi.OK;
}

pub fn read(id: u64, limit: u64) u32 {
    if (dataState().device == null) return n.UHDK_STATUS_UNSUPPORTED;
    if (Input.state().key_focus == null) return abi.UNAVAILABLE;

    const o = dataState().selection orelse return n.UHDK_STATUS_NOT_FOUND;
    const format = o.text orelse return n.UHDK_STATUS_NOT_FOUND;
    return receive(o, format, id, limit, null);
}

fn receive(o: *Offer, format: [*:0]const u8, id: u64, limit: u64, w: ?*native.Window) u32 {
    var fds: [2]c_int = undefined;
    if (c.z_linux_pipe(&fds) != 0) return n.UHDK_STATUS_OS_ERROR;

    const transfer = backend().app.gpa.create(Transfer) catch {
        _ = c.close(fds[0]);
        _ = c.close(fds[1]);
        return abi.OOM;
    };

    o.refs += 1;
    transfer.* = .{ .next = dataState().transfers, .fd = fds[0], .request = id, .offer = o, .window = w, .position = dataState().position, .limit = limit, .deadline = runtime.now(backend().app.io) + 10 * std.time.ns_per_s };
    dataState().transfers = transfer;
    c.wl_data_offer_receive(o.proxy, format, fds[1]);
    _ = c.close(fds[1]);
    return n.Z_DEFERRED;
}

pub fn poll(fds: *std.ArrayList(c.struct_pollfd)) !void {
    var t = dataState().transfers;
    while (t) |item| : (t = item.next) try fds.append(backend().app.gpa, .{ .fd = item.fd, .events = if (item.source != null) c.POLLOUT else c.POLLIN, .revents = 0 });
}

pub fn tick() i32 {
    var t = dataState().transfers;
    while (t) |item| {
        t = item.next;
        if (runtime.now(backend().app.io) >= item.deadline) {
            finish(item, abi.UNAVAILABLE);
            continue;
        }

        if (item.source) |source| {
            const bytes = source.bytes[item.offset..];
            if (bytes.len == 0) {
                finish(item, abi.OK);
                continue;
            }

            const amount = c.z_linux_pipe_write(item.fd, bytes.ptr, @min(bytes.len, 65536));
            if (amount > 0) item.offset += @intCast(amount) else if (amount < 0 and c.z_linux_errno() != c.EAGAIN and c.z_linux_errno() != c.EINTR) finish(item, abi.UNAVAILABLE);
        } else {
            var buffer: [65536]u8 = undefined;
            const amount = c.z_linux_read(item.fd, &buffer, buffer.len);
            if (amount == 0) finish(item, abi.OK) else if (amount > 0) {
                const length: usize = @intCast(amount);
                if (length > item.limit -| item.bytes.items.len) {
                    finish(item, n.UHDK_STATUS_BUFFER_TOO_SMALL);
                    continue;
                }

                item.bytes.appendSlice(backend().app.gpa, buffer[0..length]) catch {
                    finish(item, abi.OOM);
                    continue;
                };
            } else if (c.z_linux_errno() != c.EAGAIN and c.z_linux_errno() != c.EINTR) finish(item, abi.UNAVAILABLE);
        }
    }

    return if (dataState().transfers != null) 100 else -1;
}

fn finish(t: *Transfer, status: u32) void {
    if (t.request != 0) {
        var result = std.mem.zeroes(n.z_request_result);
        result.value.text = abi.textSpan(t.bytes.items);
        n.z_complete(runtime.toAppHandle(backend().app), t.request, if (status == abi.OK and !std.unicode.utf8ValidateSlice(t.bytes.items)) abi.INVALID else status, &result);
    } else if (t.window) |w| {
        if (status == abi.OK and w.drop_enabled and emitDrop(w, t.bytes.items, t.position)) c.wl_data_offer_finish(t.offer.?.proxy);
    }

    var link = &dataState().transfers;
    while (link.* != t) link = &link.*.?.next;
    link.* = t.next;
    _ = c.close(t.fd);
    if (t.offer) |o| unref(o);
    if (t.source) |source| sourceUnref(source);
    t.bytes.deinit(backend().app.gpa);
    backend().app.gpa.destroy(t);
}

fn emitDrop(w: *native.Window, bytes: []const u8, position: n.uhdk_point) bool {
    var files: std.ArrayList(?*n.uhdk_file) = .empty;
    defer {
        for (files.items) |file| n.uhdk_file_release(file);
        files.deinit(backend().app.gpa);
    }

    var lines = std.mem.splitScalar(u8, bytes, '\n');
    while (lines.next()) |line| {
        const uri = std.mem.trim(u8, line, "\r");
        if (uri.len == 0 or uri[0] == '#') continue;

        const path = Files.decode(backend().app.gpa, uri) catch return false;
        defer backend().app.gpa.free(path);

        const file = n.z_file_from_url(runtime.toAppHandle(backend().app), .{ .ptr = path.ptr, .len = path.len }, null) orelse return false;
        files.append(backend().app.gpa, file) catch {
            n.uhdk_file_release(file);
            return false;
        };
    }

    if (files.items.len == 0) return false;

    var event = std.mem.zeroes(n.z_event);
    event.type = n.UHDK_EVENT_DROP_FILES;
    event.data.drop_files = .{ .files = .{ .ptr = files.items.ptr, .len = files.items.len }, .position = position };
    Input.send(w, &event);
    return true;
}

pub fn cancel(id: u64) bool {
    var t = dataState().transfers;
    while (t) |item| : (t = item.next) if (item.request == id) {
        finish(item, abi.CANCELLED);
        return true;
    };
    return false;
}

pub fn forget(w: *native.Window) void {
    if (dataState().drag_window == w) {
        dataState().drag_window = null;
        negotiate();
    }

    var t = dataState().transfers;
    while (t) |item| {
        t = item.next;
        if (item.window == w) {
            item.window = null;
            finish(item, abi.CANCELLED);
        }
    }
}

pub fn releaseSeat() void {
    while (dataState().transfers) |t| finish(t, abi.CANCELLED);
    dataState().selection = null;
    dataState().drag = null;
    dataState().drag_window = null;
    while (dataState().offers) |o| unref(o);
    while (dataState().sources) |source| {
        if (source.proxy != null) c.wl_data_source_destroy(source.proxy);
        sourceUnref(source);
    }

    if (dataState().device != null) c.wl_data_device_release(dataState().device);
    dataState().device = null;
    native.setCapability(n.UHDK_CAP_CLIPBOARD, false);
    native.setCapability(n.UHDK_CAP_DROP_FILES, false);
}

pub fn deinit() void {
    releaseSeat();
    if (dataState().manager != null) c.wl_data_device_manager_destroy(dataState().manager);
    dataState().manager = null;
}
