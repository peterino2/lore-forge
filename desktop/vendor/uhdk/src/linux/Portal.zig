//! Freedesktop portal frontend over a private, asynchronously pumped D-Bus
//! connection. The session chooses its backend (including KDE's native dialogs).
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const KdeAppMenu = @import("KdeAppMenu.zig");
const Bus = @import("Bus.zig");
const Tray = @import("Tray.zig");
const Files = @import("Files.zig");
const Input = @import("Input.zig");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
const desktop = "org.freedesktop.portal.Desktop";
const path = "/org/freedesktop/portal/desktop";
const chooser = "org.freedesktop.portal.FileChooser";
const settings = "org.freedesktop.portal.Settings";
const dbus = "org.freedesktop.DBus";
const dbus_path = "/org/freedesktop/DBus";
const Pending = struct {
    next: ?*Pending = null,
    id: u64,
    command: ?*const n.z_command,
    serial: u32 = 0,
    replied: bool = false,
    cancelled: bool = false,
    handle: [:0]u8,
    token: [:0]u8,
    exported: ?*c.struct_zxdg_exported_v2 = null,
    activation: ?*c.struct_xdg_activation_token_v1 = null,
    deadline: u64,
};

pub const State = struct {
    connection: ?*c.DBusConnection = null,
    unique: ?[:0]u8 = null,
    owner: ?[:0]u8 = null,
    hello: u32 = 0,
    matches: [5]u32 = @splat(0),
    ready: bool = false,
    version_serial: u32 = 0,
    settings_serial: u32 = 0,
    chooser_version: u32 = 0,
    startup_deadline: u64 = 0,
    pending: ?*Pending = null,
    exporter: ?*c.struct_zxdg_exporter_v2 = null,
    preferences: n.uhdk_preferences = .{ .struct_size = @sizeOf(n.uhdk_preferences), .appearance = n.UHDK_APPEARANCE_UNKNOWN, .reduced_motion = 0, .high_contrast = 0 },
};

fn backend() *native.Backend {
    return native.instance.?;
}

fn portalState() *State {
    return &backend().portal;
}

pub fn send(message: *Bus.Message) !u32 {
    var serial: u32 = 0;
    if (c.z_dbus_connection_send.?(portalState().connection, message, &serial) == 0) return error.OutOfMemory;
    return serial;
}

pub fn global(registry: ?*c.struct_wl_registry, name: u32, interface: []const u8, _: u32) void {
    if (std.mem.eql(u8, interface, "zxdg_exporter_v2")) portalState().exporter = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_zxdg_exporter_v2_interface, 1));
}

pub fn initialize() void {
    if (c.z_linux_dbus_available() == 0 or c.z_dbus_threads_init_default.?() == 0) return;

    // Avoid libdbus autolaunch/process spawning. Desktop sessions provide this
    // address; absence disables portals without affecting windows or input.
    const address = c.getenv("DBUS_SESSION_BUS_ADDRESS");
    if (address == null or !std.mem.startsWith(u8, std.mem.span(address), "unix:")) return;
    portalState().connection = c.z_dbus_connection_open_private.?(address, null) orelse return;
    c.z_dbus_connection_set_exit_on_disconnect.?(portalState().connection, 0);
    portalState().startup_deadline = runtime.now(backend().app.io) + 5 * std.time.ns_per_s;

    const message = Bus.method(dbus, dbus_path, dbus, "Hello") catch {
        disconnect();
        return;
    };
    defer c.z_dbus_message_unref.?(message);
    portalState().hello = send(message) catch {
        disconnect();
        return;
    };
}

