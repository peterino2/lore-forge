//! StatusNotifierItem without a toolkit. Each item has a private bus identity so
//! disconnecting it removes it from watchers that offer no unregister method.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
const Bus = @import("Bus.zig");
const Portal = @import("Portal.zig");
const Menus = @import("KdeAppMenu.zig");
const Desktop = @import("Desktop.zig");
const watcher = "org.kde.StatusNotifierWatcher";
const watcher_path = "/StatusNotifierWatcher";
const iface = "org.kde.StatusNotifierItem";
const path = "/StatusNotifierItem";
const properties = "org.freedesktop.DBus.Properties";
const dbus = "org.freedesktop.DBus";

pub const Item = struct {
    next: ?*Item = null,
    handle: *n.uhdk_tray,
    menu: ?*Menus.Export = null,
    connection: ?*c.DBusConnection = null,
    hello: u32 = 0,
    registration: u32 = 0,
    registered: bool = false,
    deadline: u64 = 0,
};

pub const State = struct {
    items: ?*Item = null,
    owner: ?[:0]u8 = null,
    owner_query: u32 = 0,
    host_query: u32 = 0,
    host: bool = false,
};

fn backend() *native.Backend {
    return native.instance.?;
}
fn state() *State {
    return &backend().tray;
}
fn same(a: []const u8, b: []const u8) bool {
    return std.mem.eql(u8, a, b);
}
fn send(connection: *c.DBusConnection, message: *Bus.Message) !u32 {
    var serial: u32 = 0;
    if (c.z_dbus_connection_send.?(connection, message, &serial) == 0) return error.OutOfMemory;
    return serial;
}
fn report(item: *Item) void {
    const hidden = n.z_tray_desc(item.handle).*.hidden != 0;
    n.z_tray_state(item.handle, @intFromBool(item.registered and !hidden), if (hidden or item.registered) abi.OK else abi.UNAVAILABLE);
}
fn stop(item: *Item) void {
    if (item.menu) |menu| menu.connection = null;
    if (item.connection) |conn| {
        c.z_dbus_connection_close.?(conn);
        c.z_dbus_connection_unref.?(conn);
    }
    item.connection = null;
    item.hello = 0;
    item.registration = 0;
    item.registered = false;
    item.deadline = 0;
    report(item);
}
fn start(item: *Item) !void {
    if (!state().host or item.connection != null or n.z_tray_desc(item.handle).*.hidden != 0) {
        report(item);
        return;
    }
    const address = c.getenv("DBUS_SESSION_BUS_ADDRESS") orelse return;
    const conn = c.z_dbus_connection_open_private.?(address, null) orelse return;
    item.connection = conn;
    errdefer stop(item);
    c.z_dbus_connection_set_exit_on_disconnect.?(conn, 0);
    const hello = try Bus.method(dbus, "/org/freedesktop/DBus", dbus, "Hello");
    defer c.z_dbus_message_unref.?(hello);
    item.hello = try send(conn, hello);
    item.deadline = runtime.now(backend().app.io) + 5 * std.time.ns_per_s;
}

pub fn update(handle: *n.uhdk_tray, desc: *const n.uhdk_tray_desc) u32 {
    const existing = n.z_object_native(handle);
    const item: *Item = if (existing) |p| @ptrCast(@alignCast(p)) else backend().app.gpa.create(Item) catch return abi.OOM;
    const menu = if (desc.menu) |root| Menus.createTray(handle, runtime.fromObjectHandle(root)) catch {
        if (existing == null) backend().app.gpa.destroy(item);
        return abi.OOM;
    } else null;
    if (existing == null) {
        item.* = .{ .handle = handle, .next = state().items };
        state().items = item;
        n.z_object_set_native(handle, item);
    }
    if (item.menu) |old| Menus.destroy(old);
    item.menu = menu;
    if (menu) |m| m.connection = if (item.hello == 0) item.connection else null;
    if (desc.hidden != 0) {
        stop(item);
    } else {
        start(item) catch {};
        if (item.registered) changed(item) catch {
            stop(item);
        };
    }
    report(item);
    return abi.OK;
}

