//! Queue handoff and platform scheduling.
const std = @import("std");
const profile = @import("profile");
const c = @import("native");
const abi = @import("abi.zig");
const Event = @import("Event.zig");
const Request = @import("Request.zig");
const Resource = @import("Resource.zig");
const Application = @import("Application.zig");
const FileOperation = @import("FileOperation.zig");

pub fn fromAppHandle(handle: ?*c.uhdk_session) *Application {
    return @ptrCast(@alignCast(if (@typeInfo(@TypeOf(handle)) == .optional) handle.? else handle));
}

pub fn fromObjectHandle(handle: anytype) *Resource {
    return @ptrCast(@alignCast(if (@typeInfo(@TypeOf(handle)) == .optional) handle.? else handle));
}

pub fn toAppHandle(application: *Application) *c.uhdk_session {
    return @ptrCast(application);
}

pub fn castHandle(comptime T: type, handle: anytype) T {
    return @ptrCast(@alignCast(handle));
}

pub fn now(io: std.Io) u64 {
    return @intCast(@max(0, std.Io.Timestamp.now(io, .awake).nanoseconds));
}

pub fn threadCpuTime(io: std.Io) u64 {
    return @intCast(@max(0, std.Io.Timestamp.now(io, .cpu_thread).nanoseconds));
}

pub fn validateMainThreadSessionReady(application: *Application) abi.Status {
    application.lock();
    defer application.unlock();
    return if (application.running and std.Thread.getCurrentId() == application.main_thread) abi.OK else c.UHDK_STATUS_WRONG_THREAD;
}

pub fn validateMainThreadObjectReady(object: *Resource, kind: u32) abi.Status {
    const status = validateMainThreadSessionReady(object.app);
    if (status != abi.OK) return status;
    return if (object.kind() == kind and object.alive and object.ready) abi.OK else abi.UNAVAILABLE;
}

pub fn createObject(application: *Application, kind: u32) !*Resource {
    const object = try application.gpa.create(Resource);
    object.* = .init(application, @enumFromInt(kind));
    application.lock();
    object.next = application.objects;
    application.objects = object;
    application.unlock();
    return object;
}

pub fn retain(object: *Resource) void {
    object.app.lock();
    object.refs += 1;
    object.app.unlock();
}

/// File and menu storage dies with its final reference. Unique native handles
/// remain in the application registry until shutdown so borrowed batches stay safe.
pub fn release(object: *Resource) void {
    const application = object.app;
    application.lock();
    std.debug.assert(object.refs > 0);
    object.refs -= 1;
    if (object.refs != 0 or (object.payload != .file and object.payload != .menu)) {
        application.unlock();
        return;
    }

    var link = &application.objects;
    while (link.*) |resource| {
        if (resource == object) {
            link.* = resource.next;
            break;
        }

        link = &resource.next;
    }

    application.unlock();
    if (object.payload == .menu and object.payload.menu.owns_submenus) {
        for (object.payload.menu.items) |item| {
            if (item.submenu) |submenu| release(fromObjectHandle(submenu));
        }
    }

    if (object.native) |native| c.z_native_destroy(object.kind(), native);
    const gpa = object.gpa;
    object.arena.deinit();
    object.* = undefined;
    gpa.destroy(object);
}

pub fn pin(list: *std.ArrayList(*Resource), object: *Resource) !void {
    try list.append(object.app.gpa, object);
    retain(object);
}

pub fn destroyEvent(node: *Event) void {
    for (node.pins.items) |object| release(object);
    node.pins.deinit(node.gpa);
    node.arena.deinit();
    node.gpa.destroy(node);
}

pub fn destroyEvents(head: ?*Event) void {
    var cursor = head;
    while (cursor) |node| {
        cursor = node.next;
        destroyEvent(node);
    }
}

pub fn publishLocked(application: *Application, node: *Event) void {
    node.event.struct_size = @sizeOf(c.z_event);
    node.event.time_ns = now(application.io) - application.epoch;
    node.next = null;
    if (application.pending_tail) |tail| tail.next = node else application.pending_head = node;
    application.pending_tail = node;
    application.notify();
}