fn addMatches() !void {
    const rules = [_][*:0]const u8{
        "type='signal',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.portal.Request',member='Response'",
        "type='signal',sender='org.freedesktop.portal.Desktop',interface='org.freedesktop.portal.Settings',member='SettingChanged',path='/org/freedesktop/portal/desktop'",
        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.freedesktop.portal.Desktop'",
        "type='signal',sender='org.freedesktop.DBus',interface='org.freedesktop.DBus',member='NameOwnerChanged',arg0='org.kde.StatusNotifierWatcher'",
        "type='signal',sender='org.kde.StatusNotifierWatcher',interface='org.kde.StatusNotifierWatcher',path='/StatusNotifierWatcher'",
    };

    for (rules, 0..) |rule, i| {
        const message = try Bus.method(dbus, dbus_path, dbus, "AddMatch");
        defer c.z_dbus_message_unref.?(message);

        var args = Bus.append(message);
        try Bus.string(&args, rule);
        portalState().matches[i] = try send(message);
    }
}

fn discover() !void {
    const version = try Bus.method(desktop, path, "org.freedesktop.DBus.Properties", "Get");
    defer c.z_dbus_message_unref.?(version);

    var args = Bus.append(version);
    try Bus.string(&args, chooser);
    try Bus.string(&args, "version");
    portalState().version_serial = try send(version);

    const read = try Bus.method(desktop, path, settings, "ReadAll");
    defer c.z_dbus_message_unref.?(read);
    args = Bus.append(read);

    var namespaces = try Bus.open(&args, c.DBUS_TYPE_ARRAY, "s");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&args, &namespaces);
    try Bus.string(&namespaces, "org.freedesktop.appearance");
    try Bus.close(&args, &namespaces);
    portalState().settings_serial = try send(read);
}

pub fn poll(fds: *std.ArrayList(c.struct_pollfd)) !void {
    const connection = portalState().connection orelse return;
    var fd: c_int = -1;
    if (c.z_dbus_connection_get_unix_fd.?(connection, &fd) != 0)
        try fds.append(backend().app.gpa, .{ .fd = fd, .events = @as(c_short, c.POLLIN) | @as(c_short, if (c.z_dbus_connection_has_messages_to_send.?(connection) != 0) c.POLLOUT else 0), .revents = 0 });
}

pub fn tick() i32 {
    const connection = portalState().connection orelse return -1;
    if (c.z_dbus_connection_read_write.?(connection, 0) == 0) {
        disconnect();
        return -1;
    }

    // Bound dispatch work so an active bus cannot starve Wayland or app commands.
    for (0..64) |_| {
        const message = c.z_dbus_connection_pop_message.?(connection) orelse break;
        defer c.z_dbus_message_unref.?(message);
        process(message) catch {
            disconnect();
            return -1;
        };

        if (portalState().connection == null) return -1;
    } else return 0;

    const now = runtime.now(backend().app.io);
    if (!portalState().ready and now >= portalState().startup_deadline) {
        disconnect();
        return -1;
    }

    var cursor = portalState().pending;
    while (cursor) |pending| {
        cursor = pending.next;
        if (pending.deadline != 0 and now >= pending.deadline) {
            closeRequest(pending.handle);
            complete(pending, abi.UNAVAILABLE, null);
            destroy(pending);
        }
    }

    return if (portalState().pending != null or !portalState().ready) 100 else -1;
}

fn setOwner(message: *Bus.Message) !void {
    const sender = c.z_dbus_message_get_sender.?(message);
    if (sender == null) return;
    if (portalState().owner) |old| backend().app.gpa.free(old);
    portalState().owner = try backend().app.gpa.dupeSentinel(u8, std.mem.span(sender), 0);
}

