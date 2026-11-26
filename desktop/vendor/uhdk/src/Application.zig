//! Internal application ownership.
const std = @import("std");
const c = @import("native");
const runtime = @import("runtime.zig");
const abi = @import("abi.zig");
const Event = @import("Event.zig");
const Request = @import("Request.zig");
const Resource = @import("Resource.zig");
const arenas = @import("arenas.zig");

const Application = @This();

gpa: std.mem.Allocator,
io: std.Io,
mutex: std.Io.Mutex = .init,
in_dispatch: bool = false,
next_cycle: u64 = 1,

objects: ?*Resource = null,
queue_head: ?*Request = null,
queue_tail: ?*Request = null,
requests: ?*Request = null,

io_active: ?*Request = null,
io_completed_head: ?*Request = null,
io_completed_tail: ?*Request = null,
io_pending: usize = 0,
io_worker: ?std.Thread = null,
io_available: std.Io.Event = .unset,
io_exit: bool = false,

// Test-only gate permits deterministic blocked-filesystem scheduling tests.
io_test_hook: if (@import("builtin").is_test) ?struct {
    context: *anyopaque,
    before: *const fn (*anyopaque) void,
} else void = if (@import("builtin").is_test) null else {},
io_head: ?*Request = null,
io_tail: ?*Request = null,

pending_head: ?*Event = null,
pending_tail: ?*Event = null,
published: ?*Event = null,
scratch: arenas.BumpArena,

name: []u8,
application_id: []const u8 = "",
epoch: u64,
deadline: u64 = 0,
next_id: u64 = 1,

running: bool = false,
native_started: bool = false,
native_error: abi.Status = abi.OK,
stopping: bool = false,
stopped_sent: bool = false,
stopped_seen: bool = false,
event_error: abi.Status = abi.OK,
main_thread: ?std.Thread.Id = null,

preferences: c.uhdk_preferences = std.mem.zeroes(c.uhdk_preferences),
stats: c.uhdk_stats = std.mem.zeroes(c.uhdk_stats),
last_frame_time: ?u64 = null,

session_gl: c.uhdk_gl_functions = std.mem.zeroes(c.uhdk_gl_functions),
session_window: ?*c.uhdk_window = null,
session_has_gl: bool = false,
session_status: abi.Status = abi.OK,
session_active: bool = false,
session_drawable: bool = false,
session_first: bool = true,
session_on_demand: bool = false,
startup_timeout_ns: u64 = 10 * std.time.ns_per_s,

pub fn create(gpa: std.mem.Allocator, io: std.Io, name: []const u8) !*Application {
    const self = try gpa.create(Application);
    errdefer gpa.destroy(self);

    const owned_name = try gpa.dupe(u8, name);
    errdefer gpa.free(owned_name);

    const scratch = try arenas.BumpArena.init(gpa, io);
    self.* = .{
        .gpa = gpa,
        .io = io,
        .name = owned_name,
        .scratch = scratch,
        .epoch = runtime.now(io),
    };
    return self;
}

pub fn lock(self: *Application) void {
    self.mutex.lockUncancelable(self.io);
}

pub fn unlock(self: *Application) void {
    self.mutex.unlock(self.io);
}

pub fn notify(self: *Application) void {
    // Wake native dispatch for events and worker completions.
    if (self.native_started) c.z_native_wake();
}
