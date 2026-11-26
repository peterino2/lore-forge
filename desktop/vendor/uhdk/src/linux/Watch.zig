//! inotify watches observe a document's parent so atomic replacement keeps the
//! watch attached to the name. Directory watches cover immediate children only.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
pub const Watch = struct {
    next: ?*Watch = null,
    handle: ?*n.uhdk_watch,
    root: ?*n.uhdk_file,
    fd: c_int,
    directory: []u8,
    name: []u8,
};

fn backend() *native.Backend {
    return native.instance.?;
}

pub fn prepare(root: ?*n.uhdk_file, handle: ?*n.uhdk_watch, out: *?*anyopaque) u32 {
    const path = backend().app.gpa.dupeSentinel(u8, abi.bytes(n.z_file_path(root)), 0) catch return abi.OOM;
    defer backend().app.gpa.free(path);

    const kind = c.z_linux_is_directory(path);
    if (kind < 0 and c.z_linux_errno() != c.ENOENT) return n.UHDK_STATUS_OS_ERROR;

    const directory = backend().app.gpa.dupeSentinel(u8, if (kind == 1) path else std.fs.path.dirname(path) orelse "/", 0) catch return abi.OOM;
    defer backend().app.gpa.free(directory);

    const fd = c.inotify_init1(c.IN_NONBLOCK | c.IN_CLOEXEC);
    if (fd < 0) return n.UHDK_STATUS_OS_ERROR;

    const mask = c.IN_CREATE | c.IN_DELETE | c.IN_MOVED_FROM | c.IN_MOVED_TO | c.IN_MODIFY | c.IN_ATTRIB | c.IN_DELETE_SELF | c.IN_MOVE_SELF | c.IN_ONLYDIR;
    if (c.inotify_add_watch(fd, directory, mask) < 0) {
        _ = c.close(fd);
        return n.UHDK_STATUS_OS_ERROR;
    }

    const w = allocate(fd, root, handle, directory, if (kind == 1) "" else std.fs.path.basename(path)) catch {
        _ = c.close(fd);
        return abi.OOM;
    };

    out.* = w;
    return abi.OK;
}

pub fn commit(handle: ?*n.uhdk_watch, prepared: *anyopaque) void {
    const w: *Watch = @ptrCast(@alignCast(prepared));
    w.next = backend().watches;
    backend().watches = w;
    n.z_object_set_native(handle, w);
}

fn allocate(fd: c_int, root: ?*n.uhdk_file, handle: ?*n.uhdk_watch, directory: []const u8, name: []const u8) !*Watch {
    const gpa = backend().app.gpa;
    const w = try gpa.create(Watch);
    errdefer gpa.destroy(w);

    const dir = try gpa.dupe(u8, directory);
    errdefer gpa.free(dir);
    w.* = .{ .fd = fd, .root = root, .handle = handle, .directory = dir, .name = try gpa.dupe(u8, name) };
    return w;
}

pub fn poll(fds: *std.ArrayList(c.struct_pollfd)) !void {
    var w = backend().watches;
    while (w) |item| : (w = item.next) if (item.fd >= 0) try fds.append(backend().app.gpa, .{ .fd = item.fd, .events = c.POLLIN, .revents = 0 });
}

pub fn flags(mask: u32) u32 {
    var value: u32 = 0;
    if (mask & (c.IN_CREATE | c.IN_MOVED_TO) != 0) value |= n.UHDK_CHANGE_CREATED;
    if (mask & (c.IN_DELETE | c.IN_MOVED_FROM) != 0) value |= n.UHDK_CHANGE_REMOVED;
    if (mask & c.IN_MODIFY != 0) value |= n.UHDK_CHANGE_CONTENT;
    if (mask & c.IN_ATTRIB != 0) value |= n.UHDK_CHANGE_METADATA;
    if (mask & (c.IN_MOVED_TO | c.IN_MOVED_FROM) != 0) value |= n.UHDK_CHANGE_RENAMED;
    if (mask & c.IN_Q_OVERFLOW != 0) value |= n.UHDK_CHANGE_RESCAN_REQUIRED;
    if (mask & (c.IN_DELETE_SELF | c.IN_MOVE_SELF | c.IN_IGNORED | c.IN_UNMOUNT) != 0) value |= n.UHDK_CHANGE_ROOT_INVALIDATED;
    return value;
}

