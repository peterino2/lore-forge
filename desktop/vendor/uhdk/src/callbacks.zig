//! C ABI entry points for callbacks.
const std = @import("std");
const c = @import("native");
const abi = @import("abi.zig");
const runtime = @import("runtime.zig");

export fn z_tray_desc(handle: ?*c.uhdk_tray) [*c]const c.uhdk_tray_desc {
    return &runtime.fromObjectHandle(handle).payload.tray.snapshot.?.desc;
}

export fn z_tray_state(handle: ?*c.uhdk_tray, available: c.uhdk_bool, status: c.uhdk_status) void {
    const object = runtime.fromObjectHandle(handle);
    if (!object.alive) return;
    const state = &object.payload.tray.state;
    if (state.available == available and state.status == status) return;
    state.available = available;
    state.status = status;
    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_TRAY_STATE;
    event.data.tray_state = .{ .tray = handle, .state = state.* };
    c.z_emit(runtime.toAppHandle(object.app), &event);
}

export fn z_tray_activate(handle: ?*c.uhdk_tray, activation: c.uhdk_tray_activation) void {
    const object = runtime.fromObjectHandle(handle);
    if (!object.alive) return;
    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_TRAY_ACTIVATE;
    event.data.tray = .{ .tray = handle, .activation = activation };
    c.z_emit(runtime.toAppHandle(object.app), &event);
}

export fn z_tray_command(handle: ?*c.uhdk_tray, item: [*c]const c.uhdk_menu_item) void {
    const object = runtime.fromObjectHandle(handle);
    if (!object.alive or item == null or item.*.flags & (c.UHDK_MENU_DISABLED | c.UHDK_MENU_SEPARATOR) != 0 or item.*.submenu != null) return;
    var event = std.mem.zeroes(c.z_event);
    event.type = if (item.*.role == c.UHDK_MENU_ROLE_QUIT) c.UHDK_EVENT_QUIT_REQUESTED else c.UHDK_EVENT_MENU_COMMAND;
    event.data.menu = .{ .command_id = item.*.command_id, .tray = handle };
    c.z_emit(runtime.toAppHandle(object.app), &event);
}

export fn z_emit(handle: ?*c.uhdk_session, event: [*c]const c.z_event) void {
    runtime.emit(handle, event);
}

export fn z_complete(
    handle: ?*c.uhdk_session,
    id: u64,
    status: abi.Status,
    result: [*c]const c.z_request_result,
) void {
    runtime.complete(handle, id, status, result);
}

export fn z_object_native(handle: ?*anyopaque) ?*anyopaque {
    return if (handle == null) null else runtime.fromObjectHandle(handle).native;
}

export fn z_object_set_native(handle: ?*anyopaque, native: ?*anyopaque) void {
    runtime.fromObjectHandle(handle).native = native;
}

export fn z_object_kind(handle: ?*anyopaque) u32 {
    return runtime.fromObjectHandle(handle).kind();
}

export fn z_object_app(handle: ?*anyopaque) ?*c.uhdk_session {
    return runtime.toAppHandle(runtime.fromObjectHandle(handle).app);
}

export fn z_metrics(handle: ?*c.uhdk_window, value: [*c]const c.uhdk_window_metrics) void {
    const object = runtime.fromObjectHandle(handle);
    object.app.lock();
    object.payload.window.metrics = value.*;
    object.app.unlock();

    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_WINDOW_METRICS;
    event.window = handle;
    event.data.metrics = value.*;
    c.z_emit(runtime.toAppHandle(object.app), &event);
}

export fn z_preferences(handle: ?*c.uhdk_session, value: [*c]const c.uhdk_preferences) void {
    const application = runtime.fromAppHandle(handle);
    application.lock();
    application.preferences = value.*;
    application.unlock();

    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_PREFERENCES_CHANGED;
    event.data.preferences = value.*;
    c.z_emit(handle, &event);
}

export fn z_file_init(
    handle: ?*c.uhdk_file,
    path: c.uhdk_bytes,
    uri: c.uhdk_text,
    display: c.uhdk_text,
    grant: ?*anyopaque,
) abi.Status {
    const object = runtime.fromObjectHandle(handle);
    const arena = object.arena.allocator();
    object.payload.file.native_path = arena.dupe(u8, abi.bytes(path)) catch return abi.OOM;
    if (@import("builtin").os.tag == .windows) {
        if (path.len % 2 != 0) return abi.INVALID;

        const wide = arena.alloc(u16, @intCast(path.len / 2)) catch return abi.OOM;
        @memcpy(std.mem.sliceAsBytes(wide), abi.bytes(path));
        object.payload.file.path = std.unicode.wtf16LeToWtf8AllocZ(arena, wide) catch return abi.OOM;
    } else {
        object.payload.file.path = arena.dupeSentinel(u8, abi.bytes(path), 0) catch return abi.OOM;
    }

    object.payload.file.uri = arena.dupe(u8, abi.textBytes(uri)) catch return abi.OOM;
    object.payload.file.display = arena.dupe(u8, abi.textBytes(display)) catch return abi.OOM;
    object.native = grant;
    return abi.OK;
}

export fn z_file_from_url(
    handle: ?*c.uhdk_session,
    path: c.uhdk_bytes,
    grant: ?*anyopaque,
) ?*c.uhdk_file {
    const object = runtime.createObject(runtime.fromAppHandle(handle), c.Z_KIND_FILE) catch return null;
    if (c.z_native_file_init(runtime.castHandle(*c.uhdk_file, object), path, .{ .ptr = null, .len = 0 }, grant) != abi.OK) {
        object.alive = false;
        return null;
    }

    return runtime.castHandle(*c.uhdk_file, object);
}

export fn z_file_path(handle: ?*c.uhdk_file) c.uhdk_bytes {
    const object = runtime.fromObjectHandle(handle);
    return .{ .ptr = object.payload.file.native_path.ptr, .len = object.payload.file.native_path.len };
}

export fn z_menu_items(handle: ?*c.uhdk_menu, len: [*c]u64) [*c]const c.uhdk_menu_item {
    const object = runtime.fromObjectHandle(handle);
    len.* = object.payload.menu.items.len;
    return object.payload.menu.items.ptr;
}

export fn z_dispatch(handle: ?*c.uhdk_session) void {
    runtime.dispatch(handle);
}

export fn z_native_failed(handle: ?*c.uhdk_session, status: abi.Status) void {
    const app = runtime.fromAppHandle(handle);
    app.lock();
    app.native_error = status;
    app.stopping = true;
    app.notify();
    app.unlock();
}