pub fn cloneFiles(node: *Event, files: c.uhdk_file_list) !c.uhdk_file_list {
    const out = try node.arena.allocator().alloc(?*c.uhdk_file, @intCast(files.len));
    for (out, 0..) |*f, i| {
        f.* = files.ptr[i];
        try pin(&node.pins, fromObjectHandle(f.*));
    }

    return .{ .ptr = out.ptr, .len = out.len };
}

pub fn copyPayload(node: *Event) !void {
    const event = &node.event;
    const arena = node.arena.allocator();
    switch (event.type) {
        c.UHDK_EVENT_TEXT_COMMIT, c.UHDK_EVENT_TEXT_PREEDIT => event.data.text.text = try abi.copyText(arena, event.data.text.text),
        c.UHDK_EVENT_DROP_FILES => event.data.drop_files.files = try cloneFiles(node, event.data.drop_files.files),
        c.UHDK_EVENT_OPEN_FILES => event.data.files = try cloneFiles(node, event.data.files),
        c.UHDK_EVENT_WATCH => {
            if (event.data.watch.file) |f| try pin(&node.pins, fromObjectHandle(f));
        },
        c.UHDK_EVENT_REQUEST_DONE => {
            const request = &event.data.request;
            request.diagnostic = try abi.copyText(arena, request.diagnostic);
            if (request.status == abi.OK) switch (request.kind) {
                c.UHDK_REQUEST_FILE_DIALOG => request.value.files = try cloneFiles(node, request.value.files),
                c.UHDK_REQUEST_CLIPBOARD_TEXT => request.value.text = try abi.copyText(arena, request.value.text),
                c.UHDK_REQUEST_FILE_READ => request.value.bytes = try abi.copyBytes(arena, request.value.bytes),
                else => {},
            };
        },
        else => {},
    }
}

pub fn simpleEvent(application: *Application, typ: u32) void {
    var event = std.mem.zeroes(c.z_event);
    event.type = typ;
    c.z_emit(toAppHandle(application), &event);
}

pub fn createCommand(application: *Application, op: u32, target: ?*Resource) !*Request {
    const node = try application.gpa.create(Event);
    node.* = .{ .gpa = application.gpa, .arena = .init(application.gpa) };
    errdefer destroyEvent(node);

    const command = try application.gpa.create(Request);
    command.* = .{ .node = node, .gpa = application.gpa, .arena = .init(application.gpa) };
    errdefer command.gpa.destroy(command);
    command.data.op = op;
    command.data.target = target;
    if (target) |object| try pin(&command.pins, object);
    return command;
}

pub fn destroyCommand(command: *Request) void {
    if (command.file_operation) |*operation| operation.deinit();
    for (command.pins.items) |object| release(object);
    command.pins.deinit(command.gpa);
    command.arena.deinit();
    command.gpa.destroy(command);
}

pub fn abandon(command: *Request) void {
    discardCreation(command);
    destroyEvent(command.node);
    destroyCommand(command);
}

/// Release reservations and access grants when creation never reaches the caller.
fn discardCreation(command: *Request) void {
    switch (command.data.op) {
        c.Z_WINDOW => if (command.data.target) |target| {
            fromObjectHandle(target).alive = false;
        },
        c.Z_GL => if (command.data.target) |target| {
            fromObjectHandle(target).payload.window.gl_requested = false;
        },
        c.Z_WATCH => if (command.data.other) |other| {
            const object = fromObjectHandle(other);
            object.alive = false;
            if (object.payload.watch.owner) |file| release(file);
            object.payload.watch.owner = null;
        },
        else => {},
    }
}

