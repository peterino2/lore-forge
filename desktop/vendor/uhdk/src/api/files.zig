//! C ABI entry points for files.
const std = @import("std");
const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");

pub export fn uhdk_file_dialog_show_async(
    handle: ?*c.uhdk_session,
    desc: [*c]const c.uhdk_file_dialog_desc,
    tag: u64,
) abi.Status {
    if (handle == null or !abi.validDescriptor(c.uhdk_file_dialog_desc, desc)) return abi.INVALID;

    const d = desc.*;
    if (d.kind > c.UHDK_DIALOG_SAVE_FILE or
        !abi.validText(d.title, true) or
        !abi.validText(d.accept_label, true) or
        !abi.validText(d.suggested_name, true) or
        !abi.validSpan(d.filters, d.filters_len) or
        d.filters_len > 64) return abi.INVALID;
    if (d.parent != null and (runtime.fromObjectHandle(d.parent).app != runtime.fromAppHandle(handle) or
        !runtime.fromObjectHandle(d.parent).alive)) return abi.INVALID;
    if (d.initial_directory != null and runtime.fromObjectHandle(d.initial_directory).app != runtime.fromAppHandle(handle)) return abi.INVALID;

    const command = runtime.createAppCommand(handle, c.Z_DIALOG) catch |err| return runtime.applicationError(err);
    command.kind = c.UHDK_REQUEST_FILE_DIALOG;
    command.data.dialog = d;
    runtime.copyDialog(command) catch |err| {
        runtime.abandon(command);
        return if (err == error.OutOfMemory) abi.OOM else abi.INVALID;
    };
    return runtime.submit(runtime.fromAppHandle(handle), command, tag);
}

pub export fn uhdk_file_create_from_native_path(
    handle: ?*c.uhdk_session,
    path: c.uhdk_bytes,
    out: [*c]?*c.uhdk_file,
) abi.Status {
    if (handle == null or
        out == null or
        !abi.validSpan(path.ptr, path.len) or
        path.len == 0) return abi.INVALID;
    if (@import("builtin").os.tag != .windows and
        (abi.bytes(path)[0] != '/' or std.mem.findScalar(u8, abi.bytes(path), 0) != null)) return abi.INVALID;
    if (runtime.validateMainThreadSessionReady(runtime.fromAppHandle(handle)) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;

    const object = runtime.createObject(runtime.fromAppHandle(handle), c.Z_KIND_FILE) catch return abi.OOM;
    const status = c.z_native_file_init(runtime.castHandle(*c.uhdk_file, object), path, .{ .ptr = null, .len = 0 }, null);
    if (status != abi.OK) {
        runtime.release(object);
        return status;
    }

    out.* = runtime.castHandle(*c.uhdk_file, object);
    return abi.OK;
}

pub export fn uhdk_file_create_from_uri(
    handle: ?*c.uhdk_session,
    uri: c.uhdk_text,
    out: [*c]?*c.uhdk_file,
) abi.Status {
    if (handle == null or out == null or !abi.validText(uri, true)) return abi.INVALID;
    if (runtime.validateMainThreadSessionReady(runtime.fromAppHandle(handle)) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;

    const object = runtime.createObject(runtime.fromAppHandle(handle), c.Z_KIND_FILE) catch return abi.OOM;
    const status = c.z_native_file_init(runtime.castHandle(*c.uhdk_file, object), .{ .ptr = null, .len = 0 }, uri, null);
    if (status != abi.OK) {
        runtime.release(object);
        return status;
    }

    out.* = runtime.castHandle(*c.uhdk_file, object);
    return abi.OK;
}

pub export fn uhdk_file_retain(handle: ?*c.uhdk_file) void {
    if (handle != null) runtime.retain(runtime.fromObjectHandle(handle));
}

pub export fn uhdk_file_release(handle: ?*c.uhdk_file) void {
    if (handle != null) runtime.release(runtime.fromObjectHandle(handle));
}

pub export fn uhdk_file_copy_representation(
    handle: ?*c.uhdk_file,
    form: u32,
    buffer: [*c]u8,
    capacity: u64,
    out: [*c]u64,
) abi.Status {
    if (handle == null or out == null or !abi.validSpan(buffer, capacity)) return abi.INVALID;

    const object = runtime.fromObjectHandle(handle);
    const status = runtime.validateMainThreadObjectReady(object, c.Z_KIND_FILE);
    if (status != abi.OK) return status;

    const data = switch (form) {
        c.UHDK_FILE_DISPLAY_NAME => object.payload.file.display,
        c.UHDK_FILE_URI => object.payload.file.uri,
        c.UHDK_FILE_NATIVE_PATH => object.payload.file.native_path,
        else => return abi.INVALID,
    };

    if (@import("builtin").os.tag == .windows and form == c.UHDK_FILE_URI and data.len == 0)
        return c.UHDK_STATUS_UNSUPPORTED;
    out.* = data.len;
    if (buffer == null and capacity == 0) return abi.OK;
    if (capacity < data.len) return c.UHDK_STATUS_BUFFER_TOO_SMALL;
    if (data.len > 0) @memcpy(buffer[0..data.len], data);
    return abi.OK;
}

pub export fn uhdk_file_read_all_async(handle: ?*c.uhdk_file, limit: u64, tag: u64) abi.Status {
    const command = runtime.createObjectCommand(handle, c.Z_KIND_FILE, abi.IO_READ) catch |err| return runtime.objectError(err);
    command.kind = c.UHDK_REQUEST_FILE_READ;
    command.data.limit = limit;
    return runtime.submit(runtime.fromObjectHandle(handle).app, command, tag);
}

pub export fn uhdk_file_write_all_async(
    handle: ?*c.uhdk_file,
    data: c.uhdk_bytes,
    tag: u64,
) abi.Status {
    if (!abi.validSpan(data.ptr, data.len)) return abi.INVALID;

    const command = runtime.createObjectCommand(handle, c.Z_KIND_FILE, abi.IO_WRITE) catch |err| return runtime.objectError(err);
    command.kind = c.UHDK_REQUEST_FILE_WRITE;
    command.data.bytes = abi.copyBytes(command.arena.allocator(), data) catch {
        runtime.abandon(command);
        return abi.OOM;
    };
    return runtime.submit(runtime.fromObjectHandle(handle).app, command, tag);
}

pub export fn uhdk_file_get_info_async(handle: ?*c.uhdk_file, tag: u64) abi.Status {
    const command = runtime.createObjectCommand(handle, c.Z_KIND_FILE, abi.IO_INFO) catch |err| return runtime.objectError(err);
    command.kind = c.UHDK_REQUEST_FILE_INFO;
    return runtime.submit(runtime.fromObjectHandle(handle).app, command, tag);
}

pub export fn uhdk_watch_create_async(handle: ?*c.uhdk_file, tag: u64) abi.Status {
    const command = runtime.createObjectCommand(handle, c.Z_KIND_FILE, c.Z_WATCH) catch |err| return runtime.objectError(err);
    const f = runtime.fromObjectHandle(handle);
    const object = runtime.createObject(f.app, c.Z_KIND_WATCH) catch {
        runtime.abandon(command);
        return abi.OOM;
    };

    object.payload.watch.owner = f;
    runtime.retain(f);
    command.data.other = object;
    command.kind = c.UHDK_REQUEST_WATCH;
    return runtime.submit(f.app, command, tag);
}

pub export fn uhdk_watch_destroy(handle: ?*c.uhdk_watch) void {
    if (handle != null) runtime.destroyObject(runtime.fromObjectHandle(handle));
}
