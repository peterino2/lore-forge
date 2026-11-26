const std = @import("std");
const c = @import("native");
const Application = @import("Application.zig");
const runtime = @import("runtime.zig");
const abi = @import("abi.zig");

test "function key policy holds through repeats and release in both directions" {
    const suppress = c.z_function_key_suppress;
    const native = c.UHDK_FUNCTION_KEYS_NATIVE;
    const application = c.UHDK_FUNCTION_KEYS_APPLICATION;
    var state = std.mem.zeroes(c.z_function_keys);
    var key: u32 = c.UHDK_KEY_F1;
    while (key <= c.UHDK_KEY_F24) : (key += 1) {
        // Switching to native while an application-owned press is held must
        // not leak its repeats or release into native menu handling.
        try std.testing.expect(suppress(&state, application, key, 0, 1) != 0);
        try std.testing.expect(suppress(&state, native, key, 0, 1) != 0);
        try std.testing.expect(suppress(&state, native, key, 0, 0) != 0);

        // Conversely, a native key-down must retain native key-up handling so
        // DefWindowProc can complete its F10 menu state, despite a policy change.
        try std.testing.expect(suppress(&state, native, key, 0, 1) == 0);
        try std.testing.expect(suppress(&state, application, key, 0, 1) == 0);
        try std.testing.expect(suppress(&state, application, key, 0, 0) == 0);
    }
    try std.testing.expectEqual(@as(u32, 0), state.down);
    try std.testing.expectEqual(@as(u32, 0), state.suppress);
}

fn destroyApplication(application: *Application) void {
    runtime.destroyEvents(application.pending_head);
    runtime.destroyEvents(application.published);
    application.scratch.deinit();

    const gpa = application.gpa;
    gpa.free(application.name);
    application.* = undefined;
    gpa.destroy(application);
}

fn allocationLifecycle(gpa: std.mem.Allocator) !void {
    const application = try Application.create(gpa, std.testing.io, "test");
    defer destroyApplication(application);

    const file = try runtime.createObject(application, c.Z_KIND_FILE);
    defer runtime.release(file);

    const command = try runtime.createCommand(application, c.Z_CLIP_WRITE, file);
    defer runtime.abandon(command);
    command.data.text = try abi.copyText(command.arena.allocator(), .{
        .ptr = "owned request text",
        .len = "owned request text".len,
    });
    try std.testing.expectEqualStrings("owned request text", abi.textBytes(command.data.text));
    try std.testing.expectEqual(@as(usize, 2), file.refs);
}

test "all request construction failures release partial ownership" {
    try std.testing.checkAllAllocationFailures(std.testing.allocator, allocationLifecycle, .{});
}

test "invalid UTF-8 spans and partial scalar ranges are rejected" {
    try std.testing.expect(!abi.validText(.{ .ptr = null, .len = 1 }, false));
    try std.testing.expect(!abi.validText(.{ .ptr = "\xff", .len = 1 }, false));
    try std.testing.expect(abi.validText(.{ .ptr = null, .len = 0 }, true));
    try std.testing.expect(!abi.boundary("a😀b", 2));
    try std.testing.expect(abi.boundary("a😀b", 5));
}

test "public payload scratch lifetime empty polls and resource pins" {
    const app_api = @import("api/app.zig");
    const application = try Application.create(std.testing.allocator, std.testing.io, "payloads");
    defer destroyApplication(application);
    application.running = true;

    application.main_thread = std.Thread.getCurrentId();
    const handle = runtime.toAppHandle(application);
    const file = try runtime.createObject(application, c.Z_KIND_FILE);
    defer runtime.release(file);

    var handles = [_]?*c.uhdk_file{@ptrCast(file)};
    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_OPEN_FILES;
    event.data.files = .{ .ptr = &handles, .len = 1 };
    runtime.emit(handle, &event);
    try std.testing.expectEqual(@as(usize, 2), file.refs);

    var batch: c.uhdk_event_list = undefined;
    try std.testing.expectEqual(@as(abi.Status, abi.OK), app_api.poll(handle, 0, &batch));
    try std.testing.expectEqual(@as(u64, 1), batch.len);
    try std.testing.expectEqual(@as(u64, @sizeOf(c.uhdk_file_list)), batch.ptr[0].data_size);

    const payload: *const c.uhdk_file_list = @ptrCast(@alignCast(batch.ptr[0].data.?));
    try std.testing.expectEqual(@intFromPtr(file), @intFromPtr(payload.ptr[0].?));
    try std.testing.expectEqual(@as(usize, 2), file.refs);

    // Invalid calls must not reset a borrow. Valid empty polls must release it.
    try std.testing.expectEqual(@as(abi.Status, abi.INVALID), app_api.poll(handle, 0, null));
    try std.testing.expectEqual(@as(u64, 1), payload.len);
    try std.testing.expectEqual(@as(abi.Status, abi.OK), app_api.poll(handle, 0, &batch));
    try std.testing.expectEqual(@as(u64, 0), batch.len);
    try std.testing.expectEqual(@as(usize, 1), file.refs);
}