pub fn destroy(item: *Item) void {
    stop(item);
    if (item.menu) |menu| Menus.destroy(menu);
    var link = &state().items;
    while (link.* != item) link = &link.*.?.next;
    link.* = item.next;
    backend().app.gpa.destroy(item);
}

pub fn ready() !void {
    const query = try Bus.method(dbus, "/org/freedesktop/DBus", dbus, "GetNameOwner");
    defer c.z_dbus_message_unref.?(query);
    var args = Bus.append(query);
    try Bus.string(&args, watcher);
    state().owner_query = try Portal.send(query);
}

fn setOwner(owner: []const u8) !void {
    const copied = if (owner.len != 0) try backend().app.gpa.dupeSentinel(u8, owner, 0) else null;
    if (state().owner) |old| backend().app.gpa.free(old);
    state().owner = copied;
    state().host_query = 0;
    state().host = false;
    native.setCapability(n.UHDK_CAP_TRAY, false);
    var cursor = state().items;
    while (cursor) |item| : (cursor = item.next) stop(item);
    if (copied) |name| {
        const query = try Bus.method(name.ptr, watcher_path, properties, "Get");
        defer c.z_dbus_message_unref.?(query);
        var args = Bus.append(query);
        try Bus.string(&args, watcher);
        try Bus.string(&args, "IsStatusNotifierHostRegistered");
        state().host_query = try Portal.send(query);
    }
}

fn setHost(host: bool) void {
    state().host = host;
    native.setCapability(n.UHDK_CAP_TRAY, host);
    var cursor = state().items;
    while (cursor) |item| : (cursor = item.next) {
        if (host) start(item) catch {} else stop(item);
    }
}

pub fn process(message: *Bus.Message) !bool {
    const serial = c.z_dbus_message_get_reply_serial.?(message);
    const failed = c.z_dbus_message_get_type.?(message) == c.DBUS_MESSAGE_TYPE_ERROR;
    var args = Bus.parse(message);
    if (serial != 0 and serial == state().owner_query) {
        state().owner_query = 0;
        try setOwner(if (!failed) Bus.str(&args) orelse "" else "");
        return true;
    }
    if (serial != 0 and serial == state().host_query) {
        state().host_query = 0;
        if (!failed) {
            var value = Bus.variant(&args) orelse return true;
            if (Bus.kind(&value) == c.DBUS_TYPE_BOOLEAN) {
                var yes: c.dbus_bool_t = 0;
                c.z_dbus_message_iter_get_basic.?(&value, &yes);
                setHost(yes != 0);
            }
        }
        return true;
    }
    const sender = c.z_dbus_message_get_sender.?(message) orelse return false;
    if (same(std.mem.span(sender), dbus) and c.z_dbus_message_is_signal.?(message, dbus, "NameOwnerChanged") != 0 and c.z_dbus_message_has_signature.?(message, "sss") != 0 and same(Bus.str(&args).?, watcher)) {
        _ = Bus.next(&args);
        _ = Bus.next(&args);
        state().owner_query = 0; // Do not resurrect a superseded discovery reply.
        try setOwner(Bus.str(&args).?);
        return true;
    }
    if (state().owner) |owner| {
        if (same(std.mem.span(sender), owner)) {
            if (c.z_dbus_message_is_signal.?(message, watcher, "StatusNotifierHostRegistered") != 0) {
                state().host_query = 0;
                setHost(true);
                return true;
            }
            if (c.z_dbus_message_is_signal.?(message, watcher, "StatusNotifierHostUnregistered") != 0) {
                state().host_query = 0;
                setHost(false);
                return true;
            }
        }
    }
    return false;
}

pub fn disconnected() void {
    state().owner_query = 0;
    state().host_query = 0;
    setHost(false);
    if (state().owner) |owner| backend().app.gpa.free(owner);
    state().owner = null;
}

