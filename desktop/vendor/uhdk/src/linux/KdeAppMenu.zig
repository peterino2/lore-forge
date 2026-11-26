//! Optional Plasma appmenu adapter. The session bus transport is shared with
//! portals; no toolkit, registrar, X11 window ID, or consumer process is required.
//! All exports and menu references are owned by the native thread.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const runtime = @import("../runtime.zig");
const Resource = @import("../Resource.zig");
const abi = @import("../abi.zig");
const Bus = @import("Bus.zig");
const Portal = @import("Portal.zig");
const Menu = @import("Menu.zig");
const Input = @import("Input.zig");
const iface = "com.canonical.dbusmenu";
const prefix = "/org/uhdk/menu/";
const properties = [_][:0]const u8{ "type", "label", "enabled", "visible", "children-display", "toggle-type", "toggle-state", "shortcut" };
const Node = struct {
    item: ?*const n.uhdk_menu_item = null,
    parent: usize = 0,
    first: usize = 0,
    next: usize = 0,
    label: [:0]const u8 = "",
    flags: u32 = 0,
};

pub const Export = struct {
    next: ?*Export = null, // Temporary transaction list, never an object registry.
    window: ?*native.Window,
    tray: ?*n.uhdk_tray = null,
    registry_next: ?*Export = null,
    connection: ?*c.DBusConnection = null,
    root: *Resource,
    arena: std.heap.ArenaAllocator,
    nodes: std.ArrayList(Node) = .empty,
    path: [:0]const u8,
    proxy: ?*c.struct_org_kde_kwin_appmenu = null,
};

pub const State = struct {
    manager: ?*c.struct_org_kde_kwin_appmenu_manager = null,
    global_name: u32 = 0,
    sequence: u64 = 0,
    app_menu: ?*Resource = null,
    exports: ?*Export = null,
};

fn backend() *native.Backend {
    return native.instance.?;
}

fn menuState() *State {
    return &backend().menus;
}

fn same(a: []const u8, z: []const u8) bool {
    return std.mem.eql(u8, a, z);
}

pub fn global(registry: ?*c.struct_wl_registry, name: u32, interface: []const u8, version: u32) void {
    if (!same(interface, "org_kde_kwin_appmenu_manager") or menuState().manager != null) return;
    menuState().manager = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_org_kde_kwin_appmenu_manager_interface, @min(version, 2)));
    menuState().global_name = name;
    ready();
}

pub fn remove(name: u32) void {
    if (name != menuState().global_name) return;
    disconnected();
    destroyManager();
}

fn destroyManager() void {
    if (menuState().manager) |manager| {
        if (c.org_kde_kwin_appmenu_manager_get_version(manager) >= 2) c.org_kde_kwin_appmenu_manager_release(manager) else c.org_kde_kwin_appmenu_manager_destroy(manager);
    }

    menuState().manager = null;
    menuState().global_name = 0;
}

pub fn ready() void {
    native.setCapability(n.UHDK_CAP_APP_MENU, menuState().manager != null and backend().portal.ready);

    var cursor = backend().windows;
    while (cursor) |w| : (cursor = w.next) if (w.menu_export) |e| associate(e);
}

fn associate(e: *Export) void {
    const window = e.window orelse return;
    if (e.proxy != null or menuState().manager == null or !backend().portal.ready) return;

    // The export is already reachable by process() before advertising it.
    e.proxy = c.org_kde_kwin_appmenu_manager_create(menuState().manager, window.surface) orelse return;
    c.org_kde_kwin_appmenu_set_address(e.proxy, backend().portal.unique.?.ptr, e.path.ptr);
}

pub fn disconnected() void {
    native.setCapability(n.UHDK_CAP_APP_MENU, false);

    var cursor = backend().windows;
    while (cursor) |w| : (cursor = w.next) if (w.menu_export) |e| unassociate(e);
}

fn unassociate(e: *Export) void {
    if (e.proxy != null) c.org_kde_kwin_appmenu_release(e.proxy);
    e.proxy = null;
}

pub fn destroy(e: *Export) void {
    var link = &menuState().exports;
    while (link.* != e) link = &link.*.?.registry_next;
    link.* = e.registry_next;
    unassociate(e);
    runtime.release(e.root);
    e.arena.deinit();
    backend().app.gpa.destroy(e);
}

