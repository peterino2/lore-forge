//! Validation and representation at the C ABI boundary.
const std = @import("std");
const c = @import("native");
const runtime = @import("runtime.zig");

pub const OK = c.UHDK_STATUS_OK;
pub const INVALID = c.UHDK_STATUS_INVALID_ARGUMENT;
pub const OOM = c.UHDK_STATUS_OUT_OF_MEMORY;
pub const UNAVAILABLE = c.UHDK_STATUS_UNAVAILABLE;
pub const CANCELLED = c.UHDK_STATUS_CANCELLED;
pub const Status = c.uhdk_status;
pub const Arena = std.heap.ArenaAllocator;
pub const IO_READ = 100;
pub const IO_WRITE = 101;
pub const IO_INFO = 102;

pub fn validSpan(ptr: ?*const anyopaque, len: u64) bool {
    return len <= std.math.maxInt(usize) and (len == 0 or ptr != null);
}

pub fn bytes(t: c.uhdk_bytes) []const u8 {
    return if (t.len == 0) "" else @as([*]const u8, @ptrCast(t.ptr))[0..@intCast(t.len)];
}

pub fn textBytes(text: c.uhdk_text) []const u8 {
    return bytes(.{ .ptr = @ptrCast(text.ptr), .len = text.len });
}

pub fn validText(t: c.uhdk_text, no_nul: bool) bool {
    return validSpan(t.ptr, t.len) and
        std.unicode.utf8ValidateSlice(textBytes(t)) and
        (!no_nul or std.mem.findScalar(u8, textBytes(t), 0) == null);
}

pub fn textSpan(s: []const u8) c.uhdk_text {
    return .{ .ptr = s.ptr, .len = s.len };
}

pub fn copyText(arena: std.mem.Allocator, t: c.uhdk_text) !c.uhdk_text {
    return textSpan(try arena.dupe(u8, textBytes(t)));
}

pub fn copyBytes(arena: std.mem.Allocator, t: c.uhdk_bytes) !c.uhdk_bytes {
    const b = try arena.dupe(u8, bytes(t));
    return .{ .ptr = b.ptr, .len = b.len };
}

pub fn validDescriptor(comptime T: type, handle: [*c]const T) bool {
    return handle != null and handle.*.struct_size >= @sizeOf(T);
}

pub fn writeOutput(comptime T: type, dest: [*c]T, value: T) Status {
    if (dest == null or dest.*.struct_size < @sizeOf(T)) return INVALID;

    dest.* = value;
    dest.*.struct_size = @sizeOf(T);
    return OK;
}

pub fn finiteSize(s: c.uhdk_size) bool {
    return std.math.isFinite(s.width) and
        std.math.isFinite(s.height) and
        s.width >= 0 and s.height >= 0 and
        s.width <= 65536 and s.height <= 65536;
}

pub fn boundary(s: []const u8, offset: u64) bool {
    return offset <= s.len and (offset == s.len or (s[@intCast(offset)] & 0xC0) != 0x80);
}

pub fn statusMessage(status: Status) c.uhdk_text {
    return textSpan(switch (status) {
        c.UHDK_STATUS_OK => "Success",
        c.UHDK_STATUS_CANCELLED => "Operation cancelled",
        c.UHDK_STATUS_UNSUPPORTED => "Operation not supported",
        c.UHDK_STATUS_INVALID_ARGUMENT => "Invalid argument",
        c.UHDK_STATUS_OUT_OF_MEMORY => "Out of memory",
        c.UHDK_STATUS_PERMISSION_DENIED => "Permission denied",
        c.UHDK_STATUS_UNAVAILABLE => "Resource unavailable",
        c.UHDK_STATUS_NOT_FOUND => "Not found",
        c.UHDK_STATUS_BUSY => "Resource or request tag is busy",
        c.UHDK_STATUS_WRONG_THREAD => "Called from the wrong thread",
        c.UHDK_STATUS_OS_ERROR => "Operating system error",
        c.UHDK_STATUS_BUFFER_TOO_SMALL => "Buffer or requested size limit is too small",
        else => "Unknown UHDK status",
    });
}