pub fn poll(fds: *std.ArrayList(c.struct_pollfd)) !void {
    var cursor = state().items;
    while (cursor) |item| : (cursor = item.next) {
        if (item.connection) |conn| {
            var fd: c_int = -1;
            if (c.z_dbus_connection_get_unix_fd.?(conn, &fd) != 0) try fds.append(backend().app.gpa, .{
                .fd = fd,
                .events = @as(c_short, c.POLLIN) | @as(c_short, if (c.z_dbus_connection_has_messages_to_send.?(conn) != 0) c.POLLOUT else 0),
                .revents = 0,
            });
        }
    }
}

pub fn tick() i32 {
    var pending = false;
    var cursor = state().items;
    while (cursor) |item| : (cursor = item.next) {
        const conn = item.connection orelse continue;
        if (c.z_dbus_connection_read_write.?(conn, 0) == 0) {
            stop(item);
            continue;
        }
        for (0..32) |_| {
            const message = c.z_dbus_connection_pop_message.?(conn) orelse break;
            defer c.z_dbus_message_unref.?(message);
            dispatch(item, message) catch {
                stop(item);
                break;
            };
            if (item.connection == null) break;
        } else pending = true;
        if (item.deadline != 0) {
            if (runtime.now(backend().app.io) >= item.deadline) stop(item) else pending = true;
        }
    }
    return if (pending) 10 else -1;
}

fn fail(item: *Item, message: *Bus.Message, name: [*:0]const u8) !void {
    if (c.z_dbus_message_get_no_reply.?(message) != 0) return;
    const reply = c.z_dbus_message_new_error.?(message, name, "Tray request could not be handled") orelse return error.OutOfMemory;
    defer c.z_dbus_message_unref.?(reply);
    _ = try send(item.connection.?, reply);
}

fn variant(out: *Bus.Iter, comptime signature: [:0]const u8, value: anytype) !void {
    var v = try Bus.open(out, c.DBUS_TYPE_VARIANT, signature);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &v);
    try Bus.basic(&v, signature[0], value);
    try Bus.close(out, &v);
}
fn textVariant(out: *Bus.Iter, text: n.uhdk_text) !void {
    // Tray snapshots own sentinel-terminated copies of public spans.
    try variant(out, "s", text.ptr);
}
fn pixmap(out: *Bus.Iter, icon: ?*const n.uhdk_image) !void {
    var list = try Bus.open(out, c.DBUS_TYPE_ARRAY, "(iiay)");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &list);
    if (icon) |i| {
        var tuple = try Bus.open(&list, c.DBUS_TYPE_STRUCT, null);
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&list, &tuple);
        try Bus.basic(&tuple, c.DBUS_TYPE_INT32, @as(i32, @intCast(i.width)));
        try Bus.basic(&tuple, c.DBUS_TYPE_INT32, @as(i32, @intCast(i.height)));
        var bytes = try Bus.open(&tuple, c.DBUS_TYPE_ARRAY, "y");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&tuple, &bytes);
        var offset: usize = 0;
        while (offset < i.pixels.len) : (offset += 4) {
            for ([_]usize{ 3, 0, 1, 2 }) |channel| try Bus.basic(&bytes, c.DBUS_TYPE_BYTE, i.pixels.ptr[offset + channel]);
        }
        try Bus.close(&tuple, &bytes);
        try Bus.close(&list, &tuple);
    }
    try Bus.close(out, &list);
}