fn process(message: *Bus.Message) !void {
    if (try Tray.process(message)) return;
    if (try KdeAppMenu.process(message)) return;

    const serial = c.z_dbus_message_get_reply_serial.?(message);
    const failed = c.z_dbus_message_get_type.?(message) == c.DBUS_MESSAGE_TYPE_ERROR;
    var args = Bus.parse(message);
    if (serial != 0 and serial == portalState().hello) {
        portalState().hello = 0;
        if (failed or c.z_dbus_message_has_signature.?(message, "s") == 0) {
            disconnect();
            return;
        }

        portalState().unique = try backend().app.gpa.dupeSentinel(u8, Bus.str(&args).?, 0);
        try addMatches();
        return;
    }

    for (&portalState().matches) |*match| if (serial != 0 and serial == match.*) {
        if (failed) {
            disconnect();
            return;
        }

        match.* = 0;
        if (std.mem.allEqual(u32, &portalState().matches, 0)) {
            portalState().ready = true;
            KdeAppMenu.ready();
            try Tray.ready();
            try discover();
        }

        return;
    };

    if (serial != 0 and serial == portalState().version_serial) {
        portalState().version_serial = 0;
        if (!failed) {
            var value = Bus.variant(&args) orelse return;
            portalState().chooser_version = Bus.uint(&value) orelse 0;
            try setOwner(message);
            native.setCapability(n.UHDK_CAP_FILE_DIALOGS, portalState().chooser_version >= 3);
        }

        return;
    }

    if (serial != 0 and serial == portalState().settings_serial) {
        portalState().settings_serial = 0;
        if (!failed and c.z_dbus_message_has_signature.?(message, "a{sa{sv}}") != 0) {
            try setOwner(message);

            var appearance = Bus.entry(&args, "org.freedesktop.appearance") orelse return;
            inline for (.{ "color-scheme", "contrast", "reduced-motion" }) |key| {
                if (Bus.entry(&appearance, key)) |raw| {
                    var v = raw;
                    if (Bus.variant(&v)) |inner| {
                        var value = inner;
                        preference(key, Bus.uint(&value) orelse 0);
                    }
                }
            }
        }

        return;
    }

    if (c.z_dbus_message_is_signal.?(message, dbus, "NameOwnerChanged") != 0 and c.z_dbus_message_has_signature.?(message, "sss") != 0) {
        const sender = c.z_dbus_message_get_sender.?(message);
        if (sender == null or !std.mem.eql(u8, std.mem.span(sender), dbus)) return;
        if (!std.mem.eql(u8, Bus.str(&args).?, desktop)) return;
        _ = Bus.next(&args);

        const old = Bus.str(&args).?;
        _ = Bus.next(&args);

        const new = Bus.str(&args).?;
        if (old.len != 0) {
            while (portalState().pending) |p| {
                complete(p, abi.UNAVAILABLE, null);
                destroy(p);
            }

            portalState().chooser_version = 0;
            native.setCapability(n.UHDK_CAP_FILE_DIALOGS, false);
            if (portalState().owner) |owner| backend().app.gpa.free(owner);
            portalState().owner = null;
            preference("color-scheme", 0);
            preference("contrast", 0);
            preference("reduced-motion", 0);
        }

        if (new.len != 0) {
            if (portalState().owner) |owner| backend().app.gpa.free(owner);
            portalState().owner = try backend().app.gpa.dupeSentinel(u8, new, 0);
            try discover();
        }

        return;
    }

    var cursor = portalState().pending;
    while (cursor) |pending| : (cursor = pending.next) {
        if (serial != 0 and serial == pending.serial) {
            pending.replied = true;
            if (failed) {
                complete(pending, errorStatus(message), null);
                destroy(pending);
                return;
            }

            if (c.z_dbus_message_has_signature.?(message, "o") == 0) {
                complete(pending, n.UHDK_STATUS_OS_ERROR, null);
                destroy(pending);
                return;
            }

            const handle = try backend().app.gpa.dupeSentinel(u8, Bus.str(&args).?, 0);
            backend().app.gpa.free(pending.handle);
            pending.handle = handle;
            if (pending.id == 0) {
                if (pending.cancelled) closeRequest(pending.handle);
                destroy(pending);
            } else pending.deadline = 0; // Human interaction has no artificial timeout.
            return;
        }
    }

    // Match rules are installed on the bus, and sender validation also protects
    // against unrelated unicast signals sent directly to our private connection.
    const sender = c.z_dbus_message_get_sender.?(message);
    if (sender == null or portalState().owner == null or !std.mem.eql(u8, std.mem.span(sender), portalState().owner.?)) return;
    if (c.z_dbus_message_is_signal.?(message, settings, "SettingChanged") != 0 and c.z_dbus_message_has_signature.?(message, "ssv") != 0) {
        if (!std.mem.eql(u8, Bus.str(&args).?, "org.freedesktop.appearance")) return;
        _ = Bus.next(&args);

        const key = Bus.str(&args).?;
        _ = Bus.next(&args);

        var value = Bus.variant(&args).?;
        preference(key, Bus.uint(&value) orelse 0);
    } else if (c.z_dbus_message_is_signal.?(message, "org.freedesktop.portal.Request", "Response") != 0 and c.z_dbus_message_has_signature.?(message, "ua{sv}") != 0) {
        const response_path = c.z_dbus_message_get_path.?(message);
        if (response_path == null) return;
        cursor = portalState().pending;
        while (cursor) |pending| : (cursor = pending.next) if (std.mem.eql(u8, pending.handle, std.mem.span(response_path))) {
            const code = Bus.uint(&args).?;
            _ = Bus.next(&args);
            if (pending.id != 0) {
                if (code != 0) complete(pending, if (code == 1) abi.CANCELLED else n.UHDK_STATUS_OS_ERROR, null) else if (pending.command.?.op == n.Z_URL) complete(pending, abi.OK, null) else responseFiles(pending, &args);
            }

            if (pending.replied) destroy(pending);
            return;
        };
    }
}

