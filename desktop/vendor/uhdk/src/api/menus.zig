//! C ABI entry points for menus.
const std = @import("std");
const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");

pub export fn uhdk_menu_create(
    handle: ?*c.uhdk_session,
    items: [*c]const c.uhdk_menu_item,
    len: u64,
    out: [*c]?*c.uhdk_menu,
) abi.Status {
    if (handle == null or out == null or !abi.validSpan(items, len) or len > 4096) return abi.INVALID;

    const application = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(application) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;

    const object = runtime.createObject(application, c.Z_KIND_MENU) catch return abi.OOM;
    object.payload.menu.items = object.arena.allocator().alloc(c.uhdk_menu_item, @intCast(len)) catch {
        runtime.release(object);
        return abi.OOM;
    };

    for (object.payload.menu.items, 0..) |*item, i| {
        item.* = items[i];
        if (!abi.validText(item.label, true) or
            item.flags & ~@as(u32, 7) != 0 or
            item.role > c.UHDK_MENU_ROLE_REDO or
            (item.command_id == 0 and item.flags & c.UHDK_MENU_SEPARATOR == 0 and item.submenu == null and item.role == c.UHDK_MENU_ROLE_NONE))
        {
            runtime.release(object);
            return abi.INVALID;
        }

        if (item.submenu != null and (runtime.fromObjectHandle(item.submenu).app != application or
            !runtime.fromObjectHandle(item.submenu).alive))
        {
            runtime.release(object);
            return abi.INVALID;
        }

        item.label = abi.copyText(object.arena.allocator(), item.label) catch {
            runtime.release(object);
            return abi.OOM;
        };
    }

    var ids: std.AutoHashMap(u64, void) = .init(application.gpa);
    defer ids.deinit();
    runtime.validateMenu(object, &ids, 0) catch |err| {
        runtime.release(object);
        return if (err == error.OutOfMemory) abi.OOM else abi.INVALID;
    };

    for (object.payload.menu.items) |item| if (item.submenu) |sub| {
        runtime.retain(runtime.fromObjectHandle(sub));
    };

    object.payload.menu.owns_submenus = true;
    out.* = runtime.castHandle(*c.uhdk_menu, object);
    return abi.OK;
}

pub export fn uhdk_menu_retain(handle: ?*c.uhdk_menu) void {
    if (handle != null) runtime.retain(runtime.fromObjectHandle(handle));
}

pub export fn uhdk_menu_release(handle: ?*c.uhdk_menu) void {
    if (handle != null) runtime.release(runtime.fromObjectHandle(handle));
}

pub export fn uhdk_set_menu(
    handle: ?*c.uhdk_session,
    menu: ?*c.uhdk_menu,
) abi.Status {
    return runtime.attachMenu(handle, null, menu);
}

pub export fn uhdk_window_set_menu(
    handle: ?*c.uhdk_window,
    menu: ?*c.uhdk_menu,
) abi.Status {
    if (handle == null) return abi.INVALID;
    return runtime.attachMenu(runtime.toAppHandle(runtime.fromObjectHandle(handle).app), handle, menu);
}

pub export fn uhdk_menu_set_item_flags(
    handle: ?*c.uhdk_menu,
    id: u64,
    flags: u32,
) abi.Status {
    if (id == 0 or flags & ~@as(u32, 3) != 0) return abi.INVALID;

    const command = runtime.createObjectCommand(handle, c.Z_KIND_MENU, c.Z_MENU_FLAGS) catch |err| return runtime.objectError(err);
    command.data.number = id;
    command.data.limit = flags;
    return runtime.submitCommand(runtime.fromObjectHandle(handle).app, command);
}

pub export fn uhdk_menu_popup_async(
    handle: ?*c.uhdk_menu,
    window: ?*c.uhdk_window,
    point: c.uhdk_point,
    tag: u64,
) abi.Status {
    if (handle == null or
        window == null or
        runtime.fromObjectHandle(handle).app != runtime.fromObjectHandle(window).app or
        !runtime.fromObjectHandle(window).alive or
        !std.math.isFinite(point.x) or
        !std.math.isFinite(point.y)) return abi.INVALID;
    const command = runtime.createObjectCommand(handle, c.Z_KIND_MENU, c.Z_POPUP) catch |err| return runtime.objectError(err);
    command.data.other = runtime.fromObjectHandle(window);
    runtime.pin(&command.pins, runtime.fromObjectHandle(window)) catch {
        runtime.abandon(command);
        return abi.OOM;
    };

    command.data.point = point;
    command.kind = c.UHDK_REQUEST_MENU_POPUP;
    return runtime.submit(runtime.fromObjectHandle(handle).app, command, tag);
}