fn add(e: *Export, menu: *Resource, parent: usize) !void {
    var previous: usize = 0;
    for (menu.payload.menu.items) |*item| {
        // Bound work and D-Bus message size even for repeatedly shared subtrees.
        if (e.nodes.items.len >= 65536) return error.OutOfMemory;

        const index = e.nodes.items.len;
        const allocator = e.arena.allocator();

        // D-BusMenu uses '_' as a mnemonic marker; UHDK labels are literal text.
        var label: std.ArrayList(u8) = .empty;
        for (abi.textBytes(item.label)) |byte| {
            try label.append(allocator, byte);
            if (byte == '_') try label.append(allocator, '_');
        }

        try label.append(allocator, 0);
        try e.nodes.append(allocator, .{ .item = item, .parent = parent, .label = label.items[0 .. label.items.len - 1 :0], .flags = item.flags });
        if (previous == 0) e.nodes.items[parent].first = index else e.nodes.items[previous].next = index;
        previous = index;
        if (item.submenu) |child| try add(e, @ptrCast(@alignCast(child)), index);
    }
}

fn create(w: ?*native.Window, root: *Resource) !*Export {
    const e = try backend().app.gpa.create(Export);
    errdefer backend().app.gpa.destroy(e);
    menuState().sequence += 1;
    e.* = .{ .window = w, .root = root, .arena = .init(backend().app.gpa), .path = "" };
    errdefer e.arena.deinit();
    e.path = try std.fmt.allocPrintSentinel(e.arena.allocator(), prefix ++ "{d}", .{menuState().sequence}, 0);
    try e.nodes.append(e.arena.allocator(), .{});
    try add(e, root, 0);
    runtime.retain(root);
    e.registry_next = menuState().exports;
    menuState().exports = e;
    return e;
}

pub fn createTray(tray: *n.uhdk_tray, root: *Resource) !*Export {
    const e = try create(null, root);
    e.tray = tray;
    return e;
}

fn replace(w: *native.Window, e: ?*Export) void {
    const old = w.menu_export;
    w.menu_export = e;
    if (old) |value| destroy(value);
    if (e) |value| associate(value);
}

pub fn inherit(w: *native.Window) !void {
    if (menuState().app_menu) |root| replace(w, try create(w, root));
}

pub fn attach(w: ?*native.Window, menu: ?*anyopaque) u32 {
    const root: ?*Resource = if (menu) |p| @ptrCast(@alignCast(p)) else null;
    if (root != null) {
        if (menuState().manager == null) return n.UHDK_STATUS_UNSUPPORTED;
        if (backend().portal.connection == null) return abi.UNAVAILABLE;
    }

    if (w) |window| {
        const effective = root orelse menuState().app_menu;
        const e = if (effective) |r| create(window, r) catch return abi.OOM else null;
        if (root) |r| runtime.retain(r);
        if (window.menu_override) |r| runtime.release(r);
        window.menu_override = root;
        replace(window, e);
    } else {
        // Prepare every replacement before committing; OOM leaves attachments intact.
        var pending: ?*Export = null;
        defer while (pending) |e| {
            pending = e.next;
            destroy(e);
        };

        if (root) |r| {
            var cursor = backend().windows;
            while (cursor) |window| : (cursor = window.next) if (window.menu_override == null) {
                const e = create(window, r) catch return abi.OOM;
                e.next = pending;
                pending = e;
            };

            runtime.retain(r);
        }

        if (menuState().app_menu) |r| runtime.release(r);
        menuState().app_menu = root;
        if (root == null) {
            var cursor = backend().windows;
            while (cursor) |window| : (cursor = window.next) if (window.menu_override == null) {
                replace(window, null);
            };
        }

        while (pending) |e| {
            pending = e.next;
            e.next = null;
            replace(e.window.?, e);
        }
    }

    return abi.OK;
}

pub fn forget(w: *native.Window) void {
    replace(w, null);
    if (w.menu_override) |root| runtime.release(root);
    w.menu_override = null;
}

