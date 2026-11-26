//! Shared identities for multi-event input interactions; called under the app lock.
const std = @import("std");
const c = @import("native");
const Cycles = @This();
pointer: u64 = 0,
scroll: u64 = 0,
composition: u64 = 0,
composition_committed: bool = false,
buttons: u32 = 0,
captured: bool = false,

pub const Ended = struct {
    ids: [3]u64 = @splat(0),
    reasons: [3]c.uhdk_cycle_end_reason = @splat(c.UHDK_CYCLE_COMPLETED),
    len: usize = 0,
    fn take(self: *Ended, id: *u64, reason: c.uhdk_cycle_end_reason) void {
        if (id.* == 0) return;
        self.ids[self.len] = id.*;
        self.reasons[self.len] = reason;
        self.len += 1;
        id.* = 0;
    }
};

fn begin(id: *u64, next: *u64) !void {
    if (id.* != 0) return;
    if (next.* == std.math.maxInt(u64)) return error.Exhausted;

    id.* = next.*;
    next.* += 1;
}

pub fn endAll(self: *Cycles, reason: c.uhdk_cycle_end_reason) Ended {
    var ended: Ended = .{};
    ended.take(&self.pointer, reason);
    ended.take(&self.scroll, reason);
    ended.take(&self.composition, reason);
    self.buttons = 0;
    self.captured = false;
    self.composition_committed = false;
    return ended;
}

pub fn apply(self: *Cycles, next: *u64, event: *c.z_event) !Ended {
    var ended: Ended = .{};
    event.cycle_id = 0;
    switch (event.type) {
        c.UHDK_EVENT_POINTER_BUTTON => {
            const p = event.data.pointer;
            if (p.button == 0 or p.button >= 32) return ended;

            const bit = @as(u32, 1) << @as(u5, @intCast(p.button));
            if (p.pressed != 0) {
                try begin(&self.pointer, next);
                self.buttons |= bit;
            } else self.buttons &= ~bit;
            event.cycle_id = self.pointer;
            if (self.buttons == 0 and !self.captured) ended.take(&self.pointer, c.UHDK_CYCLE_COMPLETED);
        },
        c.UHDK_EVENT_POINTER_ENTER, c.UHDK_EVENT_POINTER_LEAVE, c.UHDK_EVENT_POINTER_MOVE => event.cycle_id = self.pointer,
        c.UHDK_EVENT_POINTER_MODE_CHANGED => {
            self.captured = event.data.pointer_mode != c.UHDK_POINTER_NORMAL;
            if (self.captured) try begin(&self.pointer, next);
            event.cycle_id = self.pointer;
            if (!self.captured) {
                self.buttons = 0;
                ended.take(&self.pointer, event.cycle_end_reason);
            }
        },
        c.UHDK_EVENT_SCROLL => {
            const phase = event.data.scroll.phase;
            if (phase != c.UHDK_SCROLL_DISCRETE) {
                // A new native BEGIN retires an interrupted previous gesture.
                if (phase == c.UHDK_SCROLL_BEGIN) ended.take(&self.scroll, c.UHDK_CYCLE_SUPERSEDED);
                if (phase == c.UHDK_SCROLL_BEGIN or phase == c.UHDK_SCROLL_UPDATE) try begin(&self.scroll, next);
                event.cycle_id = self.scroll;
                if (phase == c.UHDK_SCROLL_END or phase == c.UHDK_SCROLL_CANCEL)
                    ended.take(&self.scroll, if (phase == c.UHDK_SCROLL_CANCEL) c.UHDK_CYCLE_CANCELLED else c.UHDK_CYCLE_COMPLETED);
            }
        },
        c.UHDK_EVENT_TEXT_PREEDIT => {
            if (self.composition == 0) self.composition_committed = false;
            try begin(&self.composition, next);
            event.cycle_id = self.composition;
        },
        c.UHDK_EVENT_TEXT_COMMIT => {
            event.cycle_id = self.composition;
            if (self.composition != 0) self.composition_committed = true;
        },
        c.UHDK_EVENT_TEXT_COMPOSITION_END => {
            event.cycle_id = self.composition;
            ended.take(&self.composition, if (self.composition_committed) c.UHDK_CYCLE_COMPLETED else c.UHDK_CYCLE_CANCELLED);
            self.composition_committed = false;
        },
        c.UHDK_EVENT_WINDOW_METRICS => {
            if (event.data.metrics.visible == 0) return self.endAll(c.UHDK_CYCLE_HIDDEN);
            if (event.data.metrics.focused == 0) return self.endAll(c.UHDK_CYCLE_FOCUS_LOST);
        },
        else => {},
    }

    return ended;
}

