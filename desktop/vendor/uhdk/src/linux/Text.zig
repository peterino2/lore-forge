//! IME batches are applied at done, using the snapshot associated with its
//! commit serial. Forwarded wl_keyboard keys use local XKB composition.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const abi = @import("../abi.zig");
const native = @import("native.zig");
const Input = @import("Input.zig");
const Keyboard = @import("Keyboard.zig");

const Sent = struct {
    next: ?*Sent = null,
    serial: u32,
    revision: u64,
    bytes: [:0]u8,
    offset: usize,
    start: usize,
    len: usize,
};

pub const State = struct {
    enabled: bool = false,
    composing: bool = false,
    ime_composing: bool = false,
    snapshot: n.uhdk_text_state = std.mem.zeroes(n.uhdk_text_state),
    surrounding: []u8 = &.{},
    last_edit: u64 = 0,
    sent: ?*Sent = null,
    sent_count: usize = 0,
    dirty: bool = true,
    pending_preedit: ?[]u8 = null,
    pending_commit: ?[]u8 = null,
    cursor_begin: i32 = 0,
    cursor_end: i32 = 0,
    before: u32 = 0,
    after: u32 = 0,
};

pub fn listen(input: ?*c.struct_zwp_text_input_v3) void {
    _ = c.zwp_text_input_v3_add_listener(input, &listener, null);
}

fn commit() u32 {
    const s = Input.state();
    s.text_serial +%= 1;
    c.zwp_text_input_v3_commit(s.text_input);
    return s.text_serial;
}

fn enter(_: ?*anyopaque, _: ?*c.struct_zwp_text_input_v3, surface: ?*c.struct_wl_surface) callconv(.c) void {
    const s = Input.state();
    s.text_focus = Input.find(surface);
    if (s.text_focus) |w| if (w.text.enabled) {
        c.zwp_text_input_v3_enable(s.text_input);
        _ = publish(w);
    };
}

fn leave(_: ?*anyopaque, _: ?*c.struct_zwp_text_input_v3, _: ?*c.struct_wl_surface) callconv(.c) void {
    if (Input.state().text_focus) |w| {
        end(w);
        clearPending(w);
        clearSent(w);
    }

    Input.state().text_focus = null;
}

fn own(w: *native.Window, destination: *?[]u8, text: [*c]const u8) void {
    if (destination.*) |old| w.owner.gpa.free(old);

    const bytes = if (text == null) "" else std.mem.span(text);
    destination.* = w.owner.gpa.dupe(u8, bytes) catch null;
}

fn preedit(_: ?*anyopaque, _: ?*c.struct_zwp_text_input_v3, text: [*c]const u8, first: i32, last: i32) callconv(.c) void {
    const w = Input.state().text_focus orelse return;
    own(w, &w.text.pending_preedit, text);
    w.text.cursor_begin = first;
    w.text.cursor_end = last;
}

fn committed(_: ?*anyopaque, _: ?*c.struct_zwp_text_input_v3, text: [*c]const u8) callconv(.c) void {
    const w = Input.state().text_focus orelse return;
    own(w, &w.text.pending_commit, text);
}

fn deleted(_: ?*anyopaque, _: ?*c.struct_zwp_text_input_v3, before: u32, after: u32) callconv(.c) void {
    const w = Input.state().text_focus orelse return;
    w.text.before = before;
    w.text.after = after;
}

