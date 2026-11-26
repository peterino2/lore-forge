//! C ABI entry points for app.
const std = @import("std");
const profile = @import("profile");
const backend_kind = switch (@import("builtin").os.tag) {
    .windows => c.UHDK_BACKEND_WINDOWS,
    .linux => c.UHDK_BACKEND_WAYLAND,
    else => c.UHDK_BACKEND_MACOS,
};

const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
const Application = @import("../Application.zig");
const MinimalIo = @import("../MinimalIo.zig");

pub var singleton: bool = false; // OS-main-thread lifecycle gate.

pub fn create(desc: *const c.uhdk_options, out: *?*c.uhdk_session) abi.Status {
    out.* = null;
    if (c.z_native_is_main_thread() == 0) return c.UHDK_STATUS_WRONG_THREAD;
    if (!abi.validText(desc.title, true) or !abi.validText(desc.application_id, true)) return abi.INVALID;
    if (desc.preferred_backend != c.UHDK_BACKEND_AUTO and desc.preferred_backend != backend_kind) return c.UHDK_STATUS_UNSUPPORTED;
    if (singleton) return c.UHDK_STATUS_BUSY;

    const gpa = profile.allocator();
    const application = Application.create(gpa, MinimalIo.instance, abi.textBytes(desc.title)) catch return abi.OOM;
    application.application_id = gpa.dupe(u8, abi.textBytes(desc.application_id)) catch {
        application.scratch.deinit();
        gpa.free(application.name);
        gpa.destroy(application);
        return abi.OOM;
    };

    singleton = true;
    const status = initialize(application);
    if (status != abi.OK) {
        releaseStorage(application);
        return status;
    }

    out.* = runtime.toAppHandle(application);
    return abi.OK;
}

fn initialize(application: *Application) abi.Status {
    const handle = runtime.toAppHandle(application);
    profile.thread("UHDK platform");

    const status = c.z_native_start(handle, abi.textSpan(application.name));
    if (status != abi.OK) {
        return status;
    }

    application.io_worker = std.Thread.spawn(.{}, runtime.ioMain, .{application}) catch {
        c.z_native_finish();
        return abi.OOM;
    };

    application.native_started = true;
    application.running = true;
    application.main_thread = std.Thread.getCurrentId();
    return abi.OK;
}

fn shutdown(application: *Application) void {
    const handle = runtime.toAppHandle(application);
    std.debug.assert(!runtime.hasFrame(application));
    _ = c.z_native_gl(null, 4, null);
    application.lock();
    application.stopping = true;
    application.unlock();

    // Keep native services alive while cancellation, completion, and destruction drain.
    while (true) {
        runtime.dispatch(handle);
        application.lock();

        const drained = application.requests == null and application.queue_head == null;
        application.unlock();
        if (drained) break;

        c.z_native_pump(10 * std.time.ns_per_ms);
    }

    application.lock();
    application.io_exit = true;
    application.io_available.set(application.io);
    application.unlock();
    if (application.io_worker) |worker| worker.join();
    application.io_worker = null;

    // Native sources stop before any of their Zig records can be released.
    var cursor = application.objects;
    while (cursor) |object| : (cursor = object.next) {
        if (object.payload == .tray) {
            object.alive = false;
            if (object.native) |native| c.z_native_destroy(c.Z_KIND_TRAY, native);
            object.native = null;
            @import("tray.zig").clear(object);
        }
        if (object.kind() == c.Z_KIND_WATCH and object.native != null) {
            c.z_native_destroy(object.kind(), object.native);
            object.native = null;
        }
    }

    cursor = application.objects;
    while (cursor) |object| : (cursor = object.next) {
        if (object.kind() == c.Z_KIND_WINDOW and object.native != null) {
            if (object.payload.window.gl_ready and object.payload.window.gl_status == abi.OK) {
                c.z_native_destroy(c.Z_KIND_GL, object.native);
                object.payload.window.gl_ready = false;
            }

            c.z_native_destroy(object.kind(), object.native);
            object.native = null;
        }
    }

    c.z_native_finish();
    application.native_started = false;
    application.running = false;
    application.main_thread = null;
}