const names = [_][:0]const u8{ "Category", "Id", "Title", "Status", "WindowId", "IconName", "IconPixmap", "OverlayIconName", "OverlayIconPixmap", "AttentionIconName", "AttentionIconPixmap", "AttentionMovieName", "IconThemePath", "ToolTip", "ItemIsMenu", "Menu" };
fn property(item: *Item, name: []const u8, out: *Bus.Iter) !bool {
    const d = n.z_tray_desc(item.handle);
    if (same(name, "Id")) {
        try textVariant(out, d.*.id);
    } else if (same(name, "Title")) {
        try textVariant(out, d.*.title);
    } else if (same(name, "Category")) {
        try variant(out, "s", @as([*:0]const u8, "ApplicationStatus"));
    } else if (same(name, "Status")) {
        try variant(out, "s", @as([*:0]const u8, if (d.*.hidden != 0) "Passive" else "Active"));
    } else if (same(name, "WindowId")) {
        try variant(out, "i", @as(i32, 0));
    } else if (same(name, "ItemIsMenu")) {
        try variant(out, "b", @as(u32, @intCast(d.*.menu_on_primary)));
    } else if (same(name, "Menu")) {
        try variant(out, "o", @as([*:0]const u8, if (item.menu) |menu| menu.path.ptr else "/NO_DBUSMENU"));
    } else if (same(name, "IconPixmap") or same(name, "OverlayIconPixmap") or same(name, "AttentionIconPixmap")) {
        var v = try Bus.open(out, c.DBUS_TYPE_VARIANT, "a(iiay)");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &v);
        try pixmap(&v, if (same(name, "IconPixmap")) &d.*.icon else null);
        try Bus.close(out, &v);
    } else if (same(name, "ToolTip")) {
        var v = try Bus.open(out, c.DBUS_TYPE_VARIANT, "(sa(iiay)ss)");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &v);
        var tuple = try Bus.open(&v, c.DBUS_TYPE_STRUCT, null);
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&v, &tuple);
        try Bus.string(&tuple, "");
        try pixmap(&tuple, null);
        try Bus.string(&tuple, if (d.*.tooltip.len != 0) d.*.tooltip.ptr else d.*.title.ptr);
        // Hosts may interpret the body as markup; plain text belongs in title.
        // Include tooltip as the title when provided and leave the markup body empty.
        try Bus.string(&tuple, "");
        try Bus.close(&v, &tuple);
        try Bus.close(out, &v);
    } else {
        for ([_][]const u8{ "IconName", "OverlayIconName", "AttentionIconName", "AttentionMovieName", "IconThemePath" }) |key| {
            if (same(name, key)) {
                try variant(out, "s", @as([*:0]const u8, ""));
                return true;
            }
        }
        return false;
    }
    return true;
}

fn changed(item: *Item) !void {
    for ([_][*:0]const u8{ "NewTitle", "NewIcon", "NewToolTip" }) |name| {
        const message = c.z_dbus_message_new_signal.?(path, iface, name) orelse return error.OutOfMemory;
        defer c.z_dbus_message_unref.?(message);
        _ = try send(item.connection.?, message);
    }
    const message = c.z_dbus_message_new_signal.?(path, properties, "PropertiesChanged") orelse return error.OutOfMemory;
    defer c.z_dbus_message_unref.?(message);
    var out = Bus.append(message);
    try Bus.string(&out, iface);
    var dict = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "{sv}");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&out, &dict);
    for ([_][:0]const u8{ "Menu", "ItemIsMenu" }) |name| {
        var pair = try Bus.open(&dict, c.DBUS_TYPE_DICT_ENTRY, null);
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&dict, &pair);
        try Bus.string(&pair, name.ptr);
        _ = try property(item, name, &pair);
        try Bus.close(&dict, &pair);
    }
    try Bus.close(&out, &dict);
    var invalidated = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "s");
    try Bus.close(&out, &invalidated);
    _ = try send(item.connection.?, message);
}