fn done(_: ?*anyopaque, _: ?*c.struct_zwp_text_input_v3, serial: u32) callconv(.c) void {
    Input.flushKey();

    const w = Input.state().text_focus orelse return;
    const t = &w.text;
    defer clearPending(w);
    if (!t.enabled) return;

    var sent = t.sent;
    while (sent) |value| {
        if (value.serial == serial) break;

        sent = value.next;
    }

    // A cleared serial belongs to a cancelled/disabled input session.
    const basis = sent orelse return;
    if (t.pending_commit) |bytes| if (!std.unicode.utf8ValidateSlice(bytes)) return;
    if (t.pending_commit != null or t.before != 0 or t.after != 0) {
        var event = std.mem.zeroes(n.z_event);
        event.type = n.UHDK_EVENT_TEXT_COMMIT;
        event.input_id = Input.id();
        event.data.text.text = abi.textSpan(t.pending_commit orelse "");
        event.data.text.revision = basis.revision;
        if (t.before != 0 or t.after != 0) {
            if (t.before > basis.start or t.after > basis.bytes.len - basis.start - basis.len) return;

            const start = basis.start - t.before;
            const length = t.before + basis.len + t.after;
            if (!abi.boundary(basis.bytes, start) or !abi.boundary(basis.bytes, start + length)) return;
            event.data.text.has_replacement = 1;
            event.data.text.replacement_start = basis.offset + start;
            event.data.text.replacement_len = length;
        }

        t.last_edit = event.input_id;
        Input.send(w, &event);
        end(w);
    }

    if (t.pending_preedit) |bytes| {
        if (bytes.len == 0) end(w);
        if (bytes.len != 0 and std.unicode.utf8ValidateSlice(bytes)) {
            var event = std.mem.zeroes(n.z_event);
            event.type = n.UHDK_EVENT_TEXT_PREEDIT;
            event.input_id = Input.id();
            event.data.text.text = abi.textSpan(bytes);
            event.data.text.revision = basis.revision;

            const lo: usize = @intCast(@max(0, @min(t.cursor_begin, t.cursor_end)));
            const hi: usize = @intCast(@max(0, @max(t.cursor_begin, t.cursor_end)));
            if (lo <= hi and hi <= bytes.len and abi.boundary(bytes, lo) and abi.boundary(bytes, hi)) {
                event.data.text.selection_start = lo;
                event.data.text.selection_len = hi - lo;
            }

            t.composing = true;
            t.ime_composing = true;
            t.last_edit = event.input_id;
            Input.send(w, &event);
        }
    }

    // Keep the acknowledged basis: more than one done can share its serial.
    while (t.sent != basis) {
        const old = t.sent.?;
        t.sent = old.next;
        w.owner.gpa.free(old.bytes);
        w.owner.gpa.destroy(old);
        t.sent_count -= 1;
    }

    // Never send pending state in response to an older serial. A later matching
    // done or an acknowledged application basis will release the throttle.
    if (serial == Input.state().text_serial and t.dirty and t.snapshot.acknowledged_input_id >= t.last_edit) _ = publish(w);
}

const listener: c.struct_zwp_text_input_v3_listener = .{ .enter = enter, .leave = leave, .preedit_string = preedit, .commit_string = committed, .delete_surrounding_text = deleted, .done = done };

pub fn crop(bytes: []const u8, start: usize, length: usize) ?struct {
    start: usize,
    end: usize,
} {
    if (length > 4000 or std.mem.findScalar(u8, bytes, 0) != null) return null;

    var lo = start -| ((4000 - length) / 2);
    while (lo < start and !abi.boundary(bytes, lo)) lo += 1;

    var hi = @min(bytes.len, lo + 4000);
    while (hi > start + length and !abi.boundary(bytes, hi)) hi -= 1;
    if (hi < start + length) return null;
    return .{ .start = lo, .end = hi };
}

fn publish(w: *native.Window) u32 {
    const s = Input.state();
    const t = &w.text;
    if (s.text_input == null or s.text_focus != w or !t.enabled) return abi.OK;
    if (t.snapshot.acknowledged_input_id < t.last_edit) {
        t.dirty = true;
        return abi.OK;
    }

    // Bound unacknowledged snapshots without discarding snapshots a late IME
    // batch may still refer to. Keep the newest application state for later.
    if (t.sent_count >= 32) {
        t.dirty = true;
        return abi.OK;
    }

    const range = crop(t.surrounding, @intCast(t.snapshot.selection_start), @intCast(t.snapshot.selection_len));
    const sent = w.owner.gpa.create(Sent) catch return abi.OOM;
    const bytes = w.owner.gpa.dupeSentinel(u8, if (range) |r| t.surrounding[r.start..r.end] else "", 0) catch {
        w.owner.gpa.destroy(sent);
        return abi.OOM;
    };

    sent.* = .{ .serial = s.text_serial +% 1, .revision = t.snapshot.revision, .bytes = bytes, .offset = if (range) |r| r.start else 0, .start = if (range) |r| @intCast(t.snapshot.selection_start - r.start) else 0, .len = if (range != null) @intCast(t.snapshot.selection_len) else 0 };
    c.zwp_text_input_v3_set_surrounding_text(s.text_input, bytes, @intCast(sent.start + sent.len), @intCast(sent.start));

    const caret = t.snapshot.caret;
    c.zwp_text_input_v3_set_cursor_rectangle(s.text_input, @intFromFloat(std.math.clamp(caret.x, -1000000, 1000000)), @intFromFloat(std.math.clamp(caret.y, -1000000, 1000000)), @intFromFloat(@min(caret.width, 1000000)), @intFromFloat(@min(caret.height, 1000000)));
    c.zwp_text_input_v3_set_content_type(s.text_input, c.ZWP_TEXT_INPUT_V3_CONTENT_HINT_MULTILINE, c.ZWP_TEXT_INPUT_V3_CONTENT_PURPOSE_NORMAL);
    c.zwp_text_input_v3_set_text_change_cause(s.text_input, if (t.snapshot.acknowledged_input_id == t.last_edit) c.ZWP_TEXT_INPUT_V3_CHANGE_CAUSE_INPUT_METHOD else c.ZWP_TEXT_INPUT_V3_CHANGE_CAUSE_OTHER);
    _ = commit();

    var link = &t.sent;
    while (link.*) |item| link = &item.next;
    link.* = sent;
    t.sent_count += 1;
    t.dirty = false;
    return abi.OK;
}

