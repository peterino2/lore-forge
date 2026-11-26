//! Private GL ownership and presentation for session boundaries.
const std = @import("std");
const profile = @import("profile");
const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");

pub fn create(handle: ?*c.uhdk_window) abi.Status {
    const command = runtime.createObjectCommand(handle, c.Z_KIND_WINDOW, c.Z_GL) catch |err| return runtime.objectError(err);
    const w = runtime.fromObjectHandle(handle);
    if (w.payload.window.gl_requested) {
        runtime.abandon(command);
        return c.UHDK_STATUS_BUSY;
    }

    w.payload.window.gl_requested = true;
    return runtime.submitResource(w.app, command);
}

pub fn acquire(handle: ?*c.uhdk_window) abi.Status {
    const zone = profile.begin(@src(), "UHDK acquire GL context");
    defer zone.end();
    if (handle == null) return abi.INVALID;

    const object = runtime.fromObjectHandle(handle);
    if (object.payload.window.bracket) return c.UHDK_STATUS_BUSY;

    const status = runtime.glCall(handle, 1, null);
    if (status == abi.OK) {
        object.payload.window.bracket = true;
        object.payload.window.frame_cpu_start = runtime.threadCpuTime(object.app.io);
        object.payload.window.swap_cpu_time = 0;
        object.payload.window.presented = false;
    }

    return status;
}

pub fn release(handle: ?*c.uhdk_window) abi.Status {
    const status = runtime.glCall(handle, 2, null);
    if (status == abi.OK) {
        const object = runtime.fromObjectHandle(handle);
        object.payload.window.bracket = false;
        if (object.payload.window.presented) {
            const stats = &object.app.stats;
            const elapsed = runtime.threadCpuTime(object.app.io) -| object.payload.window.frame_cpu_start;
            stats.render_time_ns = elapsed -| object.payload.window.swap_cpu_time;
            stats.frame_count +|= 1;

            const now = runtime.now(object.app.io);
            if (object.app.last_frame_time) |previous| {
                const interval = now -| previous;
                stats.frames_per_second = if (interval == 0) 0 else @as(f32, std.time.ns_per_s) / @as(f32, @floatFromInt(interval));
            }

            object.app.last_frame_time = now;
        }
    }

    return status;
}

pub fn present(handle: ?*c.uhdk_window) abi.Status {
    const zone = profile.begin(@src(), "UHDK present (includes vsync)");
    defer zone.end();
    if (handle == null) return abi.INVALID;

    const object = runtime.fromObjectHandle(handle);
    const valid = runtime.validateMainThreadObjectReady(object, c.Z_KIND_WINDOW);
    if (valid != abi.OK) return valid;
    if (!object.payload.window.bracket) return c.UHDK_STATUS_BUSY;

    // Exclude even driver CPU work/spinning inside presentation, not just sleep.
    const start = runtime.threadCpuTime(object.app.io);
    const status = runtime.glCall(handle, 6, null);
    object.payload.window.swap_cpu_time +|= runtime.threadCpuTime(object.app.io) -| start;
    if (status == abi.OK) object.payload.window.presented = true;
    return status;
}

pub fn setSwapInterval(
    handle: ?*c.uhdk_window,
    interval: i32,
) abi.Status {
    if (interval != 0 and interval != 1) return abi.INVALID;

    var value = interval;
    return runtime.glCall(handle, 7, &value);
}

pub fn getProc(
    handle: ?*c.uhdk_window,
    name: c.uhdk_text,
    out: [*c]c.uhdk_gl_proc,
) abi.Status {
    if (handle == null or out == null or !abi.validText(name, true) or name.len == 0 or name.len > 255)
        return abi.INVALID;

    const object = runtime.fromObjectHandle(handle);
    const status = runtime.validateMainThreadObjectReady(object, c.Z_KIND_WINDOW);
    if (status != abi.OK) return status;
    if (!object.payload.window.bracket) return c.UHDK_STATUS_BUSY;
    return c.z_native_gl_proc(object.native, name, out);
}