pub fn poll(
    handle: ?*c.uhdk_session,
    timeout: u64,
    out: [*c]c.uhdk_event_list,
) abi.Status {
    if (handle == null or out == null) return abi.INVALID;

    const application = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(application) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;
    if (runtime.hasFrame(application)) return c.UHDK_STATUS_BUSY;

    const poll_zone = profile.begin(@src(), "UHDK poll events (includes wait)");
    defer poll_zone.end();
    runtime.destroyEvents(application.published);
    application.published = null;
    application.scratch.reset();
    out.* = .{ .ptr = null, .len = 0 };

    const start = runtime.now(application.io);
    const end = start +| timeout;
    runtime.dispatch(handle);
    if (application.native_started) c.z_native_pump(0);
    runtime.dispatch(handle);
    application.lock();
    defer application.unlock();
    if (application.native_error != abi.OK) return application.native_error;
    if (application.stopped_seen) return abi.UNAVAILABLE;
    if (application.deadline != 0 and runtime.now(application.io) - application.epoch >= application.deadline) {
        application.deadline = 0;
        application.unlock();
        runtime.simpleEvent(application, c.UHDK_EVENT_WAKE);
        application.lock();
    }

    while (application.pending_head == null and application.event_error == abi.OK and application.native_error == abi.OK) {
        const current = runtime.now(application.io);
        if (application.deadline != 0 and current - application.epoch >= application.deadline) {
            application.deadline = 0;
            application.unlock();
            runtime.simpleEvent(application, c.UHDK_EVENT_WAKE);
            application.lock();
            break;
        }

        if (current >= end) return abi.OK;

        const wake_time = if (application.deadline == 0) end else @min(end, application.epoch +| application.deadline);
        const ns = wake_time -| current;
        application.unlock();

        const wait_zone = profile.begin(@src(), "UHDK wait for events");
        defer wait_zone.end();
        if (application.native_started) c.z_native_pump(ns);
        runtime.dispatch(handle);
        application.lock();
    }

    if (application.native_error != abi.OK) return application.native_error;
    if (application.event_error != abi.OK) {
        const err = application.event_error;
        application.event_error = abi.OK;
        return err;
    }

    var cursor = application.pending_head;
    var count: usize = 0;
    while (cursor) |node| : (cursor = node.next) {
        count += 1;
    }

    const allocator = application.scratch.allocator();
    const events = allocator.alloc(c.uhdk_event, count) catch return abi.OOM;
    var len: usize = 0;
    cursor = application.pending_head;

    // Do not consume nodes until the entire batch has been converted. On OOM,
    // the queue (and all terminal request completions) remains retryable.
    while (cursor) |node| : (cursor = node.next) {
        const event = node.event;
        if (event.window != null and !runtime.fromObjectHandle(event.window).alive) continue;
        if (event.type == c.UHDK_EVENT_WATCH and !runtime.fromObjectHandle(event.data.watch.watch).alive) continue;
        const tray = switch (event.type) {
            c.UHDK_EVENT_TRAY_ACTIVATE => event.data.tray.tray,
            c.UHDK_EVENT_TRAY_STATE => event.data.tray_state.tray,
            c.UHDK_EVENT_MENU_COMMAND => event.data.menu.tray,
            else => null,
        };
        if (tray != null and !runtime.fromObjectHandle(tray).alive) continue;

        events[len] = @import("../EventPayload.zig").pack(allocator, event) catch return abi.OOM;
        len += 1;
    }

    application.published = application.pending_head;
    application.pending_head = null;
    application.pending_tail = null;
    cursor = application.published;
    while (cursor) |node| : (cursor = node.next) {
        // Payload bytes now live in scratch. Keep only resource pins and nodes
        // until the next poll; their private producer spans are no longer read.
        _ = node.arena.reset(.free_all);
        if (node.event.type == c.UHDK_EVENT_STOPPED) application.stopped_seen = true;
    }

    out.* = .{ .ptr = if (len == 0) null else events.ptr, .len = len };
    application.stats.event_count +|= out.*.len;
    return abi.OK;
}