test "poll allocation failure keeps queued terminal completion retryable" {
    const app_api = @import("api/app.zig");
    var failing = std.testing.FailingAllocator.init(std.testing.allocator, .{});
    const application = try Application.create(failing.allocator(), std.testing.io, "retry");
    defer destroyApplication(application);
    application.running = true;

    application.main_thread = std.Thread.getCurrentId();
    const handle = runtime.toAppHandle(application);
    var bytes: [20000]u8 = @splat(42);
    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_REQUEST_DONE;
    event.data.request = .{ .tag = 123, .kind = c.UHDK_REQUEST_FILE_READ, .status = abi.OK, .diagnostic = .{ .ptr = null, .len = 0 }, .value = .{ .bytes = .{ .ptr = &bytes, .len = bytes.len } } };
    runtime.emit(handle, &event);
    @memset(&bytes, 0);
    failing.fail_index = failing.alloc_index;

    var batch: c.uhdk_event_list = undefined;
    try std.testing.expectEqual(@as(abi.Status, abi.OOM), app_api.poll(handle, 0, &batch));
    try std.testing.expectEqual(@as(u64, 0), batch.len);
    try std.testing.expect(application.pending_head != null);
    failing.fail_index = std.math.maxInt(usize);

    const duplicate = try runtime.createCommand(application, c.Z_CLIP_READ, null);
    try std.testing.expectEqual(@as(u32, c.UHDK_STATUS_BUSY), runtime.submit(application, duplicate, 123));
    try std.testing.expectEqual(@as(abi.Status, abi.OK), app_api.poll(handle, 0, &batch));
    try std.testing.expectEqual(@as(u64, 1), batch.len);

    const result: *const c.uhdk_request_result = @ptrCast(@alignCast(batch.ptr[0].data.?));
    try std.testing.expectEqual(@as(u64, 123), result.tag);

    const data: *const c.uhdk_bytes = @ptrCast(@alignCast(result.data.?));
    try std.testing.expectEqual(@as(u64, bytes.len), data.len);
    for (data.ptr[0..@intCast(data.len)]) |b| try std.testing.expectEqual(@as(u8, 42), b);
    try std.testing.expect(application.pending_head == null);

    try std.testing.expectEqual(@as(abi.Status, abi.OK), app_api.poll(handle, 0, &batch));
    try std.testing.expectEqual(@as(u64, 0), batch.len);
}

test {
    _ = @import("linux/WindowState.zig");
}

const IoGate = struct {
    io: std.Io,
    entered: std.Io.Event = .unset,
    release: std.Io.Event = .unset,
    fn block(context: *anyopaque) void {
        const self: *IoGate = @ptrCast(@alignCast(context));
        self.entered.set(self.io);
        self.release.waitUncancelable(self.io);
    }
};