pub fn submit(application: *Application, command: *Request, tag: u64) abi.Status {
    if ((command.completion == .request and tag == 0) or validateMainThreadSessionReady(application) != abi.OK) {
        const status: abi.Status = if (command.completion == .request and tag == 0) abi.INVALID else c.UHDK_STATUS_WRONG_THREAD;
        abandon(command);
        return status;
    }

    application.lock();
    if (application.stopping or application.next_id == std.math.maxInt(u64)) {
        application.unlock();
        abandon(command);
        return abi.UNAVAILABLE;
    }

    if (command.completion == .request) {
        var request = application.requests;
        while (request) |pending| : (request = pending.next) {
            if (pending.completion == .request and pending.tag == tag) {
                application.unlock();
                abandon(command);
                return c.UHDK_STATUS_BUSY;
            }
        }

        // A finished request still owns its tag until its event is delivered.
        var event = application.pending_head;
        while (event) |pending| : (event = pending.next) {
            if (pending.event.type == c.UHDK_EVENT_REQUEST_DONE and pending.event.data.request.tag == tag) {
                application.unlock();
                abandon(command);
                return c.UHDK_STATUS_BUSY;
            }
        }
    }

    if ((command.data.op >= abi.IO_READ or command.data.op == c.Z_WATCH) and application.io_pending >= 64) {
        application.unlock();
        abandon(command);
        return c.UHDK_STATUS_BUSY;
    }

    if (command.data.op >= abi.IO_READ or command.data.op == c.Z_WATCH) application.io_pending += 1;
    command.id = application.next_id;
    application.next_id += 1;
    command.tag = tag;
    command.next = application.requests;
    application.requests = command;
    if (application.queue_tail) |tail| tail.queued_next = command else application.queue_head = command;
    application.queue_tail = command;
    application.unlock();
    c.z_native_wake();
    return abi.OK;
}

pub fn submitResource(application: *Application, command: *Request) abi.Status {
    command.completion = .resource;
    return submit(application, command, 0);
}

pub fn submitCommand(application: *Application, command: *Request) abi.Status {
    command.completion = .discard;
    return submit(application, command, 0);
}

pub fn notifyCommand(object: *Resource, op: u32) void {
    const command = createCommand(object.app, op, object) catch {
        object.app.lock();
        object.app.event_error = abi.OOM;
        object.app.notify();
        object.app.unlock();
        return;
    };

    object.app.lock();
    if (object.app.queue_tail) |tail| tail.queued_next = command else object.app.queue_head = command;
    object.app.queue_tail = command;
    object.app.unlock();
    c.z_native_wake();
}

pub fn isCancelled(application: *Application, command: *Request) bool {
    application.lock();
    defer application.unlock();
    return command.cancelled or application.stopping;
}

pub fn finish(
    application: *Application,
    command: *Request,
    status: abi.Status,
    value: ?*const c.z_request_result,
) void {
    if (command.id == 0) {
        abandon(command);
        return;
    }

    if (status == abi.OK and command.data.op == c.Z_WINDOW)
        fromObjectHandle(command.data.target).ready = true;
    if (command.data.op == c.Z_GL) {
        const window = fromObjectHandle(command.data.target);
        window.payload.window.gl_status = status;
        window.payload.window.gl_ready = true;
    }

    const redraw = command.completion == .resource and status == abi.OK and command.data.op == c.Z_GL;
    const redraw_window = if (redraw) fromObjectHandle(command.data.target) else null;
    if (command.completion == .resource) {
        if (command.data.op == c.Z_WINDOW)
            fromObjectHandle(command.data.target).creation_status = status;
    }

    if (status != abi.OK) discardCreation(command);
    const node = command.node;
    const publish = switch (command.completion) {
        .request => request: {
            node.event.type = c.UHDK_EVENT_REQUEST_DONE;
            if (value) |v| node.event.data.request = v.*;
            node.event.data.request.tag = command.tag;
            node.event.data.request.kind = command.kind;
            node.event.data.request.status = status;
            copyPayload(node) catch {
                node.event.data.request.status = abi.OOM;
                node.event.data.request.value = std.mem.zeroes(@TypeOf(node.event.data.request.value));
                node.event.data.request.diagnostic = .{ .ptr = null, .len = 0 };
            };

            break :request true;
        },
        .resource => false,
        .discard => false,
    };

    application.lock();
    if (command.data.op >= abi.IO_READ or command.data.op == c.Z_WATCH) application.io_pending -= 1;

    var link = &application.requests;
    while (link.*) |request| {
        if (request == command) {
            link.* = request.next;
            break;
        }

        link = &request.next;
    }

    if (publish) publishLocked(application, node);
    application.unlock();
    if (!publish) destroyEvent(node);
    if (redraw_window) |window| notifyCommand(window, c.Z_REDRAW);
    if (command.completion == .resource and status == abi.OK) c.z_native_wake();
    destroyCommand(command);
}

