//! C ABI entry points for windows.
const std = @import("std");
const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");

pub fn queueCreate(
    handle: ?*c.uhdk_session,
    desc: [*c]const c.z_window_desc,
    out: [*c]?*c.uhdk_window,
) abi.Status {
    if (handle == null or !abi.validDescriptor(c.z_window_desc, desc)) return abi.INVALID;
    if (out == null) return abi.INVALID;

    const d = desc.*;

    if (d.content_size.width == 0 or d.content_size.height == 0)
        return abi.INVALID;

    if (!abi.finiteSize(d.content_size) or !abi.finiteSize(d.content_size) or !abi.finiteSize(d.min_size) or !abi.finiteSize(d.max_size))
        return abi.INVALID;

    if (!validStyle(&d.style) or d.content_size.width == 0 or d.content_size.height == 0 or d.flags & ~@as(u32, c.Z_WINDOW_OPENGL) != 0)
        return abi.INVALID;

    if ((d.max_size.width != 0 and d.max_size.width < d.min_size.width) or (d.max_size.height != 0 and d.max_size.height < d.min_size.height))
        return abi.INVALID;

    if (d.parent != null and (runtime.fromObjectHandle(d.parent).app != runtime.fromAppHandle(handle) or !runtime.fromObjectHandle(d.parent).alive))
        return abi.INVALID;

    const command = runtime.createAppCommand(handle, c.Z_WINDOW) catch |err| return runtime.applicationError(err);
    const object = runtime.createObject(runtime.fromAppHandle(handle), c.Z_KIND_WINDOW) catch {
        runtime.abandon(command);
        return abi.OOM;
    };

    object.payload.window.parent = if (d.parent) |parent| runtime.fromObjectHandle(parent) else null;
    command.data.target = object;
    command.data.window = d;
    command.data.window.title = abi.copyText(command.arena.allocator(), d.title) catch {
        runtime.abandon(command);
        object.alive = false;
        return abi.OOM;
    };

    const status = runtime.submitResource(runtime.fromAppHandle(handle), command);
    if (status != abi.OK) object.alive = false;
    if (status == abi.OK) out.* = runtime.castHandle(*c.uhdk_window, object);
    return status;
}

fn validStyle(style: [*c]const c.uhdk_window_style) bool {
    return abi.validDescriptor(c.uhdk_window_style, style) and
        (style.*.decorated == 0 or style.*.decorated == 1) and
        (style.*.resizable == 0 or style.*.resizable == 1) and
        style.*.reserved == 0;
}

pub export fn uhdk_window_set_title(handle: ?*c.uhdk_window, title: c.uhdk_text) abi.Status {
    return runtime.textCommandValue(handle, c.Z_KIND_WINDOW, c.Z_TITLE, title);
}

pub export fn uhdk_window_set_size(handle: ?*c.uhdk_window, size: c.uhdk_size) abi.Status {
    if (!abi.finiteSize(size) or size.width == 0 or size.height == 0) return abi.INVALID;

    const command = runtime.createObjectCommand(handle, c.Z_KIND_WINDOW, c.Z_SIZE) catch |err| return runtime.objectError(err);
    command.data.size = size;
    return runtime.submitCommand(runtime.fromObjectHandle(handle).app, command);
}

pub export fn uhdk_window_set_state(handle: ?*c.uhdk_window, state: c.uhdk_window_state) abi.Status {
    if (state > c.UHDK_WINDOW_FULLSCREEN) return abi.INVALID;
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_STATE, state);
}

pub export fn uhdk_window_set_visible(handle: ?*c.uhdk_window, visible: c.uhdk_bool) abi.Status {
    if (visible != 0 and visible != 1) return abi.INVALID;
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_VISIBLE, @intCast(visible));
}

pub export fn uhdk_window_set_style(
    handle: ?*c.uhdk_window,
    style: [*c]const c.uhdk_window_style,
) abi.Status {
    if (!validStyle(style)) return abi.INVALID;

    const command = runtime.createObjectCommand(handle, c.Z_KIND_WINDOW, c.Z_STYLE) catch |err| return runtime.objectError(err);
    command.data.style = style.*;
    return runtime.submitCommand(runtime.fromObjectHandle(handle).app, command);
}

pub export fn uhdk_window_request_focus(handle: ?*c.uhdk_window) abi.Status {
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_FOCUS, 0);
}

pub export fn uhdk_window_get_metrics(
    handle: ?*c.uhdk_window,
    out: [*c]c.uhdk_window_metrics,
) abi.Status {
    if (handle == null) return abi.INVALID;

    const object = runtime.fromObjectHandle(handle);
    const status = runtime.validateMainThreadObjectReady(object, c.Z_KIND_WINDOW);
    if (status != abi.OK) return status;

    object.app.lock();
    defer object.app.unlock();
    return abi.writeOutput(c.uhdk_window_metrics, out, object.payload.window.metrics);
}

pub export fn uhdk_window_invalidate(handle: ?*c.uhdk_window) void {
    if (handle != null and runtime.fromObjectHandle(handle).alive) runtime.notifyCommand(runtime.fromObjectHandle(handle), c.Z_REDRAW);
}

pub export fn uhdk_window_get_native(
    handle: ?*c.uhdk_window,
    out: [*c]c.uhdk_native_window,
) abi.Status {
    if (handle == null or out == null or out.*.struct_size < @sizeOf(c.uhdk_native_window)) return abi.INVALID;

    const object = runtime.fromObjectHandle(handle);
    const status = runtime.validateMainThreadObjectReady(object, c.Z_KIND_WINDOW);
    if (status != abi.OK) return status;

    c.z_native_handles(object.native, out);
    return abi.OK;
}

pub export fn uhdk_window_create(handle: ?*c.uhdk_session, desc: [*c]const c.uhdk_window_desc, out: [*c]?*c.uhdk_window) abi.Status {
    if (out == null) return abi.INVALID;

    out.* = null;
    if (handle == null or !abi.validDescriptor(c.uhdk_window_desc, desc) or desc.*.reserved != 0) return abi.INVALID;

    const a = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(a) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;
    if (a.session_active) return c.UHDK_STATUS_BUSY;

    const session = @import("session.zig");
    const d: c.z_window_desc = .{
        .struct_size = @sizeOf(c.z_window_desc),
        .flags = 0,
        .style = desc.*.style,
        .title = desc.*.title,
        .content_size = desc.*.content_size,
        .min_size = desc.*.min_size,
        .max_size = desc.*.max_size,
        .parent = desc.*.parent,
    };

    var status = session.release(a);
    if (status != abi.OK) return status;

    var window: ?*c.uhdk_window = null;
    status = queueCreate(handle, &d, &window);
    if (status == abi.OK) status = session.ready(a, window, runtime.now(a.io) +| a.startup_timeout_ns);
    if (status != abi.OK and window != null) runtime.destroyObject(runtime.fromObjectHandle(window));

    const restored = session.acquire(a);
    if (restored != abi.OK) {
        a.session_status = restored;
        if (status == abi.OK) runtime.destroyObject(runtime.fromObjectHandle(window));
        return restored;
    }

    if (status == abi.OK) out.* = window;
    return status;
}

pub export fn uhdk_window_destroy(window: ?*c.uhdk_window) abi.Status {
    if (window == null) return abi.OK;

    const object = runtime.fromObjectHandle(window);
    const status = runtime.validateMainThreadObjectReady(object, c.Z_KIND_WINDOW);
    if (status != abi.OK) return status;
    if (object.app.session_window == window) return abi.INVALID;

    runtime.destroyObject(object);
    return abi.OK;
}