pub fn deinit() void {
    if (menuState().app_menu) |root| runtime.release(root);
    menuState().app_menu = null;
    destroyManager();
}

fn enabled(e: *Export, index: usize) bool {
    var i = index;
    while (i != 0) : (i = e.nodes.items[i].parent) if (e.nodes.items[i].item.?.flags & n.UHDK_MENU_DISABLED != 0) return false;
    return true;
}

fn activate(e: *Export, index: usize, input_id: u64) void {
    const item = e.nodes.items[index].item orelse return;
    if (!enabled(e, index) or item.flags & n.UHDK_MENU_SEPARATOR != 0 or item.submenu != null) return;
    if (e.tray) |tray| n.z_tray_command(tray, item) else Menu.activate(e.window.?, item, input_id);
}

fn folded(key: u32) u32 {
    return if (key >= 'A' and key <= 'Z') key + ('a' - 'A') else key;
}

pub fn shortcut(w: *native.Window, key: u32, mods: u32, input_id: u64) bool {
    const e = w.menu_export orelse return false;
    if (key == 0) return false;

    const mask: u32 = n.UHDK_MOD_SHIFT | n.UHDK_MOD_CONTROL | n.UHDK_MOD_ALT | n.UHDK_MOD_SUPER;
    for (e.nodes.items[1..], 1..) |node, i| {
        const item = node.item.?;
        if (item.submenu != null or item.flags & n.UHDK_MENU_SEPARATOR != 0 or !enabled(e, i)) continue;
        if (folded(item.shortcut_key) == folded(key) and item.shortcut_modifiers & mask == mods & mask) {
            activate(e, i, input_id);
            return true;
        }
    }

    return false;
}

fn nodeId(e: *Export, value: i32) ?usize {
    return if (value >= 0 and value < e.nodes.items.len) @intCast(value) else null;
}

fn variant(i: *Bus.Iter, comptime sig: [:0]const u8, value: anytype) !void {
    var v = try Bus.open(i, c.DBUS_TYPE_VARIANT, sig);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(i, &v);
    try Bus.basic(&v, sig[0], value);
    try Bus.close(i, &v);
}

fn property(e: *Export, index: usize, name: []const u8, out: *Bus.Iter) !bool {
    const node = e.nodes.items[index];
    const item = node.item;
    const flags = if (item) |v| v.flags else 0;
    if (same(name, "type")) try variant(out, "s", @as([*:0]const u8, if (flags & n.UHDK_MENU_SEPARATOR != 0) "separator" else "standard")) else if (same(name, "label")) try variant(out, "s", node.label.ptr) else if (same(name, "enabled")) try variant(out, "b", @as(u32, @intFromBool(enabled(e, index)))) else if (same(name, "visible")) try variant(out, "b", @as(u32, 1)) else if (same(name, "children-display")) try variant(out, "s", @as([*:0]const u8, if (index == 0 or (item != null and item.?.submenu != null)) "submenu" else "")) else if (same(name, "toggle-type")) try variant(out, "s", @as([*:0]const u8, if (flags & n.UHDK_MENU_CHECKED != 0) "checkmark" else "")) else if (same(name, "toggle-state")) try variant(out, "i", @as(i32, if (flags & n.UHDK_MENU_CHECKED != 0) 1 else 0)) else if (same(name, "shortcut")) {
        var v = try Bus.open(out, c.DBUS_TYPE_VARIANT, "aas");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &v);

        var arrays = try Bus.open(&v, c.DBUS_TYPE_ARRAY, "as");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&v, &arrays);

        var buffer: [32]u8 = undefined;
        if (item) |value| if (Menu.keyName(value.shortcut_key, &buffer)) |key_name| {
            var keys = try Bus.open(&arrays, c.DBUS_TYPE_ARRAY, "s");
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&arrays, &keys);
            inline for (.{ .{ n.UHDK_MOD_CONTROL, "Control" }, .{ n.UHDK_MOD_ALT, "Alt" }, .{ n.UHDK_MOD_SHIFT, "Shift" }, .{ n.UHDK_MOD_SUPER, "Super" } }) |mod| {
                if (value.shortcut_modifiers & mod[0] != 0) try Bus.string(&keys, mod[1]);
            }

            try Bus.string(&keys, key_name.ptr);
            try Bus.close(&arrays, &keys);
        };

        try Bus.close(&v, &arrays);
        try Bus.close(out, &v);
    } else return false;
    return true;
}