pub fn hasFrame(application: *Application) bool {
    application.lock();
    defer application.unlock();

    var cursor = application.objects;
    while (cursor) |object| : (cursor = object.next) {
        if (object.payload == .window and object.payload.window.bracket) return true;
    }

    return false;
}

/// Execute file operations without touching native resources or publishing user
/// events. The platform dispatcher owns completion and request retirement.
pub fn ioMain(application: *Application) void {
    profile.thread("UHDK file I/O");
    while (true) {
        application.lock();

        const command = application.io_head orelse {
            const done = application.io_exit;
            application.io_available.reset();
            application.unlock();
            if (done) return;
            application.io_available.waitUncancelable(application.io);
            continue;
        };

        application.io_head = command.queued_next;
        if (application.io_head == null) application.io_tail = null;
        command.queued_next = null;
        application.io_active = command;
        application.unlock();
        if (comptime @import("builtin").is_test) {
            if (application.io_test_hook) |hook| hook.before(hook.context);
        }

        if (command.data.op == c.Z_WATCH) {
            if (isCancelled(application, command)) {
                command.io_status = abi.CANCELLED;
            } else {
                command.io_status = c.z_native_watch_prepare(@ptrCast(command.data.target), @ptrCast(command.data.other), &command.io_prepared);
                command.io_result.value.watch = @ptrCast(command.data.other);
            }
        } else while (!fileStep(application, command)) {}

        // Close OS file handles on the worker, before result retirement on main.
        // Read results remain owned by FileOperation until main copies them.
        if (command.file_operation) |*operation| operation.close();
        application.lock();
        application.io_active = null;
        if (application.io_completed_tail) |tail| tail.queued_next = command else application.io_completed_head = command;
        application.io_completed_tail = command;
        application.unlock();
        c.z_native_wake();
    }
}

fn finishIo(command: *Request, status: abi.Status, value: ?*const c.z_request_result) void {
    command.io_status = status;
    if (value) |v| command.io_result = v.*;
}

pub fn createObjectCommand(handle: anytype, kind: u32, op: u32) !*Request {
    if (handle == null) return error.Invalid;

    const object = fromObjectHandle(handle);
    if (validateMainThreadSessionReady(object.app) != abi.OK) return error.WrongThread;
    if (object.kind() != kind) return error.Invalid;
    if (!object.alive) return error.Unavailable;
    return createCommand(object.app, op, object);
}

pub fn objectError(err: anyerror) abi.Status {
    return switch (err) {
        error.OutOfMemory => abi.OOM,
        error.WrongThread => c.UHDK_STATUS_WRONG_THREAD,
        error.Unavailable => abi.UNAVAILABLE,
        else => abi.INVALID,
    };
}

pub fn scalarCommandValue(handle: ?*c.uhdk_window, kind: u32, op: u32, value: u64) abi.Status {
    const command = createObjectCommand(handle, kind, op) catch |err| return objectError(err);
    command.data.number = value;
    return submitCommand(fromObjectHandle(handle).app, command);
}

pub fn textCommandValue(handle: ?*c.uhdk_window, kind: u32, op: u32, text: c.uhdk_text) abi.Status {
    if (!abi.validText(text, true)) return abi.INVALID;

    const command = createObjectCommand(handle, kind, op) catch |err| return objectError(err);
    command.data.text = abi.copyText(command.arena.allocator(), text) catch {
        abandon(command);
        return abi.OOM;
    };
    return submitCommand(fromObjectHandle(handle).app, command);
}

pub fn createAppCommand(handle: ?*c.uhdk_session, op: u32) !*Request {
    if (handle == null) return error.Invalid;
    if (validateMainThreadSessionReady(fromAppHandle(handle)) != abi.OK) return error.WrongThread;
    return createCommand(fromAppHandle(handle), op, null);
}