pub fn snapshot(w: *native.Window, value: n.uhdk_text_state) u32 {
    const t = &w.text;
    if (value.acknowledged_input_id < t.last_edit) return abi.OK;

    const bytes = abi.textBytes(value.surrounding_text);
    const same = t.snapshot.revision == value.revision and t.snapshot.selection_start == value.selection_start and t.snapshot.selection_len == value.selection_len and
        std.meta.eql(t.snapshot.caret, value.caret) and std.mem.eql(u8, t.surrounding, bytes);
    const copy = w.owner.gpa.dupe(u8, bytes) catch return abi.OOM;
    w.owner.gpa.free(t.surrounding);
    t.surrounding = copy;
    t.snapshot = value;
    t.snapshot.surrounding_text = abi.textSpan(copy);
    if (same and !t.dirty) return abi.OK;

    t.dirty = true;
    return publish(w);
}

pub fn enable(w: *native.Window, enabled: bool) u32 {
    const t = &w.text;
    if (enabled and Input.state().context == null) return n.UHDK_STATUS_UNSUPPORTED;
    if (t.enabled == enabled) return abi.OK;

    end(w);
    clearPending(w);
    clearSent(w);
    if (Input.state().compose != null) c.z_xkb_compose_state_reset.?(Input.state().compose);
    t.enabled = enabled;

    const s = Input.state();
    if (s.text_input != null and s.text_focus == w) {
        if (enabled) {
            c.zwp_text_input_v3_enable(s.text_input);
            return publish(w);
        }

        c.zwp_text_input_v3_disable(s.text_input);
        _ = commit();
    }

    return abi.OK;
}

fn end(w: *native.Window) void {
    if (w.text.composing) endAt(w, Input.id());
}

fn endAt(w: *native.Window, input_id: u64) void {
    const t = &w.text;
    if (!t.composing) return;

    var e = std.mem.zeroes(n.z_event);
    e.type = n.UHDK_EVENT_TEXT_COMPOSITION_END;
    e.input_id = input_id;
    t.last_edit = input_id;
    Input.send(w, &e);
    t.composing = false;
    t.ime_composing = false;
}

fn clearPending(w: *native.Window) void {
    const t = &w.text;
    if (t.pending_preedit) |p| w.owner.gpa.free(p);
    if (t.pending_commit) |p| w.owner.gpa.free(p);
    t.pending_preedit = null;
    t.pending_commit = null;
    t.before = 0;
    t.after = 0;
}

fn clearSent(w: *native.Window) void {
    while (w.text.sent) |item| {
        w.text.sent = item.next;
        w.owner.gpa.free(item.bytes);
        w.owner.gpa.destroy(item);
    }

    w.text.sent_count = 0;
    w.text.dirty = true;
}

pub fn cancel(w: *native.Window) void {
    end(w);
    clearPending(w);
    clearSent(w);

    const s = Input.state();
    if (s.compose != null) c.z_xkb_compose_state_reset.?(s.compose);
    if (s.text_input != null and s.text_focus == w and w.text.enabled) {
        c.zwp_text_input_v3_disable(s.text_input);
        _ = commit();
        c.zwp_text_input_v3_enable(s.text_input);
        _ = publish(w);
    }
}