fn errorStatus(message: *Bus.Message) u32 {
    const name = c.z_dbus_message_get_error_name.?(message);
    if (name != null and (std.mem.endsWith(u8, std.mem.span(name), ".NotFound") or std.mem.endsWith(u8, std.mem.span(name), ".ServiceUnknown") or std.mem.endsWith(u8, std.mem.span(name), ".UnknownMethod"))) return n.UHDK_STATUS_UNSUPPORTED;
    return n.UHDK_STATUS_OS_ERROR;
}

fn preference(key: []const u8, value: u32) void {
    const old = portalState().preferences;
    if (std.mem.eql(u8, key, "color-scheme")) portalState().preferences.appearance = switch (value) {
        1 => n.UHDK_APPEARANCE_DARK,
        2 => n.UHDK_APPEARANCE_LIGHT,
        else => n.UHDK_APPEARANCE_UNKNOWN,
    } else if (std.mem.eql(u8, key, "contrast")) portalState().preferences.high_contrast = @intFromBool(value == 1) else if (std.mem.eql(u8, key, "reduced-motion")) portalState().preferences.reduced_motion = @intFromBool(value == 1);
    if (!std.meta.eql(old, portalState().preferences)) n.z_preferences(runtime.toAppHandle(backend().app), &portalState().preferences);
}

pub fn request(cmd: *const n.z_command, id: u64) u32 {
    if (!portalState().ready or portalState().connection == null) return abi.UNAVAILABLE;
    if (cmd.op == n.Z_DIALOG and portalState().chooser_version < 3) return n.UHDK_STATUS_UNSUPPORTED;

    const p = allocate(cmd, id) catch return abi.OOM;
    p.next = portalState().pending;
    portalState().pending = p;
    if (cmd.op == n.Z_DIALOG and cmd.dialog.parent != null and portalState().exporter != null) {
        const w: *native.Window = @ptrCast(@alignCast(n.z_object_native(cmd.dialog.parent) orelse {
            destroy(p);
            return abi.UNAVAILABLE;
        }));
        p.exported = c.zxdg_exporter_v2_export_toplevel(portalState().exporter, w.surface) orelse {
            destroy(p);
            return abi.OOM;
        };

        _ = c.zxdg_exported_v2_add_listener(p.exported, &export_listener, p);
    } else if (cmd.op == n.Z_URL and backend().desktop.activation != null and Input.state().key_focus != null and
        Input.state().serial != 0 and runtime.now(backend().app.io) -| Input.state().serial_time <= 5 * std.time.ns_per_s)
    {
        p.activation = c.xdg_activation_v1_get_activation_token(backend().desktop.activation) orelse {
            destroy(p);
            return abi.OOM;
        };

        _ = c.xdg_activation_token_v1_add_listener(p.activation, &activation_listener, p);
        c.xdg_activation_token_v1_set_serial(p.activation, Input.state().serial, Input.state().seat);
        c.xdg_activation_token_v1_set_surface(p.activation, Input.state().key_focus.?.surface);
        c.xdg_activation_token_v1_commit(p.activation);
    } else submit(p, "", null) catch {
        destroy(p);
        return abi.OOM;
    };
    return n.Z_DEFERRED;
}