pub fn applicationError(err: anyerror) abi.Status {
    return switch (err) {
        error.OutOfMemory => abi.OOM,
        error.WrongThread => c.UHDK_STATUS_WRONG_THREAD,
        else => abi.INVALID,
    };
}

pub fn destroyObject(object: *Resource) void {
    if (!object.alive) return;
    std.debug.assert(validateMainThreadSessionReady(object.app) == abi.OK);
    if (object.payload == .window and object.payload.window.gl_ready and object.payload.window.gl_status == abi.OK) {
        std.debug.assert(!object.payload.window.bracket);
        if ((@import("builtin").os.tag == .windows or @import("builtin").os.tag == .linux) and object.native != null)
            _ = c.z_native_gl(object.native, 8, null);
        c.z_native_destroy(c.Z_KIND_GL, object.native);
        object.payload.window.gl_ready = false;
    }

    // Find one child under the registry lock, then recurse without the lock.
    // Files can be released concurrently by the other thread.
    while (true) {
        object.app.lock();

        var cursor = object.app.objects;
        const child: ?*Resource = while (cursor) |candidate| : (cursor = candidate.next) {
            if (candidate.payload == .window and
                candidate.payload.window.parent == object and candidate.alive)
            {
                break candidate;
            }
        } else null;
        object.app.unlock();
        if (child) |resource| destroyObject(resource) else break;
    }

    object.app.lock();
    object.alive = false;

    var req = object.app.requests;
    while (req) |request| : (req = request.next) {
        if (request.data.target == castHandle(?*anyopaque, object) or
            request.data.other == castHandle(?*anyopaque, object) or
            (request.data.op == c.Z_DIALOG and request.data.dialog.parent == castHandle(?*c.uhdk_window, object))) request.cancelled = true;
    }

    object.app.unlock();
    notifyCommand(object, c.Z_DESTROY);
}

pub fn glCall(handle: ?*c.uhdk_window, op: u32, out: ?*anyopaque) abi.Status {
    if (handle == null) return abi.INVALID;

    const object = fromObjectHandle(handle);
    const status = validateMainThreadObjectReady(object, c.Z_KIND_WINDOW);
    if (status != abi.OK) return status;
    if (object.native == null) return abi.UNAVAILABLE;
    if (!object.payload.window.gl_ready or object.payload.window.gl_status != abi.OK) return abi.UNAVAILABLE;
    if (op != 1 and !object.payload.window.bracket) return c.UHDK_STATUS_BUSY;
    return c.z_native_gl(object.native, op, out);
}

pub fn copyDialog(command: *Request) !void {
    const d = &command.data.dialog;
    const arena = command.arena.allocator();
    d.title = try abi.copyText(arena, d.title);
    d.accept_label = try abi.copyText(arena, d.accept_label);
    d.suggested_name = try abi.copyText(arena, d.suggested_name);
    if (d.parent) |handle| try pin(&command.pins, fromObjectHandle(handle));
    if (d.initial_directory) |f| try pin(&command.pins, fromObjectHandle(f));

    const filters = try arena.alloc(c.uhdk_file_filter, @intCast(d.filters_len));
    for (filters, 0..) |*f, i| {
        f.* = d.filters[i];
        if (!abi.validText(f.label, true) or
            !abi.validSpan(f.extensions.ptr, f.extensions.len) or
            f.extensions.len > 256) return error.Invalid;
        f.label = try abi.copyText(arena, f.label);

        const extensions = try arena.alloc(c.uhdk_text, @intCast(f.extensions.len));
        for (extensions, 0..) |*ext, j| {
            const event = f.extensions.ptr[j];
            if (!abi.validText(event, true)) return error.Invalid;
            const value = abi.textBytes(event);
            if (value.len == 0 or value[0] == '.' or value[value.len - 1] == '.')
                return error.Invalid;
            if (std.mem.indexOf(u8, value, "..") != null) return error.Invalid;
            if (std.mem.findAny(u8, value, "/\\") != null) return error.Invalid;
            ext.* = try abi.copyText(arena, event);
        }

        f.extensions.ptr = extensions.ptr;
    }

    d.filters = filters.ptr;
}

