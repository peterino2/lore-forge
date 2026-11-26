//! Local file URIs preserve arbitrary POSIX filename bytes.
const std = @import("std");
const n = @import("native");
const abi = @import("../abi.zig");
const runtime = @import("../runtime.zig");

pub fn decode(allocator: std.mem.Allocator, uri: []const u8) ![]u8 {
    const encoded = if (std.mem.startsWith(u8, uri, "file:///")) uri[7..] else if (std.mem.startsWith(u8, uri, "file://localhost/")) uri[16..] else return error.Invalid;
    var result: std.Io.Writer.Allocating = .init(allocator);
    errdefer result.deinit();

    var i: usize = 0;
    while (i < encoded.len) : (i += 1) {
        var byte = encoded[i];
        if (byte == '%') {
            if (encoded.len - i < 3) return error.Invalid;
            if (!std.ascii.isHex(encoded[i + 1]) or !std.ascii.isHex(encoded[i + 2])) return error.Invalid;

            byte = std.fmt.parseInt(u8, encoded[i + 1 ..][0..2], 16) catch return error.Invalid;
            i += 2;
        } else if (byte == '?' or byte == '#') return error.Invalid;
        if (byte == 0) return error.Invalid;

        try result.writer.writeByte(byte);
    }

    return result.toOwnedSlice();
}

fn encode(allocator: std.mem.Allocator, path: []const u8) ![]u8 {
    var result: std.Io.Writer.Allocating = .init(allocator);
    errdefer result.deinit();
    try result.writer.writeAll("file://");
    for (path) |byte| {
        if (std.ascii.isAlphanumeric(byte) or std.mem.findScalar(u8, "/-._~", byte) != null) {
            try result.writer.writeByte(byte);
        } else try result.writer.print("%{X:0>2}", .{byte});
    }

    return result.toOwnedSlice();
}

pub fn init(file: ?*n.uhdk_file, path: n.uhdk_bytes, uri: n.uhdk_text, grant: ?*anyopaque) u32 {
    if (grant != null) return n.UHDK_STATUS_UNSUPPORTED;

    const object = runtime.fromObjectHandle(file);
    var arena: std.heap.ArenaAllocator = .init(object.app.gpa);
    defer arena.deinit();

    const allocator = arena.allocator();
    const bytes = if (path.len != 0) abi.bytes(path) else decode(allocator, abi.textBytes(uri)) catch |err| return if (err == error.Invalid) abi.INVALID else abi.OOM;
    if (bytes.len == 0 or bytes[0] != '/' or std.mem.findScalar(u8, bytes, 0) != null) return abi.INVALID;

    const encoded = encode(allocator, bytes) catch return abi.OOM;
    const basename = std.fs.path.basename(bytes);

    // Display text is lossy only when the native byte name isn't UTF-8.
    const display = if (std.unicode.utf8ValidateSlice(basename)) basename else "(non-UTF-8 filename)";
    return n.z_file_init(file, .{ .ptr = bytes.ptr, .len = bytes.len }, abi.textSpan(encoded), abi.textSpan(display), null);
}

test "file URI preserves POSIX bytes and rejects remote, NUL, malformed escapes" {
    const allocator = std.testing.allocator;
    const original = "/tmp/a b%#\xff";
    const uri = try encode(allocator, original);
    defer allocator.free(uri);
    try std.testing.expectEqualStrings("file:///tmp/a%20b%25%23%FF", uri);

    const path = try decode(allocator, uri);
    defer allocator.free(path);
    try std.testing.expectEqualStrings(original, path);
    for ([_][]const u8{ "https://host/file", "file://host/path", "file:///a%", "file:///a%XX", "file:///a%00", "file:///a%+1", "file:///a#fragment" }) |bad| {
        try std.testing.expectError(error.Invalid, decode(allocator, bad));
    }

    const local = try decode(allocator, "file://localhost/tmp/a");
    defer allocator.free(local);
    try std.testing.expectEqualStrings("/tmp/a", local);
}