test "blocked file execution leaves event polling live and cancellation drains once" {
    const app_api = @import("api/app.zig");
    {
        const application = try Application.create(std.testing.allocator, std.testing.io, "io gate");
        defer destroyApplication(application);
        application.running = true;

        application.main_thread = std.Thread.getCurrentId();
        const handle = runtime.toAppHandle(application);
        var gate: IoGate = .{ .io = application.io };
        application.io_test_hook = .{ .context = &gate, .before = IoGate.block };

        const file = try runtime.createObject(application, c.Z_KIND_FILE);
        defer runtime.release(file);

        const worker = try std.Thread.spawn(.{}, runtime.ioMain, .{application});
        defer {
            gate.release.set(application.io);
            application.lock();
            application.io_exit = true;
            application.io_available.set(application.io);
            application.unlock();
            worker.join();
        }

        const command = try runtime.createCommand(application, abi.IO_INFO, file);
        command.kind = c.UHDK_REQUEST_FILE_INFO;

        const id: u64 = 42;
        try std.testing.expectEqual(@as(u32, abi.OK), runtime.submit(application, command, id));
        runtime.dispatch(handle);
        try gate.entered.waitTimeout(application.io, .{ .duration = .{ .raw = .fromSeconds(5), .clock = .awake } });
        runtime.simpleEvent(application, c.UHDK_EVENT_WAKE);

        var events: c.uhdk_event_list = undefined;
        try std.testing.expectEqual(@as(u32, abi.OK), app_api.poll(handle, 0, &events));
        try std.testing.expectEqual(@as(u64, 1), events.len);
        try std.testing.expectEqual(@as(u32, c.UHDK_EVENT_WAKE), events.ptr[0].type);

        // Shutdown is requested while the OS operation is still blocked.
        app_api.uhdk_quit(handle);
        runtime.dispatch(handle);
        try std.testing.expect(!application.stopped_sent);
        gate.release.set(application.io);

        const deadline = runtime.now(application.io) + 5 * std.time.ns_per_s;
        while (true) {
            runtime.dispatch(handle);
            application.lock();

            const done = application.requests == null;
            application.unlock();
            if (done) break;

            try std.testing.expect(runtime.now(application.io) < deadline);
            try (std.Io.Clock.Duration{ .raw = .fromMilliseconds(1), .clock = .awake }).sleep(application.io);
        }

        try std.testing.expectEqual(@as(u32, abi.OK), app_api.poll(handle, 0, &events));
        try std.testing.expectEqual(@as(u64, 2), events.len);

        const result: *const c.uhdk_request_result = @ptrCast(@alignCast(events.ptr[0].data.?));
        try std.testing.expectEqual(id, result.tag);
        try std.testing.expectEqual(@as(u32, abi.CANCELLED), result.status);
        try std.testing.expectEqual(@as(u32, c.UHDK_EVENT_STOPPED), events.ptr[1].type);
        try std.testing.expectEqual(@as(u32, abi.UNAVAILABLE), app_api.poll(handle, 0, &events));
        try std.testing.expectEqual(@as(usize, 0), application.io_pending);
    }
}

test "fatal native failure persists and wakes subsequent polls" {
    const app_api = @import("api/app.zig");
    const application = try Application.create(std.testing.allocator, std.testing.io, "native failure");
    defer destroyApplication(application);
    application.running = true;

    application.main_thread = std.Thread.getCurrentId();
    const handle = runtime.toAppHandle(application);
    c.z_native_failed(handle, c.UHDK_STATUS_OS_ERROR);

    var events: c.uhdk_event_list = undefined;
    for (0..2) |_| try std.testing.expectEqual(@as(u32, c.UHDK_STATUS_OS_ERROR), app_api.poll(handle, std.math.maxInt(u64), &events));
}