fn allocate(cmd: *const n.z_command, id: u64) !*Pending {
    const gpa = backend().app.gpa;
    const p = try gpa.create(Pending);
    errdefer gpa.destroy(p);

    const token = try std.fmt.allocPrintSentinel(gpa, "uhdk_{x}", .{id}, 0);
    errdefer gpa.free(token);

    const unique = portalState().unique.?;
    const name = try gpa.dupe(u8, unique[1..]);
    defer gpa.free(name);
    std.mem.replaceScalar(u8, name, '.', '_');
    p.* = .{ .id = id, .command = cmd, .token = token, .handle = try std.fmt.allocPrintSentinel(gpa, path ++ "/request/{s}/{s}", .{ name, token }, 0), .deadline = runtime.now(backend().app.io) + 30 * std.time.ns_per_s };
    return p;
}

fn exported(raw: ?*anyopaque, _: ?*c.struct_zxdg_exported_v2, handle: [*c]const u8) callconv(.c) void {
    const p: *Pending = @ptrCast(@alignCast(raw.?));
    const parent = std.fmt.allocPrintSentinel(backend().app.gpa, "wayland:{s}", .{std.mem.span(handle)}, 0) catch {
        complete(p, abi.OOM, null);
        destroy(p);
        return;
    };
    defer backend().app.gpa.free(parent);
    submit(p, parent, null) catch {
        complete(p, abi.OOM, null);
        destroy(p);
    };
}

const export_listener: c.struct_zxdg_exported_v2_listener = .{ .handle = exported };
fn activated(raw: ?*anyopaque, _: ?*c.struct_xdg_activation_token_v1, token: [*c]const u8) callconv(.c) void {
    const p: *Pending = @ptrCast(@alignCast(raw.?));
    submit(p, "", token) catch {
        complete(p, abi.OOM, null);
        destroy(p);
    };
}