fn emit(w: *Watch, changes: u32, name: []const u8, status: u32) void {
    var file = w.root;
    if (w.name.len == 0 and name.len != 0) {
        const path = std.fs.path.join(backend().app.gpa, &.{ w.directory, name }) catch null;
        if (path) |p| {
            defer backend().app.gpa.free(p);
            file = n.z_file_from_url(runtime.toAppHandle(backend().app), .{ .ptr = p.ptr, .len = p.len }, null);
        } else file = null;
    }

    defer if (file != null and file != w.root) n.uhdk_file_release(file);
    var event = std.mem.zeroes(n.z_event);
    event.type = n.UHDK_EVENT_WATCH;
    event.data.watch = .{ .watch = w.handle, .flags = changes, .status = status, .file = file };
    n.z_emit(runtime.toAppHandle(backend().app), &event);
}

pub fn tick() void {
    var cursor = backend().watches;
    while (cursor) |w| : (cursor = w.next) {
        if (w.fd < 0) continue;

        var buffer: [65536]u8 align(@alignOf(c.struct_inotify_event)) = undefined;
        const count = c.z_linux_read(w.fd, &buffer, buffer.len);
        if (count < 0) {
            if (c.z_linux_errno() != c.EAGAIN and c.z_linux_errno() != c.EINTR) {
                emit(w, n.UHDK_CHANGE_ROOT_INVALIDATED, "", n.UHDK_STATUS_OS_ERROR);
                _ = c.close(w.fd);
                w.fd = -1;
            }

            continue;
        }

        var offset: usize = 0;
        while (offset + @sizeOf(c.struct_inotify_event) <= @as(usize, @intCast(count))) {
            const event: *const c.struct_inotify_event = @ptrCast(@alignCast(&buffer[offset]));
            const start = offset + @sizeOf(c.struct_inotify_event);
            offset = start + event.len;
            if (offset > @as(usize, @intCast(count))) break;

            const bytes = buffer[start..offset];
            const name = bytes[0 .. std.mem.findScalar(u8, bytes, 0) orelse bytes.len];
            const changes = flags(event.mask);
            const root_event = changes & (n.UHDK_CHANGE_ROOT_INVALIDATED | n.UHDK_CHANGE_RESCAN_REQUIRED) != 0;
            if (changes != 0 and (root_event or w.name.len == 0 or std.mem.eql(u8, name, w.name))) emit(w, changes, if (root_event) "" else name, abi.OK);
            if (changes & n.UHDK_CHANGE_ROOT_INVALIDATED != 0) {
                _ = c.close(w.fd);
                w.fd = -1;
                break;
            }
        }
    }
}

pub fn destroy(w: *Watch) void {
    var link = &backend().watches;
    while (link.* != w) link = &link.*.?.next;
    link.* = w.next;
    if (w.fd >= 0) _ = c.close(w.fd);
    backend().app.gpa.free(w.directory);
    backend().app.gpa.free(w.name);
    backend().app.gpa.destroy(w);
}

test "watch replacement is remove/create, overflow and invalidation stay distinct" {
    try std.testing.expectEqual(@as(u32, n.UHDK_CHANGE_CREATED | n.UHDK_CHANGE_RENAMED), flags(c.IN_MOVED_TO));
    try std.testing.expectEqual(@as(u32, n.UHDK_CHANGE_RESCAN_REQUIRED), flags(c.IN_Q_OVERFLOW));
    try std.testing.expectEqual(@as(u32, n.UHDK_CHANGE_ROOT_INVALIDATED), flags(c.IN_IGNORED));
}
