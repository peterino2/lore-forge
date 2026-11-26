//! Main-thread application iterations. Native work runs only outside GL ownership.
const std = @import("std");
const c = @import("native");
const abi = @import("../abi.zig");
const runtime = @import("../runtime.zig");
const Application = @import("../Application.zig");
const app = @import("app.zig");
const windows = @import("windows.zig");
const graphics = @import("graphics.zig");

fn state(session: *c.uhdk_session) *Application {
    return @ptrCast(@alignCast(session));
}

fn handle(a: *Application) *c.uhdk_session {
    return runtime.toAppHandle(a);
}

pub fn acquire(a: *Application) abi.Status {
    if (!a.session_has_gl) return abi.OK;

    const window = runtime.fromObjectHandle(a.session_window);
    if (window.payload.window.bracket) return abi.OK;
    return graphics.acquire(a.session_window);
}

pub fn release(a: *Application) abi.Status {
    if (!a.session_has_gl) return abi.OK;

    const window = runtime.fromObjectHandle(a.session_window);
    if (!window.payload.window.bracket) return abi.OK;
    return graphics.release(a.session_window);
}

pub fn ready(a: *Application, resource: anytype, deadline: u64) abi.Status {
    const object = runtime.fromObjectHandle(resource);
    while (!object.ready) {
        if (!object.alive) return if (object.creation_status == abi.OK) abi.UNAVAILABLE else object.creation_status;
        if (a.native_error != abi.OK) return a.native_error;
        if (a.event_error != abi.OK) return a.event_error;

        const now = runtime.now(a.io);
        if (now >= deadline) return abi.UNAVAILABLE;

        runtime.dispatch(handle(a));
        c.z_native_pump(@min(deadline - now, 10 * std.time.ns_per_ms));
    }

    return abi.OK;
}

fn readyGl(a: *Application, deadline: u64) abi.Status {
    const window = runtime.fromObjectHandle(a.session_window);
    while (!window.payload.window.gl_ready) {
        if (!window.alive) return abi.UNAVAILABLE;
        if (a.native_error != abi.OK) return a.native_error;
        if (a.event_error != abi.OK) return a.event_error;

        const now = runtime.now(a.io);
        if (now >= deadline) return abi.UNAVAILABLE;

        runtime.dispatch(handle(a));
        c.z_native_pump(@min(deadline - now, 10 * std.time.ns_per_ms));
    }

    return window.payload.window.gl_status;
}

pub export fn uhdk_open(options: [*c]const c.uhdk_options, out: [*c]?*c.uhdk_session) abi.Status {
    if (out == null) return abi.INVALID;

    out.* = null;

    if (c.z_native_is_main_thread() == 0) return c.UHDK_STATUS_WRONG_THREAD;

    var opts = std.mem.zeroes(c.uhdk_options);
    if (options != null) {
        if (!abi.validDescriptor(c.uhdk_options, options)) return abi.INVALID;

        opts = options.*;
    }

    if (opts.render_mode > c.UHDK_RENDER_ON_DEMAND) return abi.INVALID;
    if (opts.undecorated != 0 and opts.undecorated != 1) return abi.INVALID;
    if (opts.fixed_size != 0 and opts.fixed_size != 1) return abi.INVALID;
    if (opts.disable_vsync != 0 and opts.disable_vsync != 1) return abi.INVALID;
    if (opts.request_focus != 0 and opts.request_focus != 1) return abi.INVALID;
    if (opts.no_opengl != 0 and opts.no_opengl != 1) return abi.INVALID;

    if (opts.title.len == 0) opts.title = abi.textSpan("UHDK");

    var application: ?*c.uhdk_session = null;
    var status = app.create(&opts, &application);
    if (status != abi.OK) return status;

    const a = runtime.fromAppHandle(application);
    var success = false;
    defer if (!success) {
        _ = release(a);
        app.destroy(application);
    };

    a.session_on_demand = opts.render_mode == c.UHDK_RENDER_ON_DEMAND;

    var window = std.mem.zeroes(c.z_window_desc);
    window.struct_size = @sizeOf(c.z_window_desc);
    window.title = opts.title;
    window.flags = if (opts.no_opengl == 0) c.Z_WINDOW_OPENGL else 0;
    window.style = .{
        .struct_size = @sizeOf(c.uhdk_window_style),
        .decorated = 1 - opts.undecorated,
        .resizable = 1 - opts.fixed_size,
        .reserved = 0,
    };

    window.content_size = opts.content_size;
    if (window.content_size.width == 0) window.content_size.width = 800;
    if (window.content_size.height == 0) window.content_size.height = 600;
    window.min_size = opts.min_size;
    window.max_size = opts.max_size;

    if (opts.startup_timeout_ns != 0) a.startup_timeout_ns = opts.startup_timeout_ns;
    const deadline = runtime.now(a.io) +| a.startup_timeout_ns;

    status = windows.queueCreate(application, &window, &a.session_window);
    if (status != abi.OK) return status;

    status = ready(a, a.session_window, deadline);
    if (status != abi.OK) return status;

    if (opts.no_opengl == 0) {
        status = graphics.create(a.session_window);
        if (status != abi.OK) return status;

        status = readyGl(a, deadline);
        if (status != abi.OK) return status;

        a.session_has_gl = true;
    }

    status = windows.uhdk_window_set_visible(a.session_window, 1);
    if (status != abi.OK) return status;

    if (opts.request_focus != 0) {
        status = windows.uhdk_window_request_focus(a.session_window);
        if (status != abi.OK) return status;
    }

    runtime.dispatch(application);
    c.z_native_pump(0);
    if (a.native_error != abi.OK) return a.native_error;

    status = acquire(a);
    if (status != abi.OK) return status;

    if (opts.no_opengl == 0) {
        status = graphics.setSwapInterval(a.session_window, 1 - @as(i32, opts.disable_vsync));
        if (status != abi.OK and status != c.UHDK_STATUS_UNSUPPORTED) return status;
        if (c.z_gl_load(runtime.fromObjectHandle(a.session_window).native, &a.session_gl) == 0) {
            return c.UHDK_STATUS_UNSUPPORTED;
        }
    }

    out.* = @ptrCast(a);
    success = true;
    return abi.OK;
}