fn wanted(filter: ?Bus.Iter, name: []const u8) bool {
    var iter = filter orelse return true;
    if (Bus.kind(&iter) == c.DBUS_TYPE_INVALID) return true;

    while (Bus.str(&iter)) |value| {
        if (same(value, name)) return true;
        if (!Bus.next(&iter)) break;
    }

    return false;
}

fn props(e: *Export, index: usize, filter: ?Bus.Iter, out: *Bus.Iter) !void {
    var dict = try Bus.open(out, c.DBUS_TYPE_ARRAY, "{sv}");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &dict);
    for (properties) |name| if (wanted(filter, name)) {
        var pair = try Bus.open(&dict, c.DBUS_TYPE_DICT_ENTRY, null);
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&dict, &pair);
        try Bus.string(&pair, name.ptr);
        _ = try property(e, index, name, &pair);
        try Bus.close(&dict, &pair);
    };

    try Bus.close(out, &dict);
}

fn layout(e: *Export, index: usize, depth: i32, filter: Bus.Iter, out: *Bus.Iter) Bus.Error!void {
    var tuple = try Bus.open(out, c.DBUS_TYPE_STRUCT, null);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &tuple);
    try Bus.basic(&tuple, c.DBUS_TYPE_INT32, @as(i32, @intCast(index)));
    try props(e, index, filter, &tuple);

    var children = try Bus.open(&tuple, c.DBUS_TYPE_ARRAY, "v");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&tuple, &children);
    if (depth != 0) {
        var cursor = e.nodes.items[index].first;
        while (cursor != 0) : (cursor = e.nodes.items[cursor].next) {
            var v = try Bus.open(&children, c.DBUS_TYPE_VARIANT, "(ia{sv}av)");
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&children, &v);
            try layout(e, cursor, if (depth < 0) -1 else depth - 1, filter, &v);
            try Bus.close(&children, &v);
        }
    }

    try Bus.close(&tuple, &children);
    try Bus.close(out, &tuple);
}

fn groupItem(e: *Export, index: usize, filter: ?Bus.Iter, out: *Bus.Iter) !void {
    var tuple = try Bus.open(out, c.DBUS_TYPE_STRUCT, null);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &tuple);
    try Bus.basic(&tuple, c.DBUS_TYPE_INT32, @as(i32, @intCast(index)));
    try props(e, index, filter, &tuple);
    try Bus.close(out, &tuple);
}

pub fn updateFlags() u32 {
    var cursor = menuState().exports;
    while (cursor) |e| : (cursor = e.registry_next) {
        changed(e) catch return abi.OOM;
    }
    return abi.OK;
}

fn changed(e: *Export) !void {
    var dirty = false;
    for (e.nodes.items[1..]) |node| if (node.flags != node.item.?.flags) {
        dirty = true;
        break;
    };

    if (!dirty) return;
    if ((backend().portal.ready and e.proxy != null) or e.connection != null) {
        const message = c.z_dbus_message_new_signal.?(e.path.ptr, iface, "ItemsPropertiesUpdated") orelse return error.OutOfMemory;
        defer c.z_dbus_message_unref.?(message);

        var out = Bus.append(message);
        var updates = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "(ia{sv})");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&out, &updates);

        // Include descendants: a disabled ancestor also disables their activation.
        for (e.nodes.items[1..], 1..) |_, i| try groupItem(e, i, null, &updates);
        try Bus.close(&out, &updates);

        var removed = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "(ias)");
        try Bus.close(&out, &removed);
        _ = try send(e, message);
    }

    for (e.nodes.items[1..]) |*node| node.flags = node.item.?.flags;
}

fn send(e: *Export, message: *Bus.Message) !u32 {
    if (e.connection) |connection| {
        var serial: u32 = 0;
        if (c.z_dbus_connection_send.?(connection, message, &serial) == 0) return error.OutOfMemory;
        return serial;
    }
    return Portal.send(message);
}