pub fn fileError(err: anyerror) abi.Status {
    return switch (err) {
        error.OutOfMemory => abi.OOM,
        error.Canceled => abi.CANCELLED,
        error.FileNotFound, error.NotDir => c.UHDK_STATUS_NOT_FOUND,
        error.AccessDenied, error.PermissionDenied => c.UHDK_STATUS_PERMISSION_DENIED,
        error.StreamTooLong => c.UHDK_STATUS_BUFFER_TOO_SMALL,
        error.NotRegularFile, error.SymLinkLoop => abi.INVALID,
        else => c.UHDK_STATUS_OS_ERROR,
    };
}

pub fn fileStep(application: *Application, command: *Request) bool {
    const zone = profile.begin(@src(), "UHDK file operation batch");
    defer zone.end();
    if (isCancelled(application, command)) {
        finishIo(command, abi.CANCELLED, null);
        return true;
    }

    if (command.file_operation == null) {
        command.file_operation = FileOperation.init(
            application.gpa,
            switch (command.data.op) {
                abi.IO_READ => .read,
                abi.IO_WRITE => .write,
                abi.IO_INFO => .info,
                else => unreachable,
            },
            fromObjectHandle(command.data.target).payload.file.path,
            abi.bytes(command.data.bytes),
            command.data.limit,
        );
    }

    const result = command.file_operation.?.step() catch |err| {
        finishIo(command, fileError(err), null);
        return true;
    };

    var value = std.mem.zeroes(c.z_request_result);
    switch (result) {
        .pending => return false,
        .written => {},
        .bytes => |contents| value.value.bytes = .{ .ptr = contents.ptr, .len = contents.len },
        .info => |info| value.value.info = .{
            .size_bytes = info.size,
            .modified_time_ns = info.modified_ns,
            .type = switch (info.kind) {
                .file => c.UHDK_FILE_REGULAR,
                .directory => c.UHDK_FILE_DIRECTORY,
                else => c.UHDK_FILE_OTHER,
            },
            .reserved = 0,
        },
    }

    finishIo(command, abi.OK, &value);
    return true;
}

pub fn validateMenu(object: *Resource, ids: *std.AutoHashMap(u64, void), depth: usize) !void {
    if (depth > 16) return error.Invalid;

    for (object.payload.menu.items) |item| {
        if (item.command_id != 0) {
            const entry = try ids.getOrPut(item.command_id);
            if (entry.found_existing) return error.Invalid;
        }

        if (item.submenu) |sub| try validateMenu(fromObjectHandle(sub), ids, depth + 1);
    }
}

pub fn attachMenu(
    handle: ?*c.uhdk_session,
    w: ?*c.uhdk_window,
    menu: ?*c.uhdk_menu,
) abi.Status {
    if (handle == null or
        (menu != null and (fromObjectHandle(menu).app != fromAppHandle(handle) or
            !fromObjectHandle(menu).alive))) return abi.INVALID;
    const command = createAppCommand(handle, if (w == null) c.Z_APP_MENU else c.Z_WINDOW_MENU) catch |err| return applicationError(err);
    if (w != null) {
        if (!fromObjectHandle(w).alive) {
            abandon(command);
            return abi.UNAVAILABLE;
        }

        command.data.target = fromObjectHandle(w);
        pin(&command.pins, fromObjectHandle(w)) catch {
            abandon(command);
            return abi.OOM;
        };
    }

    if (menu) |m| {
        command.data.other = fromObjectHandle(m);
        pin(&command.pins, fromObjectHandle(m)) catch {
            abandon(command);
            return abi.OOM;
        };
    }

    return submitCommand(fromAppHandle(handle), command);
}

pub fn setMenuFlags(object: *Resource, id: u64, flags: u32) bool {
    for (object.payload.menu.items) |*item| {
        if (item.command_id == id) {
            if (item.flags & c.UHDK_MENU_SEPARATOR != 0) return false;

            item.flags = flags;
            return true;
        }

        if (item.submenu) |sub| {
            if (setMenuFlags(fromObjectHandle(sub), id, flags)) return true;
        }
    }

    return false;
}

