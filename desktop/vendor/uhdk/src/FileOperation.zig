//! One I/O-worker file operation. Each step transfers at most one chunk. may need more work to do batched chunking
const FileOperation = @This();

const std = @import("std");
const c = @import("native");
const Allocator = std.mem.Allocator;

pub const Kind = enum { read, write, info };
pub const FileKind = enum { file, directory, other };
pub const Info = struct {
    size: u64,
    modified_ns: i64,
    kind: FileKind,
};

pub const Result = union(enum) {
    pending,
    bytes: []const u8,
    info: Info,
    written,
};

kind: Kind,
gpa: Allocator,
path: []const u8,
input: []const u8 = &.{},
limit: u64 = 0,
reader: ?*anyopaque = null,
writer: ?*anyopaque = null,
contents: std.ArrayList(u8) = .empty,
offset: u64 = 0,
started: bool = false,

pub fn init(
    gpa: Allocator,
    kind: Kind,
    path: []const u8,
    input: []const u8,
    limit: u64,
) FileOperation {
    return .{ .gpa = gpa, .kind = kind, .path = path, .input = input, .limit = limit };
}

pub fn close(self: *FileOperation) void {
    if (self.reader) |reader| c.z_file_reader_close(reader);
    self.reader = null;
    if (self.writer) |writer| c.z_file_writer_close(writer);
    self.writer = null;
}

pub fn deinit(self: *FileOperation) void {
    self.close();
    self.contents.deinit(self.gpa);
    self.* = undefined;
}

/// The caller checks cancellation before each step. A successful replacement is
/// the commit point; subsequent cancellation must not change its successful result.
pub fn step(self: *FileOperation) !Result {
    if (self.kind == .info) {
        return .{ .info = try metadata(self.path, true) };
    }

    if (!self.started) {
        switch (self.kind) {
            .read => {
                // Reject nonregular files and do not follow the final symlink.
                // Filesystem metadata remains advisory under concurrent changes.
                const stat = try metadata(self.path, false);
                if (stat.kind != .file) return error.NotRegularFile;
                if (stat.size > self.limit) return error.StreamTooLong;

                try statusError(c.z_file_reader_open(pathSpan(self.path), &self.reader));
            },
            .write => {
                try statusError(c.z_file_writer_open(pathSpan(self.path), &self.writer));
            },
            .info => unreachable,
        }

        self.started = true;
        return .pending;
    }

    const chunk_size = 256 * 1024;
    if (self.kind == .read) {
        var chunk: [chunk_size]u8 = undefined;
        const remaining = self.limit -| self.contents.items.len;
        const capacity = @min(chunk.len, remaining +| 1);
        var count: usize = 0;
        try statusError(c.z_file_reader_read(self.reader.?, self.offset, &chunk, capacity, &count));
        if (count == 0) return .{ .bytes = self.contents.items };
        if (count > remaining) return error.StreamTooLong;

        try self.contents.appendSlice(self.gpa, chunk[0..count]);
        self.offset += count;
        return .pending;
    }

    if (self.offset < self.input.len) {
        const remaining = self.input[@intCast(self.offset)..];
        var count: usize = 0;
        const part = remaining[0..@min(chunk_size, remaining.len)];
        try statusError(c.z_file_writer_write(self.writer.?, self.offset, part.ptr, part.len, &count));
        if (count == 0) return error.WriteFailed;

        self.offset += count;
        return .pending;
    }

    try statusError(c.z_file_writer_commit(self.writer.?));
    self.writer = null;
    return .written;
}

fn pathSpan(path: []const u8) c.uhdk_bytes {
    return .{ .ptr = path.ptr, .len = path.len };
}

fn metadata(path: []const u8, follow: bool) !Info {
    var value: c.z_file_metadata = undefined;
    try statusError(c.z_file_metadata_read(pathSpan(path), @intFromBool(follow), &value));
    return .{
        .size = value.size,
        .modified_ns = value.modified_ns,
        .kind = switch (value.type) {
            c.Z_FILE_TYPE_REGULAR => .file,
            c.Z_FILE_TYPE_DIRECTORY => .directory,
            else => .other,
        },
    };
}

fn statusError(status: u32) !void {
    return switch (status) {
        c.Z_FILE_OK => {},
        c.Z_FILE_NOT_FOUND => error.FileNotFound,
        c.Z_FILE_ACCESS_DENIED => error.AccessDenied,
        c.Z_FILE_NOT_REGULAR => error.NotRegularFile,
        c.Z_FILE_INVALID_PATH => error.InvalidPath,
        c.Z_FILE_OUT_OF_MEMORY => error.OutOfMemory,
        else => error.Unexpected,
    };
}

test "chunked replacement, bounded read, and cancellation before commit" {
    const gpa = std.testing.allocator;
    const io = std.testing.io;
    var temporary = std.testing.tmpDir(.{});
    defer temporary.cleanup();

    const directory = try temporary.dir.realPathFileAlloc(io, ".", gpa);
    defer gpa.free(directory);

    const path = try std.fs.path.join(gpa, &.{ directory, "document" });
    defer gpa.free(path);

    const contents = try gpa.alloc(u8, 600_000);
    defer gpa.free(contents);
    @memset(contents, 0xab);

    var write = FileOperation.init(gpa, .write, path, contents, 0);
    defer write.deinit();

    var passes: usize = 0;
    while (try write.step() == .pending) : (passes += 1) {}
    try std.testing.expect(passes >= 4);

    var read = FileOperation.init(gpa, .read, path, &.{}, contents.len);
    defer read.deinit();
    while (true) {
        switch (try read.step()) {
            .bytes => |result| {
                try std.testing.expectEqualSlices(u8, contents, result);
                break;
            },
            .pending => {},
            else => unreachable,
        }
    }

    var limited = FileOperation.init(gpa, .read, path, &.{}, 10);
    defer limited.deinit();
    try std.testing.expectError(error.StreamTooLong, limited.step());

    var cancelled = FileOperation.init(gpa, .write, path, "changed", 0);
    try std.testing.expect(try cancelled.step() == .pending);
    try std.testing.expect(try cancelled.step() == .pending);
    cancelled.deinit();

    const preserved = try temporary.dir.readFileAlloc(io, "document", gpa, .limited(contents.len + 1));
    defer gpa.free(preserved);
    try std.testing.expectEqualSlices(u8, contents, preserved);
}