test "caller tags remain reserved until delivery and isolate late native completions" {
    const app_api = @import("api/app.zig");
    const application = try Application.create(std.testing.allocator, std.testing.io, "tags");
    defer destroyApplication(application);
    application.running = true;
    application.main_thread = std.Thread.getCurrentId();

    const handle = runtime.toAppHandle(application);
    const tag = std.math.maxInt(u64); // The full nonzero caller range is available.
    const zero = try runtime.createCommand(application, c.Z_CLIP_READ, null);
    try std.testing.expectEqual(@as(u32, abi.INVALID), runtime.submit(application, zero, 0));
    try std.testing.expect(application.requests == null);

    const first = try runtime.createCommand(application, c.Z_CLIP_READ, null);
    first.kind = c.UHDK_REQUEST_CLIPBOARD_TEXT;
    try std.testing.expectEqual(@as(u32, abi.OK), runtime.submit(application, first, tag));

    const old_native_id = first.id;
    const duplicate = try runtime.createCommand(application, c.Z_CLIP_READ, null);
    try std.testing.expectEqual(@as(u32, c.UHDK_STATUS_BUSY), runtime.submit(application, duplicate, tag));
    try std.testing.expectEqual(@as(u32, abi.OK), app_api.uhdk_request_cancel(handle, tag));
    runtime.dispatch(handle);

    const queued_duplicate = try runtime.createCommand(application, c.Z_CLIP_READ, null);
    try std.testing.expectEqual(@as(u32, c.UHDK_STATUS_BUSY), runtime.submit(application, queued_duplicate, tag));
    try std.testing.expectEqual(@as(u32, c.UHDK_STATUS_NOT_FOUND), app_api.uhdk_request_cancel(handle, tag));

    var events: c.uhdk_event_list = undefined;
    try std.testing.expectEqual(@as(u32, abi.OK), app_api.poll(handle, 0, &events));
    try std.testing.expectEqual(@as(u64, 1), events.len);

    const result: *const c.uhdk_request_result = @ptrCast(@alignCast(events.ptr[0].data.?));
    try std.testing.expectEqual(tag, result.tag);
    try std.testing.expectEqual(@as(u32, abi.CANCELLED), result.status);

    const second = try runtime.createCommand(application, c.Z_CLIP_READ, null);
    try std.testing.expectEqual(@as(u32, abi.OK), runtime.submit(application, second, tag));
    try std.testing.expect(second.id != old_native_id);
    runtime.complete(handle, old_native_id, abi.OK, null);
    try std.testing.expect(application.requests == second);
    try std.testing.expect(application.pending_head == null);
    try std.testing.expectEqual(@as(u32, abi.OK), app_api.uhdk_request_cancel(handle, tag));
    runtime.dispatch(handle);
    try std.testing.expectEqual(@as(u32, abi.OK), app_api.poll(handle, 0, &events));
    try std.testing.expectEqual(@as(u64, 1), events.len);
}

test "cycle end markers survive public event batching" {
    const app_api = @import("api/app.zig");
    const application = try Application.create(std.testing.allocator, std.testing.io, "cycles");
    defer destroyApplication(application);
    application.running = true;
    application.main_thread = std.Thread.getCurrentId();

    const window = try runtime.createObject(application, c.Z_KIND_WINDOW);
    defer {
        window.arena.deinit();
        application.gpa.destroy(window);
    }

    const handle = runtime.toAppHandle(application);
    var event = std.mem.zeroes(c.z_event);
    event.window = runtime.castHandle(*c.uhdk_window, window);
    event.type = c.UHDK_EVENT_POINTER_BUTTON;
    event.data.pointer.button = c.UHDK_BUTTON_PRIMARY;
    event.data.pointer.pressed = 1;
    runtime.emit(handle, &event);
    event.data.pointer.pressed = 0;
    runtime.emit(handle, &event);

    var batch: c.uhdk_event_list = undefined;
    try std.testing.expectEqual(@as(u32, abi.OK), app_api.poll(handle, 0, &batch));
    try std.testing.expectEqual(@as(u64, 3), batch.len);
    try std.testing.expect(batch.ptr[0].cycle_id != 0);
    try std.testing.expectEqual(batch.ptr[0].cycle_id, batch.ptr[1].cycle_id);
    try std.testing.expectEqual(batch.ptr[0].cycle_id, batch.ptr[2].cycle_id);
    try std.testing.expectEqual(@as(u32, c.UHDK_EVENT_CYCLE_END), batch.ptr[2].type);
    try std.testing.expectEqual(@as(u64, @sizeOf(c.uhdk_cycle_end_event)), batch.ptr[2].data_size);

    const ending: *const c.uhdk_cycle_end_event = @ptrCast(@alignCast(batch.ptr[2].data.?));
    try std.testing.expectEqual(@as(u32, c.UHDK_CYCLE_COMPLETED), ending.reason);
}