fn fail(e: *Export, message: *Bus.Message, name: [*:0]const u8) !void {
    if (c.z_dbus_message_get_no_reply.?(message) != 0) return;

    const reply = c.z_dbus_message_new_error.?(message, name, "Menu request could not be handled") orelse return error.OutOfMemory;
    defer c.z_dbus_message_unref.?(reply);
    _ = try send(e, reply);
}

const invalid = "org.freedesktop.DBus.Error.InvalidArgs";
const missing = "com.canonical.dbusmenu.Error.InvalidMenuItem";
fn callIs(message: *Bus.Message, interface: []const u8, member: []const u8) bool {
    const a = c.z_dbus_message_get_interface.?(message);
    const z = c.z_dbus_message_get_member.?(message);
    return a != null and z != null and same(std.mem.span(a), interface) and same(std.mem.span(z), member);
}

fn signature(message: *Bus.Message, sig: [*:0]const u8) bool {
    return c.z_dbus_message_has_signature.?(message, sig) != 0;
}

fn globalProperty(name: []const u8, out: *Bus.Iter) !bool {
    if (same(name, "Version")) try variant(out, "u", @as(u32, 3)) else if (same(name, "TextDirection")) try variant(out, "s", @as([*:0]const u8, "ltr")) else if (same(name, "Status")) try variant(out, "s", @as([*:0]const u8, "normal")) else if (same(name, "IconThemePath")) {
        var v = try Bus.open(out, c.DBUS_TYPE_VARIANT, "as");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(out, &v);

        var paths = try Bus.open(&v, c.DBUS_TYPE_ARRAY, "s");
        try Bus.close(&v, &paths);
        try Bus.close(out, &v);
    } else return false;
    return true;
}

pub fn process(message: *Bus.Message) !bool {
    if (c.z_dbus_message_get_type.?(message) != c.DBUS_MESSAGE_TYPE_METHOD_CALL) return false;

    const path = c.z_dbus_message_get_path.?(message);
    if (path == null or !std.mem.startsWith(u8, std.mem.span(path), prefix)) return false;

    var found: ?*Export = null;
    var cursor = menuState().exports;
    while (cursor) |e| : (cursor = e.registry_next) {
        if (e.tray == null and same(e.path, std.mem.span(path))) {
            found = e;
            break;
        }
    }

    if (found) |e| {
        try dispatch(e, message);
    } else {
        if (c.z_dbus_message_get_no_reply.?(message) != 0) return true;
        const reply = c.z_dbus_message_new_error.?(message, "org.freedesktop.DBus.Error.UnknownObject", "Unknown menu") orelse return error.OutOfMemory;
        defer c.z_dbus_message_unref.?(reply);
        _ = try Portal.send(reply);
    }
    return true;
}