test "drag and capture share a cycle and late releases cannot revive it" {
    var state: Cycles = .{};
    var next: u64 = 1;
    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_POINTER_BUTTON;
    event.data.pointer.button = c.UHDK_BUTTON_PRIMARY;
    event.data.pointer.pressed = 1;
    _ = try state.apply(&next, &event);

    const drag = event.cycle_id;
    try std.testing.expect(drag != 0);
    event.type = c.UHDK_EVENT_POINTER_MODE_CHANGED;
    event.data.pointer_mode = c.UHDK_POINTER_CAPTURE;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(drag, event.cycle_id);
    event.type = c.UHDK_EVENT_POINTER_MOVE;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(drag, event.cycle_id);
    event.type = c.UHDK_EVENT_POINTER_BUTTON;
    event.data.pointer = std.mem.zeroes(c.uhdk_pointer_event);
    event.data.pointer.button = c.UHDK_BUTTON_PRIMARY;
    try std.testing.expectEqual(@as(usize, 0), (try state.apply(&next, &event)).len);
    event.type = c.UHDK_EVENT_POINTER_MODE_CHANGED;
    event.data.pointer_mode = c.UHDK_POINTER_NORMAL;

    const ended = try state.apply(&next, &event);
    try std.testing.expectEqual(@as(usize, 1), ended.len);
    try std.testing.expectEqual(drag, ended.ids[0]);
    event.type = c.UHDK_EVENT_POINTER_MOVE;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(@as(u64, 0), event.cycle_id);
    event.type = c.UHDK_EVENT_POINTER_BUTTON;
    event.data.pointer = std.mem.zeroes(c.uhdk_pointer_event);
    event.data.pointer.button = c.UHDK_BUTTON_PRIMARY;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(@as(u64, 0), event.cycle_id);
    event.data.pointer.pressed = 1;
    _ = try state.apply(&next, &event);
    try std.testing.expect(event.cycle_id != drag);
}

test "independent windows and kinds get distinct cycles and focus loss ends all" {
    var state: Cycles = .{};
    var other: Cycles = .{};
    var next: u64 = 1;
    var event = std.mem.zeroes(c.z_event);
    event.type = c.UHDK_EVENT_POINTER_BUTTON;
    event.data.pointer.button = c.UHDK_BUTTON_PRIMARY;
    event.data.pointer.pressed = 1;
    _ = try state.apply(&next, &event);

    const pointer = event.cycle_id;
    _ = try other.apply(&next, &event);
    try std.testing.expect(event.cycle_id != pointer);
    event.type = c.UHDK_EVENT_SCROLL;
    event.data.scroll.phase = c.UHDK_SCROLL_BEGIN;
    _ = try state.apply(&next, &event);

    const scroll = event.cycle_id;
    event.data.scroll.phase = c.UHDK_SCROLL_UPDATE;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(scroll, event.cycle_id);
    event.type = c.UHDK_EVENT_TEXT_PREEDIT;
    _ = try state.apply(&next, &event);

    const composition = event.cycle_id;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(composition, event.cycle_id);
    event.type = c.UHDK_EVENT_TEXT_COMMIT;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(composition, event.cycle_id);
    try std.testing.expect(pointer != scroll and scroll != composition);
    event.type = c.UHDK_EVENT_WINDOW_METRICS;
    event.data.metrics = std.mem.zeroes(c.uhdk_window_metrics);

    const ended = try state.apply(&next, &event);
    try std.testing.expectEqual(@as(usize, 3), ended.len);
    try std.testing.expectEqualSlices(u64, &.{ pointer, scroll, composition }, &ended.ids);
    try std.testing.expectEqual(@as(usize, 0), (try state.apply(&next, &event)).len);
    event.type = c.UHDK_EVENT_SCROLL;
    event.data.scroll.phase = c.UHDK_SCROLL_DISCRETE;
    _ = try state.apply(&next, &event);
    try std.testing.expectEqual(@as(u64, 0), event.cycle_id);
}