pub export fn uhdk_next_frame(session: ?*c.uhdk_session, out: [*c]c.uhdk_frame) c.uhdk_bool {
    const a = state(session orelse return 0);
    if (runtime.validateMainThreadSessionReady(a) != abi.OK) return 0;

    if (out == null or a.session_active) {
        a.session_status = if (out == null) abi.INVALID else c.UHDK_STATUS_BUSY;
        return 0;
    }

    out.* = std.mem.zeroes(c.uhdk_frame);
    if (a.session_status != abi.OK or a.stopped_seen) return 0;

    var metrics = std.mem.zeroes(c.uhdk_window_metrics);
    metrics.struct_size = @sizeOf(c.uhdk_window_metrics);
    _ = windows.uhdk_window_get_metrics(a.session_window, &metrics);

    const wait = !a.session_first and (a.session_on_demand or !drawable(metrics));
    a.session_status = release(a);
    if (a.session_status != abi.OK) return 0;

    const poll_status = app.poll(handle(a), if (wait) std.math.maxInt(u64) else 0, &out.*.events);
    // Restore GL ownership even after polling fails so cleanup can delete resources.
    const acquire_status = acquire(a);
    a.session_status = if (poll_status != abi.OK) poll_status else acquire_status;
    if (a.session_status != abi.OK) return 0;

    a.session_status = windows.uhdk_window_get_metrics(a.session_window, &metrics);
    if (a.session_status != abi.OK) return 0;

    out.*.gl = if (a.session_has_gl) &a.session_gl else null;
    out.*.metrics = metrics;
    a.session_drawable = !a.stopping and drawable(metrics);
    out.*.drawable = @intFromBool(a.session_drawable);
    a.session_first = false;
    a.session_active = true;
    return 1;
}

fn drawable(metrics: c.uhdk_window_metrics) bool {
    const minimized = if (metrics.observations & c.UHDK_WINDOW_OBSERVE_MINIMIZED != 0)
        metrics.minimized != 0
    else
        metrics.state == c.UHDK_WINDOW_MINIMIZED;
    const suspended = metrics.observations & c.UHDK_WINDOW_OBSERVE_SUSPENDED != 0 and metrics.suspended != 0;
    return metrics.visible != 0 and metrics.framebuffer_width != 0 and metrics.framebuffer_height != 0 and !minimized and !suspended;
}

pub export fn uhdk_end_frame(session: ?*c.uhdk_session) abi.Status {
    const a = state(session orelse return abi.INVALID);
    if (runtime.validateMainThreadSessionReady(a) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;
    if (!a.session_active) return c.UHDK_STATUS_BUSY;

    a.session_active = false;
    var status: abi.Status = abi.OK;
    if (a.session_drawable and !a.stopping and a.session_has_gl) status = graphics.present(a.session_window);

    const end_status = release(a);
    const begin_status = if (end_status == abi.OK) acquire(a) else end_status;
    a.session_status = if (status != abi.OK) status else begin_status;
    return a.session_status;
}

pub export fn uhdk_get_status(session: ?*c.uhdk_session) abi.Status {
    const a = state(session orelse return abi.INVALID);
    if (runtime.validateMainThreadSessionReady(a) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;
    return a.session_status;
}

pub export fn uhdk_get_gl(session: ?*c.uhdk_session) [*c]const c.uhdk_gl_functions {
    const a = state(session orelse return null);
    return if (a.session_has_gl) &a.session_gl else null;
}

pub export fn uhdk_get_window(session: ?*c.uhdk_session) ?*c.uhdk_window {
    return state(session orelse return null).session_window;
}

pub export fn uhdk_close(session: ?*c.uhdk_session) void {
    const a = state(session orelse return);
    _ = release(a);
    app.destroy(handle(a));
}

pub export fn uhdk_get_gl_proc(session: ?*c.uhdk_session, name: c.uhdk_text, out: [*c]c.uhdk_gl_proc) abi.Status {
    const a = state(session orelse return abi.INVALID);
    if (!a.session_has_gl) return c.UHDK_STATUS_UNSUPPORTED;
    return graphics.getProc(a.session_window, name, out);
}

pub export fn uhdk_set_vsync(session: ?*c.uhdk_session, enabled: c.uhdk_bool) abi.Status {
    const a = state(session orelse return abi.INVALID);
    if (enabled != 0 and enabled != 1) return abi.INVALID;
    if (!a.session_has_gl) return c.UHDK_STATUS_UNSUPPORTED;
    return graphics.setSwapInterval(a.session_window, enabled);
}