const activation_listener: c.struct_xdg_activation_token_v1_listener = .{ .done = activated };
fn submit(p: *Pending, parent: [*:0]const u8, activation_token: ?[*:0]const u8) !void {
    const cmd = p.command.?;
    const dialog = cmd.op == n.Z_DIALOG;
    const message = try Bus.method(desktop, path, if (dialog) chooser else "org.freedesktop.portal.OpenURI", if (!dialog) "OpenURI" else if (cmd.dialog.kind == n.UHDK_DIALOG_SAVE_FILE) "SaveFile" else "OpenFile");
    defer c.z_dbus_message_unref.?(message);

    var arena: std.heap.ArenaAllocator = .init(backend().app.gpa);
    defer arena.deinit();

    const gpa = arena.allocator();
    var args = Bus.append(message);
    try Bus.string(&args, parent);
    try Bus.string(&args, try gpa.dupeSentinel(u8, abi.textBytes(if (dialog) cmd.dialog.title else cmd.text), 0));

    var options = try Bus.open(&args, c.DBUS_TYPE_ARRAY, "{sv}");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&args, &options);
    try Bus.option(&options, "handle_token", "s", p.token.ptr);
    if (activation_token) |token| try Bus.option(&options, "activation_token", "s", token);
    if (dialog) {
        try Bus.option(&options, "modal", "b", @as(u32, @intFromBool(cmd.dialog.parent != null)));
        if (cmd.dialog.kind != n.UHDK_DIALOG_SAVE_FILE) {
            try Bus.option(&options, "multiple", "b", @as(u32, @intFromBool(cmd.dialog.kind == n.UHDK_DIALOG_OPEN_FILES)));
            try Bus.option(&options, "directory", "b", @as(u32, @intFromBool(cmd.dialog.kind == n.UHDK_DIALOG_OPEN_DIRECTORY)));
        }

        if (cmd.dialog.accept_label.len != 0) try Bus.option(&options, "accept_label", "s", (try gpa.dupeSentinel(u8, abi.textBytes(cmd.dialog.accept_label), 0)).ptr);
        if (cmd.dialog.suggested_name.len != 0 and cmd.dialog.kind == n.UHDK_DIALOG_SAVE_FILE) try Bus.option(&options, "current_name", "s", (try gpa.dupeSentinel(u8, abi.textBytes(cmd.dialog.suggested_name), 0)).ptr);
        if (cmd.dialog.initial_directory != null) {
            const directory = abi.bytes(n.z_file_path(cmd.dialog.initial_directory));
            var entry = try Bus.open(&options, c.DBUS_TYPE_DICT_ENTRY, null);
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&options, &entry);
            try Bus.string(&entry, "current_folder");

            var variant = try Bus.open(&entry, c.DBUS_TYPE_VARIANT, "ay");
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&entry, &variant);

            var bytes = try Bus.open(&variant, c.DBUS_TYPE_ARRAY, "y");
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&variant, &bytes);
            for (directory) |byte| try Bus.basic(&bytes, c.DBUS_TYPE_BYTE, byte);
            try Bus.basic(&bytes, c.DBUS_TYPE_BYTE, @as(u8, 0));
            try Bus.close(&variant, &bytes);
            try Bus.close(&entry, &variant);
            try Bus.close(&options, &entry);
        }

        if (cmd.dialog.filters_len != 0) try filters(&options, cmd.dialog, gpa);
    }

    try Bus.close(&args, &options);
    p.serial = try send(message);
}

fn filters(options: *Bus.Iter, desc: n.uhdk_file_dialog_desc, gpa: std.mem.Allocator) !void {
    var entry = try Bus.open(options, c.DBUS_TYPE_DICT_ENTRY, null);
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(options, &entry);
    try Bus.string(&entry, "filters");

    var variant = try Bus.open(&entry, c.DBUS_TYPE_VARIANT, "a(sa(us))");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&entry, &variant);

    var list = try Bus.open(&variant, c.DBUS_TYPE_ARRAY, "(sa(us))");
    errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&variant, &list);
    for (desc.filters[0..@intCast(desc.filters_len)]) |filter| {
        var pair = try Bus.open(&list, c.DBUS_TYPE_STRUCT, null);
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&list, &pair);
        try Bus.string(&pair, try gpa.dupeSentinel(u8, abi.textBytes(filter.label), 0));

        var patterns = try Bus.open(&pair, c.DBUS_TYPE_ARRAY, "(us)");
        errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&pair, &patterns);
        for (0..@max(1, filter.extensions.len)) |index| {
            const pattern: [:0]const u8 = if (filter.extensions.len == 0) "*" else try std.fmt.allocPrintSentinel(gpa, "*.{s}", .{abi.textBytes(filter.extensions.ptr[index])}, 0);
            var rule = try Bus.open(&patterns, c.DBUS_TYPE_STRUCT, null);
            errdefer c.z_dbus_message_iter_abandon_container_if_open.?(&patterns, &rule);
            try Bus.basic(&rule, c.DBUS_TYPE_UINT32, @as(u32, 0));
            try Bus.string(&rule, pattern);
            try Bus.close(&patterns, &rule);
        }

        try Bus.close(&pair, &patterns);
        try Bus.close(&list, &pair);
    }

    try Bus.close(&variant, &list);
    try Bus.close(&entry, &variant);
    try Bus.close(options, &entry);
}