pub fn forget(w: *native.Window) void {
    if (Input.state().text_focus == w) {
        _ = enable(w, false);
        Input.state().text_focus = null;
    }

    end(w);
    clearPending(w);
    clearSent(w);
}

pub fn deinit(w: *native.Window) void {
    forget(w);
    w.owner.gpa.free(w.text.surrounding);
}

pub fn editCommand(w: *native.Window, command: u32, modifiers: u32, input_id: u64) void {
    if (w.text.ime_composing) return;

    // A mutation or movement makes old surrounding-text ranges unsafe. Copy
    // leaves the document/selection untouched, so delayed IME batches may retain
    // their previously published basis. New state is published only on app ack.
    if (command != n.UHDK_EDIT_COPY and command != n.UHDK_EDIT_CANCEL) {
        clearPending(w);
        clearSent(w);
    }

    var event = std.mem.zeroes(n.z_event);
    event.type = n.UHDK_EVENT_EDIT_COMMAND;
    event.input_id = input_id;
    event.data.edit = .{ .command = command, .extend_selection = @intCast(n.z_edit_extends_selection(command, modifiers)) };
    w.text.last_edit = input_id;
    Input.send(w, &event);
}

pub fn key(w: *native.Window, sym: u32, logical: u32, input_id: u64, modifiers: u32, plain: []const u8) void {
    const s = Input.state();
    const t = &w.text;
    if (s.state == null) return;
    if (t.ime_composing) {
        if (Keyboard.edit(logical, modifiers) == n.UHDK_EDIT_CANCEL) cancel(w);
        return;
    }

    const edit = Keyboard.edit(logical, modifiers);
    if (edit != 0) {
        // Escape cancels an XKB compose sequence before becoming an app action.
        if (edit == n.UHDK_EDIT_CANCEL and t.composing) {
            if (s.compose != null) c.z_xkb_compose_state_reset.?(s.compose);
            endAt(w, input_id);
            return;
        }

        if (s.compose != null) c.z_xkb_compose_state_reset.?(s.compose);
        endAt(w, input_id);
        editCommand(w, edit, modifiers, input_id);
        return;
    }

    if (modifiers & (n.UHDK_MOD_CONTROL | n.UHDK_MOD_ALT | n.UHDK_MOD_SUPER) != 0) return;
    var buffer: [256]u8 = undefined;
    var length: c_int = @intCast(plain.len);
    @memcpy(buffer[0..plain.len], plain);
    if (s.compose != null) {
        _ = c.z_xkb_compose_state_feed.?(s.compose, sym);
        switch (c.z_xkb_compose_state_get_status.?(s.compose)) {
            c.XKB_COMPOSE_COMPOSING => {
                t.composing = true;
                return;
            },
            c.XKB_COMPOSE_CANCELLED => {
                c.z_xkb_compose_state_reset.?(s.compose);
                endAt(w, input_id);
                return;
            },
            c.XKB_COMPOSE_COMPOSED => {
                length = c.z_xkb_compose_state_get_utf8.?(s.compose, &buffer, buffer.len);
                c.z_xkb_compose_state_reset.?(s.compose);
                endAt(w, input_id);
            },
            else => {},
        }
    }

    if (length <= 0 or length >= buffer.len or buffer[0] < 32 or buffer[0] == 127) return;
    var e = std.mem.zeroes(n.z_event);
    e.type = n.UHDK_EVENT_TEXT_COMMIT;
    e.input_id = input_id;
    e.data.text.text = abi.textSpan(buffer[0..@intCast(length)]);
    e.data.text.revision = t.snapshot.revision;
    t.last_edit = input_id;
    Input.send(w, &e);
}

test "surrounding crop preserves UTF-8 and complete selections" {
    var bytes: [8000]u8 = undefined;
    for (0..4000) |i| {
        bytes[i * 2] = 0xc3;
        bytes[i * 2 + 1] = 0xa9;
    }

    const range = crop(&bytes, 3998, 4).?;
    try std.testing.expect(range.start % 2 == 0 and range.end % 2 == 0 and range.end - range.start <= 4000);
    try std.testing.expect(range.start <= 3998 and range.end >= 4002);
    try std.testing.expect(crop(&bytes, 0, 4002) == null);
}
