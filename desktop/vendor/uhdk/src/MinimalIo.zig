//! UHDK's small blocking `std.Io` implementation.
//!
//! UHDK schedules file work on its own worker. This interface exists only for
//! clocks and the futex operations used by `std.Io.Mutex` and `std.Io.Event`.
const std = @import("std");
const c = @import("native");

const Io = std.Io;

pub const instance: Io = .{
    .userdata = null,
    .vtable = &vtable,
};

const vtable: Io.VTable = blk: {
    var result = Io.failing.vtable.*;
    result.futexWait = futexWait;
    result.futexWaitUncancelable = futexWaitUncancelable;
    result.futexWake = futexWake;
    result.now = now;
    break :blk result;
};

fn futexWait(_: ?*anyopaque, ptr: *const u32, expected: u32, timeout: Io.Timeout) Io.Cancelable!void {
    const duration = timeout.toDurationFromNow(instance);
    const timeout_ns: u64 = if (duration) |value|
        std.math.lossyCast(u64, @max(0, value.raw.toNanoseconds()))
    else
        0;
    c.z_io_wait(ptr, expected, timeout_ns, @intFromBool(duration != null));
}

fn futexWaitUncancelable(_: ?*anyopaque, ptr: *const u32, expected: u32) void {
    c.z_io_wait(ptr, expected, 0, 0);
}

fn futexWake(_: ?*anyopaque, ptr: *const u32, max_waiters: u32) void {
    c.z_io_wake(ptr, max_waiters);
}

fn now(_: ?*anyopaque, clock: Io.Clock) Io.Timestamp {
    return .{ .nanoseconds = c.z_io_now(@intFromEnum(clock)) };
}

test "clock and event wake" {
    var event: Io.Event = .unset;
    const worker = try std.Thread.spawn(.{}, struct {
        fn run(target: *Io.Event) void {
            const start = c.z_io_now(@intFromEnum(Io.Clock.awake));
            while (c.z_io_now(@intFromEnum(Io.Clock.awake)) - start < std.time.ns_per_ms)
                std.atomic.spinLoopHint();
            target.set(instance);
        }
    }.run, .{&event});
    defer worker.join();
    try event.waitTimeout(instance, .{ .duration = .{
        .raw = .fromSeconds(5),
        .clock = .awake,
    } });
    try std.testing.expect(c.z_io_now(@intFromEnum(Io.Clock.awake)) > 0);
}
