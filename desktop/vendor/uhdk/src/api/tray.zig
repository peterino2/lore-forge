//! Session-owned tray snapshots. Native hosts never borrow application storage.
const std = @import("std");
const c = @import("native");
const abi = @import("../abi.zig");
const runtime = @import("../runtime.zig");
const Resource = @import("../Resource.zig");
const session = @import("session.zig");

fn validMenu(menu: *Resource) bool {
    if (menu.payload != .menu or !menu.alive) return false;
    for (menu.payload.menu.items) |item| {
        if (item.role != c.UHDK_MENU_ROLE_NONE and item.role != c.UHDK_MENU_ROLE_QUIT) return false;
        if (item.submenu) |sub| if (!validMenu(runtime.fromObjectHandle(sub))) return false;
    }
    return true;
}

fn snapshot(object: *Resource, desc: [*c]const c.uhdk_tray_desc) !*Resource.TraySnapshot {
    if (!abi.validDescriptor(c.uhdk_tray_desc, desc)) return error.Invalid;
    const d = desc.*;
    const icon = d.icon;
    if (d.reserved != 0 or d.hidden < 0 or d.hidden > 1) return error.Invalid;
    if (d.menu_on_primary < 0 or d.menu_on_primary > 1) return error.Invalid;
    if (d.template_image < 0 or d.template_image > 1) return error.Invalid;
    if (!abi.validText(d.id, true) or d.id.len == 0 or d.id.len > 255) return error.Invalid;
    if (!abi.validText(d.title, true) or d.title.len > 4096) return error.Invalid;
    if (!abi.validText(d.tooltip, true) or d.tooltip.len > 4096) return error.Invalid;
    if (d.menu_on_primary != 0 and d.menu == null) return error.Invalid;
    if (!abi.validDescriptor(c.uhdk_image, &d.icon) or icon.reserved != 0) return error.Invalid;
    if (icon.width == 0 or icon.height == 0 or icon.width > 512 or icon.height > 512) return error.Invalid;
    if (icon.pixels.len != @as(u64, icon.width) * icon.height * 4) return error.Invalid;
    if (!abi.validSpan(icon.pixels.ptr, icon.pixels.len)) return error.Invalid;

    if (d.menu) |menu| {
        const root = runtime.fromObjectHandle(menu);
        if (root.app != object.app or !validMenu(root)) return error.Invalid;
    }
    if (object.payload.tray.snapshot) |old| {
        if (!std.mem.eql(u8, abi.textBytes(old.desc.id), abi.textBytes(d.id))) return error.Invalid;
    }
    {
        object.app.lock();
        defer object.app.unlock();
        var cursor = object.app.objects;
        while (cursor) |other| : (cursor = other.next) {
            if (other != object and other.alive and other.payload == .tray) {
                if (other.payload.tray.snapshot) |s| {
                    if (std.mem.eql(u8, abi.textBytes(s.desc.id), abi.textBytes(d.id))) return error.Invalid;
                }
            }
        }
    }

    const s = try object.gpa.create(Resource.TraySnapshot);
    errdefer object.gpa.destroy(s);
    s.* = .{ .arena = .init(object.gpa), .desc = d };
    errdefer s.arena.deinit();
    const a = s.arena.allocator();
    s.desc.id = abi.textSpan(try a.dupeSentinel(u8, abi.textBytes(d.id), 0));
    s.desc.title = abi.textSpan(try a.dupeSentinel(u8, abi.textBytes(d.title), 0));
    s.desc.tooltip = abi.textSpan(try a.dupeSentinel(u8, abi.textBytes(d.tooltip), 0));
    s.desc.icon.pixels = try abi.copyBytes(a, icon.pixels);
    if (d.menu) |menu| runtime.retain(runtime.fromObjectHandle(menu));
    return s;
}

pub fn freeSnapshot(object: *Resource, s: *Resource.TraySnapshot) void {
    if (s.desc.menu) |menu| runtime.release(runtime.fromObjectHandle(menu));
    s.arena.deinit();
    object.gpa.destroy(s);
}

pub fn clear(object: *Resource) void {
    if (object.payload.tray.snapshot) |s| freeSnapshot(object, s);
    object.payload.tray.snapshot = null;
}

fn update(object: *Resource, desc: [*c]const c.uhdk_tray_desc) abi.Status {
    if (object.app.session_active) return c.UHDK_STATUS_BUSY;
    const next = snapshot(object, desc) catch |err| return runtime.objectError(err);
    const released = session.release(object.app);
    if (released != abi.OK) {
        freeSnapshot(object, next);
        return released;
    }
    const old = object.payload.tray.snapshot;
    object.payload.tray.snapshot = next;
    const status = c.z_native_tray_update(@ptrCast(object), &next.desc);
    if (status != abi.OK) {
        object.payload.tray.snapshot = old;
        freeSnapshot(object, next);
    } else if (old) |s| freeSnapshot(object, s);
    const restored = session.acquire(object.app);
    if (restored != abi.OK) {
        object.app.session_status = restored;
        return restored;
    }
    return status;
}

pub export fn uhdk_tray_create(handle: ?*c.uhdk_session, desc: [*c]const c.uhdk_tray_desc, out: [*c]?*c.uhdk_tray) abi.Status {
    if (out == null) return abi.INVALID;
    out.* = null;
    if (handle == null) return abi.INVALID;
    const app = runtime.fromAppHandle(handle);
    const ready = runtime.validateMainThreadSessionReady(app);
    if (ready != abi.OK) return ready;
    if (app.session_active) return c.UHDK_STATUS_BUSY;
    const object = runtime.createObject(app, c.Z_KIND_TRAY) catch return abi.OOM;
    const status = update(object, desc);
    if (status != abi.OK) {
        runtime.destroyObject(object);
        return status;
    }
    out.* = @ptrCast(object);
    return abi.OK;
}

pub export fn uhdk_tray_update(handle: ?*c.uhdk_tray, desc: [*c]const c.uhdk_tray_desc) abi.Status {
    if (handle == null) return abi.INVALID;
    const object = runtime.fromObjectHandle(handle);
    const ready = runtime.validateMainThreadObjectReady(object, c.Z_KIND_TRAY);
    if (ready != abi.OK) return ready;
    return update(object, desc);
}

pub export fn uhdk_tray_destroy(handle: ?*c.uhdk_tray) abi.Status {
    if (handle == null) return abi.OK;
    const object = runtime.fromObjectHandle(handle);
    const ready = runtime.validateMainThreadObjectReady(object, c.Z_KIND_TRAY);
    if (ready != abi.OK) return ready;
    runtime.destroyObject(object);
    return abi.OK;
}

pub export fn uhdk_tray_get_state(handle: ?*c.uhdk_tray, out: [*c]c.uhdk_tray_state) abi.Status {
    if (handle == null) return abi.INVALID;
    const object = runtime.fromObjectHandle(handle);
    const ready = runtime.validateMainThreadObjectReady(object, c.Z_KIND_TRAY);
    if (ready != abi.OK) return ready;
    return abi.writeOutput(c.uhdk_tray_state, out, object.payload.tray.state);
}