fn dispatch(item: *Item, message: *Bus.Message) !void {
    const serial = c.z_dbus_message_get_reply_serial.?(message);
    const failed = c.z_dbus_message_get_type.?(message) == c.DBUS_MESSAGE_TYPE_ERROR;
    var args = Bus.parse(message);
    if (serial != 0 and serial == item.hello) {
        item.hello = 0;
        if (failed or Bus.str(&args) == null) {
            stop(item);
            return;
        }
        if (item.menu) |menu| menu.connection = item.connection;
        const request = try Bus.method(state().owner.?.ptr, watcher_path, watcher, "RegisterStatusNotifierItem");
        defer c.z_dbus_message_unref.?(request);
        var out = Bus.append(request);
        try Bus.string(&out, @ptrCast(Bus.str(&args).?.ptr));
        item.registration = try send(item.connection.?, request);
        return;
    }
    if (serial != 0 and serial == item.registration) {
        item.registration = 0;
        item.deadline = 0;
        if (failed) stop(item) else {
            item.registered = true;
            report(item);
        }
        return;
    }
    if (c.z_dbus_message_get_type.?(message) != c.DBUS_MESSAGE_TYPE_METHOD_CALL) return;
    const raw_path = c.z_dbus_message_get_path.?(message) orelse return;
    if (item.menu) |menu| {
        if (same(std.mem.span(raw_path), menu.path)) return Menus.dispatch(menu, message);
    }
    if (!same(std.mem.span(raw_path), path)) return fail(item, message, "org.freedesktop.DBus.Error.UnknownObject");
    const raw_iface = c.z_dbus_message_get_interface.?(message) orelse return fail(item, message, "org.freedesktop.DBus.Error.UnknownInterface");
    const raw_member = c.z_dbus_message_get_member.?(message) orelse return;
    const interface = std.mem.span(raw_iface);
    const member = std.mem.span(raw_member);
    const reply = c.z_dbus_message_new_method_return.?(message) orelse return error.OutOfMemory;
    defer c.z_dbus_message_unref.?(reply);
    var out = Bus.append(reply);
    const invalid = "org.freedesktop.DBus.Error.InvalidArgs";
    if (same(interface, properties) and (same(member, "Get") or same(member, "GetAll"))) {
        const single = same(member, "Get");
        if (c.z_dbus_message_has_signature.?(message, if (single) "ss" else "s") == 0) return fail(item, message, invalid);
        if (!same(Bus.str(&args).?, iface)) return fail(item, message, "org.freedesktop.DBus.Error.UnknownInterface");
        if (single) {
            _ = Bus.next(&args);
            if (!try property(item, Bus.str(&args).?, &out)) return fail(item, message, "org.freedesktop.DBus.Error.UnknownProperty");
        } else {
            var dict = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "{sv}");
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&out, &dict);
            for (names) |name| {
                var pair = try Bus.open(&dict, c.DBUS_TYPE_DICT_ENTRY, null);
                errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&dict, &pair);
                try Bus.string(&pair, name.ptr);
                _ = try property(item, name, &pair);
                try Bus.close(&dict, &pair);
            }
            try Bus.close(&out, &dict);
        }
    } else if (same(interface, "org.freedesktop.DBus.Introspectable") and same(member, "Introspect")) {
        if (c.z_dbus_message_has_signature.?(message, "") == 0) return fail(item, message, invalid);
        try Bus.string(&out, @embedFile("tray.xml"));
    } else if (same(interface, "org.freedesktop.DBus.Peer") and same(member, "Ping")) {
        if (c.z_dbus_message_has_signature.?(message, "") == 0) return fail(item, message, invalid);
    } else if (same(interface, iface) and (same(member, "Activate") or same(member, "SecondaryActivate"))) {
        if (c.z_dbus_message_has_signature.?(message, "ii") == 0) return fail(item, message, invalid);
        n.z_tray_activate(item.handle, if (same(member, "Activate")) n.UHDK_TRAY_ACTIVATE_PRIMARY else n.UHDK_TRAY_ACTIVATE_SECONDARY);
    } else if (same(interface, iface) and same(member, "ContextMenu")) {
        if (c.z_dbus_message_has_signature.?(message, "ii") == 0) return fail(item, message, invalid);
        return fail(item, message, "org.freedesktop.DBus.Error.NotSupported"); // Host renders Menu.
    } else if (same(interface, iface) and same(member, "ProvideXdgActivationToken")) {
        if (c.z_dbus_message_has_signature.?(message, "s") == 0) return fail(item, message, invalid);
        const token = Bus.str(&args).?;
        if (token.len > 4096) return fail(item, message, invalid);
        try Desktop.trayToken(token);
    } else if (same(interface, iface) and same(member, "Scroll")) {
        if (c.z_dbus_message_has_signature.?(message, "is") == 0) return fail(item, message, invalid);
    } else return fail(item, message, "org.freedesktop.DBus.Error.UnknownMethod");
    if (c.z_dbus_message_get_no_reply.?(message) == 0) _ = try send(item.connection.?, reply);
}