pub export fn uhdk_get_stats(handle: ?*c.uhdk_session, out: [*c]c.uhdk_stats) abi.Status {
    if (handle == null) return abi.INVALID;

    const application = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(application) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;
    return abi.writeOutput(c.uhdk_stats, out, application.stats);
}

pub export fn uhdk_quit(handle: ?*c.uhdk_session) void {
    if (handle == null) return;

    const application = runtime.fromAppHandle(handle);
    application.lock();
    application.stopping = true;
    application.unlock();
    c.z_native_wake();
}

pub export fn uhdk_wake(handle: ?*c.uhdk_session) void {
    if (handle != null) {
        runtime.simpleEvent(runtime.fromAppHandle(handle), c.UHDK_EVENT_WAKE);
        c.z_native_wake();
    }
}

pub export fn uhdk_get_time_ns(handle: ?*c.uhdk_session) u64 {
    const application = runtime.fromAppHandle(handle);
    return runtime.now(application.io) - application.epoch;
}

pub export fn uhdk_set_wake_deadline(handle: ?*c.uhdk_session, deadline: u64) abi.Status {
    if (handle == null) return abi.INVALID;

    const application = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(application) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;

    application.lock();
    application.deadline = deadline;
    application.notify();
    application.unlock();
    return abi.OK;
}

pub export fn uhdk_get_backend(handle: ?*c.uhdk_session) c.uhdk_backend {
    if (@import("builtin").os.tag == .linux) return @import("../linux/native.zig").backend(handle);
    return backend_kind;
}

pub export fn uhdk_has_capability(handle: ?*c.uhdk_session, cap: c.uhdk_capability) c.uhdk_bool {
    if (@import("builtin").os.tag == .linux) return @import("../linux/native.zig").capability(handle, cap);
    return switch (cap) {
        c.UHDK_CAP_POINTER_CONFINEMENT => @intFromBool(@import("builtin").os.tag == .windows),
        c.UHDK_CAP_FILE_DIALOGS, c.UHDK_CAP_CLIPBOARD, c.UHDK_CAP_DROP_FILES, c.UHDK_CAP_APP_MENU, c.UHDK_CAP_CONTEXT_MENU, c.UHDK_CAP_APP_ICON, c.UHDK_CAP_POINTER_CAPTURE, c.UHDK_CAP_TEXT_INPUT, c.UHDK_CAP_OPENGL, c.UHDK_CAP_TRAY => 1,
        else => 0,
    };
}

pub export fn uhdk_request_cancel(handle: ?*c.uhdk_session, tag: u64) abi.Status {
    if (handle == null or tag == 0) return abi.INVALID;

    const application = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(application) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;

    application.lock();
    var cursor = application.requests;
    while (cursor) |command| : (cursor = command.next) {
        if (command.completion == .request and command.tag == tag) {
            command.cancelled = true;
            application.unlock();
            c.z_native_wake();
            return abi.OK;
        }
    }

    application.unlock();
    return c.UHDK_STATUS_NOT_FOUND;
}

pub fn destroy(handle: ?*c.uhdk_session) void {
    if (handle == null) return;

    const application = runtime.fromAppHandle(handle);
    std.debug.assert(c.z_native_is_main_thread() != 0);
    shutdown(application);
    releaseStorage(application);
}

fn releaseStorage(application: *Application) void {
    runtime.destroyEvents(application.published);
    runtime.destroyEvents(application.pending_head);
    application.scratch.deinit();

    var cursor = application.objects;
    while (cursor) |object| {
        cursor = object.next;
        if (object.native != null) c.z_native_destroy(object.kind(), object.native);
        object.arena.deinit();
        application.gpa.destroy(object);
    }

    const gpa = application.gpa;
    gpa.free(application.name);
    gpa.free(application.application_id);
    gpa.destroy(application);
    singleton = false;
}

pub export fn uhdk_status_message(status: abi.Status) c.uhdk_text {
    return abi.statusMessage(status);
}
