//! Internal request ownership.
const std = @import("std");
const c = @import("native");
const abi = @import("abi.zig");
const Event = @import("Event.zig");
const Resource = @import("Resource.zig");
const FileOperation = @import("FileOperation.zig");

const Request = @This();
pub const Completion = enum { request, resource, discard };
next: ?*Request = null,
queued_next: ?*Request = null,
arena: abi.Arena,
gpa: std.mem.Allocator,
data: c.z_command = std.mem.zeroes(c.z_command),
node: *Event,
id: u64 = 0, // Private monotonically increasing native identity.
tag: u64 = 0,
kind: u32 = 0,
cancelled: bool = false,
native_deferred: bool = false,
completion: Completion = .request,
pins: std.ArrayList(*Resource) = .empty,
file_operation: ?FileOperation = null,

io_status: abi.Status = abi.OK,
io_result: c.z_request_result = std.mem.zeroes(c.z_request_result),

io_prepared: ?*anyopaque = null,