fn responseFiles(p: *Pending, args: *Bus.Iter) void {
    var raw = Bus.entry(args, "uris") orelse {
        complete(p, n.UHDK_STATUS_OS_ERROR, null);
        return;
    };

    var value = Bus.variant(&raw) orelse {
        complete(p, n.UHDK_STATUS_OS_ERROR, null);
        return;
    };

    if (Bus.kind(&value) != c.DBUS_TYPE_ARRAY) {
        complete(p, n.UHDK_STATUS_OS_ERROR, null);
        return;
    }

    var strings = Bus.child(&value);
    var files: std.ArrayList(?*n.uhdk_file) = .empty;
    defer {
        for (files.items) |file| n.uhdk_file_release(file);
        files.deinit(backend().app.gpa);
    }

    while (Bus.kind(&strings) != c.DBUS_TYPE_INVALID) {
        const uri = Bus.str(&strings) orelse {
            complete(p, n.UHDK_STATUS_OS_ERROR, null);
            return;
        };

        const bytes = Files.decode(backend().app.gpa, uri) catch |err| {
            complete(p, if (err == error.OutOfMemory) abi.OOM else n.UHDK_STATUS_UNSUPPORTED, null);
            return;
        };
        defer backend().app.gpa.free(bytes);
        const file = n.z_file_from_url(runtime.toAppHandle(backend().app), .{ .ptr = bytes.ptr, .len = bytes.len }, null) orelse {
            complete(p, abi.OOM, null);
            return;
        };

        files.append(backend().app.gpa, file) catch {
            n.uhdk_file_release(file);
            complete(p, abi.OOM, null);
            return;
        };

        if (!Bus.next(&strings)) break;
    }

    var result = std.mem.zeroes(n.z_request_result);
    result.value.files = .{ .ptr = files.items.ptr, .len = files.items.len };
    complete(p, if (files.items.len == 0) abi.CANCELLED else abi.OK, &result);
}

fn complete(p: *Pending, status: u32, result: ?*n.z_request_result) void {
    if (p.id != 0) n.z_complete(runtime.toAppHandle(backend().app), p.id, status, result);
    p.id = 0;
    p.command = null;
}

fn closeRequest(handle: [*:0]const u8) void {
    if (portalState().connection == null) return;

    const message = Bus.method(desktop, handle, "org.freedesktop.portal.Request", "Close") catch return;
    defer c.z_dbus_message_unref.?(message);
    c.z_dbus_message_set_no_reply.?(message, 1);
    _ = send(message) catch {};
}

pub fn cancel(id: u64) bool {
    var cursor = portalState().pending;
    while (cursor) |p| : (cursor = p.next) if (p.id == id) {
        if (p.serial != 0) closeRequest(p.handle);
        p.cancelled = true;
        complete(p, abi.CANCELLED, null);
        if (p.serial == 0 or p.replied) destroy(p);
        return true;
    };
    return false;
}

fn destroy(p: *Pending) void {
    var link = &portalState().pending;
    while (link.* != p) link = &link.*.?.next;
    link.* = p.next;
    if (p.exported != null) c.zxdg_exported_v2_destroy(p.exported);
    if (p.activation != null) c.xdg_activation_token_v1_destroy(p.activation);
    backend().app.gpa.free(p.handle);
    backend().app.gpa.free(p.token);
    backend().app.gpa.destroy(p);
}

fn disconnect() void {
    Tray.disconnected();
    KdeAppMenu.disconnected();
    while (portalState().pending) |p| {
        complete(p, abi.UNAVAILABLE, null);
        destroy(p);
    }

    if (portalState().connection) |connection| {
        c.z_dbus_connection_close.?(connection);
        c.z_dbus_connection_unref.?(connection);
    }

    portalState().connection = null;
    portalState().ready = false;
    native.setCapability(n.UHDK_CAP_FILE_DIALOGS, false);
}

pub fn deinit() void {
    var cursor = portalState().pending;
    while (cursor) |p| : (cursor = p.next) closeRequest(p.handle);
    disconnect();
    if (portalState().unique) |unique| backend().app.gpa.free(unique);
    if (portalState().owner) |owner| backend().app.gpa.free(owner);
    if (portalState().exporter != null) c.zxdg_exporter_v2_destroy(portalState().exporter);
}