pub fn dispatch(e: *Export, message: *Bus.Message) !void {
    const reply = c.z_dbus_message_new_method_return.?(message) orelse return error.OutOfMemory;
    defer c.z_dbus_message_unref.?(reply);

    var out = Bus.append(reply);
    var args = Bus.parse(message);
    if (callIs(message, "org.freedesktop.DBus.Introspectable", "Introspect")) {
        if (!signature(message, "")) return fail(e, message, invalid);

        try Bus.string(&out, @embedFile("dbusmenu.xml"));
    } else if (callIs(message, "org.freedesktop.DBus.Peer", "Ping")) {
        if (!signature(message, "")) return fail(e, message, invalid);
    } else if (callIs(message, "org.freedesktop.DBus.Properties", "Get") or callIs(message, "org.freedesktop.DBus.Properties", "GetAll")) {
        const single = callIs(message, "org.freedesktop.DBus.Properties", "Get");
        if (!signature(message, if (single) "ss" else "s")) return fail(e, message, invalid);
        if (!same(Bus.str(&args).?, iface)) return fail(e, message, "org.freedesktop.DBus.Error.UnknownInterface");
        if (single) {
            _ = Bus.next(&args);
            if (!try globalProperty(Bus.str(&args).?, &out)) return fail(e, message, "org.freedesktop.DBus.Error.UnknownProperty");
        } else {
            var dict = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "{sv}");
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&out, &dict);
            for ([_][:0]const u8{ "Version", "TextDirection", "Status", "IconThemePath" }) |name| {
                var pair = try Bus.open(&dict, c.DBUS_TYPE_DICT_ENTRY, null);
                errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&dict, &pair);
                try Bus.string(&pair, name.ptr);
                _ = try globalProperty(name, &pair);
                try Bus.close(&dict, &pair);
            }

            try Bus.close(&out, &dict);
        }
    } else if (callIs(message, iface, "GetLayout")) {
        if (!signature(message, "iias")) return fail(e, message, invalid);

        const index = nodeId(e, Bus.int(&args).?) orelse return fail(e, message, missing);
        _ = Bus.next(&args);

        const depth = Bus.int(&args).?;
        if (depth < -1) return fail(e, message, invalid);

        _ = Bus.next(&args);
        try Bus.basic(&out, c.DBUS_TYPE_UINT32, @as(u32, 1));
        try layout(e, index, depth, Bus.child(&args), &out);
    } else if (callIs(message, iface, "GetGroupProperties")) {
        if (!signature(message, "aias")) return fail(e, message, invalid);

        var ids = Bus.child(&args);
        _ = Bus.next(&args);

        const filter = Bus.child(&args);
        var items = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "(ia{sv})");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&out, &items);
        if (Bus.kind(&ids) == c.DBUS_TYPE_INVALID) {
            for (e.nodes.items, 0..) |_, i| try groupItem(e, i, filter, &items);
        } else while (Bus.int(&ids)) |value| {
            if (nodeId(e, value)) |i| try groupItem(e, i, filter, &items);
            if (!Bus.next(&ids)) break;
        }

        try Bus.close(&out, &items);
    } else if (callIs(message, iface, "GetProperty")) {
        if (!signature(message, "is")) return fail(e, message, invalid);

        const index = nodeId(e, Bus.int(&args).?) orelse return fail(e, message, missing);
        _ = Bus.next(&args);
        if (!try property(e, index, Bus.str(&args).?, &out)) return fail(e, message, "org.freedesktop.DBus.Error.UnknownProperty");
    } else if (callIs(message, iface, "Event")) {
        if (!signature(message, "isvu")) return fail(e, message, invalid);

        const index = nodeId(e, Bus.int(&args).?) orelse return fail(e, message, missing);
        _ = Bus.next(&args);
        if (same(Bus.str(&args).?, "clicked")) activate(e, index, Input.id());
    } else if (callIs(message, iface, "AboutToShow")) {
        if (!signature(message, "i")) return fail(e, message, invalid);

        _ = nodeId(e, Bus.int(&args).?) orelse return fail(e, message, missing);
        try Bus.basic(&out, c.DBUS_TYPE_BOOLEAN, @as(u32, 0));
    } else if (callIs(message, iface, "EventGroup") or callIs(message, iface, "AboutToShowGroup")) {
        const events = callIs(message, iface, "EventGroup");
        if (!signature(message, if (events) "a(isvu)" else "ai")) return fail(e, message, invalid);

        var ids = Bus.child(&args);
        if (!events) {
            var empty = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "i");
            try Bus.close(&out, &empty);
        }

        var errors = try Bus.open(&out, c.DBUS_TYPE_ARRAY, "i");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&out, &errors);

        var valid_count: usize = 0;
        var error_count: usize = 0;
        while (Bus.kind(&ids) != c.DBUS_TYPE_INVALID) {
            var value = if (events) Bus.child(&ids) else ids;
            const number = Bus.int(&value).?;
            if (nodeId(e, number)) |index| {
                valid_count += 1;
                if (events) {
                    _ = Bus.next(&value);
                    if (same(Bus.str(&value).?, "clicked")) activate(e, index, Input.id());
                }
            } else {
                error_count += 1;
                try Bus.basic(&errors, c.DBUS_TYPE_INT32, number);
            }

            if (!Bus.next(&ids)) break;
        }

        try Bus.close(&out, &errors);
        if (valid_count == 0 and error_count != 0) return fail(e, message, missing);
    } else return fail(e, message, "org.freedesktop.DBus.Error.UnknownMethod");
    if (c.z_dbus_message_get_no_reply.?(message) == 0) _ = try send(e, reply);
}
