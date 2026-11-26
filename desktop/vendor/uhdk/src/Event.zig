//! Internal event ownership.
const std = @import("std");
const c = @import("native");
const abi = @import("abi.zig");
const Resource = @import("Resource.zig");

const Event = @This();
next: ?*Event = null,
arena: abi.Arena,
gpa: std.mem.Allocator,
event: c.z_event = std.mem.zeroes(c.z_event),
pins: std.ArrayList(*Resource) = .empty,
