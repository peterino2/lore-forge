//! Small typed D-Bus message builder/parser. No GLib, process spawning, or
//! synchronous method calls. libdbus owns message storage and the transport.

const std = @import("std");
const c = @import("linux_c");
pub const Error = error{OutOfMemory};
pub const Iter = c.DBusMessageIter;
pub const Message = c.DBusMessage;
pub fn method(destination: [*:0]const u8, path: [*:0]const u8, interface: [*:0]const u8, member: [*:0]const u8) Error!*Message {
    return c.z_dbus_message_new_method_call.?(destination, path, interface, member) orelse error.OutOfMemory;
}

pub fn append(message: *Message) Iter {
    var i: Iter = undefined;
    c.z_dbus_message_iter_init_append.?(message, &i);
    return i;
}

pub fn parse(message: *Message) Iter {
    var i: Iter = std.mem.zeroes(Iter);
    _ = c.z_dbus_message_iter_init.?(message, &i);
    return i;
}

pub fn basic(i: *Iter, type_: c_int, value: anytype) Error!void {
    var v = value;
    if (c.z_dbus_message_iter_append_basic.?(i, type_, @ptrCast(&v)) == 0) return error.OutOfMemory;
}

pub fn string(i: *Iter, value: [*:0]const u8) Error!void {
    try basic(i, c.DBUS_TYPE_STRING, value);
}

pub fn open(i: *Iter, type_: c_int, signature: ?[*:0]const u8) Error!Iter {
    var nested: Iter = std.mem.zeroes(Iter);
    if (c.z_dbus_message_iter_open_container.?(i, type_, signature, &nested) == 0) return error.OutOfMemory;
    return nested;
}

pub fn close(i: *Iter, nested: *Iter) Error!void {
    if (c.z_dbus_message_iter_close_container.?(i, nested) == 0) return error.OutOfMemory;
}

pub fn option(i: *Iter, key: [*:0]const u8, comptime signature: [:0]const u8, value: anytype) Error!void {
    var pair = try open(i, c.DBUS_TYPE_DICT_ENTRY, null);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(i, &pair);
    try string(&pair, key);

    var payload = try open(&pair, c.DBUS_TYPE_VARIANT, signature);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&pair, &payload);
    try basic(&payload, signature[0], value);
    try close(&pair, &payload);
    try close(i, &pair);
}

pub fn kind(i: *Iter) c_int {
    return c.z_dbus_message_iter_get_arg_type.?(i);
}

pub fn next(i: *Iter) bool {
    return c.z_dbus_message_iter_next.?(i) != 0;
}

pub fn child(i: *Iter) Iter {
    var result: Iter = std.mem.zeroes(Iter);
    c.z_dbus_message_iter_recurse.?(i, &result);
    return result;
}

pub fn str(i: *Iter) ?[]const u8 {
    if (kind(i) != c.DBUS_TYPE_STRING and kind(i) != c.DBUS_TYPE_OBJECT_PATH) return null;

    var value: [*c]const u8 = null;
    c.z_dbus_message_iter_get_basic.?(i, @ptrCast(&value));
    return if (value == null) null else std.mem.span(value);
}

pub fn uint(i: *Iter) ?u32 {
    if (kind(i) != c.DBUS_TYPE_UINT32) return null;

    var value: u32 = 0;
    c.z_dbus_message_iter_get_basic.?(i, @ptrCast(&value));
    return value;
}

pub fn variant(i: *Iter) ?Iter {
    return if (kind(i) == c.DBUS_TYPE_VARIANT) child(i) else null;
}

pub fn entry(i: *Iter, key: []const u8) ?Iter {
    if (kind(i) != c.DBUS_TYPE_ARRAY) return null;

    var entries = child(i);
    while (kind(&entries) == c.DBUS_TYPE_DICT_ENTRY) {
        var pair = child(&entries);
        const name = str(&pair) orelse return null;
        if (!next(&pair)) return null;
        if (std.mem.eql(u8, name, key)) return pair;
        if (!next(&entries)) break;
    }

    return null;
}

comptime {
    std.debug.assert(@sizeOf(c.dbus_uint32_t) == 4);
    std.debug.assert(@sizeOf(c.dbus_uint64_t) == 8);
    std.debug.assert(@sizeOf(Iter) == if (@sizeOf(usize) == 8) 72 else 56);
}

pub fn int(i: *Iter) ?i32 {
    if (kind(i) != c.DBUS_TYPE_INT32) return null;

    var value: i32 = 0;
    c.z_dbus_message_iter_get_basic.?(i, @ptrCast(&value));
    return value;
}