fn publishCycleEnds(application: *Application, window: *c.uhdk_window, ended: @import("Cycles.zig").Ended) void {
    for (ended.ids[0..ended.len], ended.reasons[0..ended.len]) |id, reason| {
        const node = application.gpa.create(Event) catch {
            application.event_error = abi.OOM;
            application.notify();
            return;
        };

        node.* = .{ .gpa = application.gpa, .arena = .init(application.gpa) };
        node.event.type = c.UHDK_EVENT_CYCLE_END;
        node.event.window = window;
        node.event.cycle_id = id;
        node.event.data.cycle_end.reason = reason;
        publishLocked(application, node);
    }
}

pub fn emit(handle: ?*c.uhdk_session, event: [*c]const c.z_event) void {
    const application = fromAppHandle(handle);
    const node = application.gpa.create(Event) catch {
        application.lock();
        application.event_error = abi.OOM;
        application.notify();
        application.unlock();
        return;
    };

    node.* = .{ .event = event.*, .gpa = application.gpa, .arena = .init(application.gpa) };
    copyPayload(node) catch {
        destroyEvent(node);
        application.lock();
        application.event_error = abi.OOM;
        application.notify();
        application.unlock();
        return;
    };

    application.lock();
    defer application.unlock();
    if (application.stopped_sent or (node.event.window != null and !fromObjectHandle(node.event.window).alive)) {
        application.unlock();
        destroyEvent(node);
        application.lock();
        return;
    }

    // Redraw and wake have no payload; coalesce only while still pending.
    if (event.*.type == c.UHDK_EVENT_WINDOW_REDRAW or event.*.type == c.UHDK_EVENT_WAKE) {
        var cursor = application.pending_head;
        while (cursor) |old| : (cursor = old.next) {
            if (old.event.type == event.*.type and old.event.window == event.*.window) {
                application.unlock();
                destroyEvent(node);
                application.lock();
                return;
            }
        }
    }

    if (node.event.window) |window| {
        const ended = fromObjectHandle(window).payload.window.cycles.apply(&application.next_cycle, &node.event) catch {
            application.event_error = abi.UNAVAILABLE;
            application.notify();
            application.unlock();
            destroyEvent(node);
            application.lock();
            return;
        };

        publishLocked(application, node);
        publishCycleEnds(application, window, ended);
    } else {
        // Session deactivation and normal shutdown retire every active window cycle.
        if ((node.event.type == c.UHDK_EVENT_APP_ACTIVATION and node.event.data.active == 0) or
            node.event.type == c.UHDK_EVENT_STOPPED)
        {
            var cursor = application.objects;
            while (cursor) |object| : (cursor = object.next) {
                if (object.alive and object.payload == .window)
                    publishCycleEnds(application, castHandle(*c.uhdk_window, object), object.payload.window.cycles.endAll(if (node.event.type == c.UHDK_EVENT_STOPPED) c.UHDK_CYCLE_SHUTDOWN else c.UHDK_CYCLE_FOCUS_LOST));
            }
        }

        publishLocked(application, node);
    }
}

pub fn complete(
    handle: ?*c.uhdk_session,
    id: u64,
    status: abi.Status,
    result: [*c]const c.z_request_result,
) void {
    const application = fromAppHandle(handle);
    application.lock();

    var cursor = application.requests;
    while (cursor) |command| : (cursor = command.next) {
        if (command.id == id) {
            application.unlock();
            finish(application, command, status, if (result == null) null else &result.*);
            return;
        }
    }

    application.unlock();
}

pub fn dispatch(handle: ?*c.uhdk_session) void {
    const zone = profile.begin(@src(), "UHDK platform dispatch");
    defer zone.end();

    const application = fromAppHandle(handle);
    // Native tracking loops can reenter the run loop; never reenter application command.
    if (application.in_dispatch) return;
    application.in_dispatch = true;
    defer application.in_dispatch = false;
    while (true) {
        application.lock();

        const completed = application.io_completed_head orelse {
            application.unlock();
            break;
        };

        application.io_completed_head = completed.queued_next;
        if (application.io_completed_head == null) application.io_completed_tail = null;
        application.unlock();
        if (completed.io_prepared) |prepared| {
            const object = fromObjectHandle(completed.data.other);
            c.z_native_watch_commit(@ptrCast(object), prepared);
            if (isCancelled(application, completed) or !object.alive) {
                c.z_native_destroy(c.Z_KIND_WATCH, prepared);
                object.native = null;
                completed.io_status = abi.CANCELLED;
            }
        }

        finish(application, completed, completed.io_status, &completed.io_result);
    }

    const start = now(application.io);
    var count: usize = 0;
    var blocked_on_resource = false;
    while (count < 64 and now(application.io) - start < 2_000_000) : (count += 1) {
        application.lock();

        const command = application.queue_head orelse {
            application.unlock();
            break;
        };

        application.queue_head = command.queued_next;
        if (application.queue_head == null) application.queue_tail = null;
        command.queued_next = null;
        application.unlock();
        if (command.id != 0 and isCancelled(application, command)) {
            finish(application, command, abi.CANCELLED, null);
            continue;
        }

        if (command.data.target != null and !fromObjectHandle(command.data.target).alive and command.data.op != c.Z_DESTROY) {
            finish(application, command, abi.CANCELLED, null);
            continue;
        }

        if (command.data.op != c.Z_WINDOW and command.data.op != c.Z_DESTROY and command.data.target != null and
            !fromObjectHandle(command.data.target).ready)
        {
            application.lock();
            command.queued_next = application.queue_head;
            application.queue_head = command;
            if (application.queue_tail == null) application.queue_tail = command;
            application.unlock();
            blocked_on_resource = true;
            break;
        }

        if (command.data.op >= abi.IO_READ or command.data.op == c.Z_WATCH) {
            application.lock();
            if (application.io_tail) |tail| tail.queued_next = command else application.io_head = command;
            application.io_tail = command;
            application.io_available.set(application.io);
            application.unlock();
            continue;
        }

        var result = std.mem.zeroes(c.z_request_result);
        if (command.data.op == c.Z_MENU_FLAGS) {
            application.lock();

            const found = setMenuFlags(fromObjectHandle(command.data.target), command.data.number, @intCast(command.data.limit));
            application.unlock();
            if (!found) {
                finish(application, command, c.UHDK_STATUS_NOT_FOUND, null);
                continue;
            }
        }

        // Mark before entering native code: a backend may complete inline.
        command.native_deferred = true;

        const status = c.z_native_execute(handle, &command.data, command.id, &result);
        if (status != c.Z_DEFERRED and command.data.op == c.Z_DESTROY) {
            const resource = fromObjectHandle(command.data.target);
            if (resource.payload == .tray) @import("api/tray.zig").clear(resource);
            if (resource.payload == .watch) {
                if (resource.payload.watch.owner) |root| release(root);
                resource.payload.watch.owner = null;
            }
        }

        if (status != c.Z_DEFERRED) {
            finish(application, command, status, &result);
        }
    }

    // Only operations dispatched to native code need native cancellation hooks.
    application.lock();

    var cursor = application.requests;
    var ids: [64]u64 = undefined;
    var node: usize = 0;
    while (cursor) |request| : (cursor = request.next) {
        if ((request.cancelled or
            application.stopping) and node < ids.len and request.native_deferred)
        {
            ids[node] = request.id;
            node += 1;
        }
    }

    application.unlock();
    for (ids[0..node]) |id| c.z_native_cancel(id);
    application.lock();

    const empty = application.requests == null and application.queue_head == null and application.io_active == null and application.io_head == null;
    if (application.stopping and empty and !application.stopped_sent) {
        application.unlock();
        simpleEvent(application, c.UHDK_EVENT_STOPPED);
        application.lock();
        application.stopped_sent = true;
    }

    const again = (!blocked_on_resource and application.queue_head != null) or application.io_completed_head != null or node == ids.len;
    application.unlock();
    if (again) c.z_native_again();
}
