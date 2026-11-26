//! Wayland platform owner. Protocol dispatch and native commands stay on the OS
//! thread; session boundaries release GL ownership before native dispatch.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const abi = @import("../abi.zig");
const runtime = @import("../runtime.zig");
const Application = @import("../Application.zig");
const Egl = @import("Egl.zig");
const Input = @import("Input.zig");
const Desktop = @import("Desktop.zig");
const WindowState = @import("WindowState.zig");
const Portal = @import("Portal.zig");
const Tray = @import("Tray.zig");
const Watch = @import("Watch.zig");
const Data = @import("Data.zig");
const Popup = @import("Popup.zig");
const KdeAppMenu = @import("KdeAppMenu.zig");
const Text = @import("Text.zig");

pub const Window = struct {
    next: ?*Window = null,
    owner: *Application,
    handle: ?*n.uhdk_window,
    surface: ?*c.struct_wl_surface = null,
    xdg: ?*c.struct_xdg_surface = null,
    top: ?*c.struct_xdg_toplevel = null,
    decoration: ?*c.struct_zxdg_toplevel_decoration_v1 = null,
    viewport: ?*c.struct_wp_viewport = null,
    fractional: ?*c.struct_wp_fractional_scale_v1 = null,
    egl: ?*Egl.Context = null,
    mutex: std.Io.Mutex = .init,
    request: u64 = 0,
    deadline: u64 = 0,
    serial: ?u32 = null,
    dirty: bool = true,
    configured: bool = false,
    want_visible: bool = false,
    visible: bool = false,
    width: i32,
    height: i32,
    min_width: i32,
    min_height: i32,
    max_width: i32,
    max_height: i32,
    scale: u32 = 120,
    focused: bool = false,
    state: u32 = n.UHDK_WINDOW_NORMAL,
    observation: WindowState.Observation = .{},
    wm_caps: WindowState.Capabilities = .{},
    flags: u32,
    style: n.uhdk_window_style,
    cursor: u32 = n.UHDK_CURSOR_ARROW,
    text: Text.State = .{},
    menu_override: ?*@import("../Resource.zig") = null,
    menu_export: ?*KdeAppMenu.Export = null,
    drop_enabled: bool = false,
    metrics: n.uhdk_window_metrics = std.mem.zeroes(n.uhdk_window_metrics),
};

pub const Backend = struct {
    app: *Application,
    display: ?*c.struct_wl_display = null,
    registry: ?*c.struct_wl_registry = null,
    compositor: ?*c.struct_wl_compositor = null,
    shell: ?*c.struct_xdg_wm_base = null,
    decorations: ?*c.struct_zxdg_decoration_manager_v1 = null,
    viewporter: ?*c.struct_wp_viewporter = null,
    fractional: ?*c.struct_wp_fractional_scale_manager_v1 = null,
    windows: ?*Window = null,
    egl_display: c.EGLDisplay = null,
    egl_config: c.EGLConfig = null,
    input: Input.State = .{},
    data: Data.State = .{},
    watches: ?*Watch.Watch = null,
    portal: Portal.State = .{},
    tray: Tray.State = .{},
    desktop: Desktop.State = .{},
    menus: KdeAppMenu.State = .{},
    popup: Popup.State = .{},
    capabilities: std.atomic.Value(u32) = .init(0),
    running: bool = true,
    failed: std.atomic.Value(bool) = .init(false),
};

pub var instance: ?*Backend = null;
var wake_fd: std.atomic.Value(c_int) = .init(-1);

pub fn backend(handle: ?*n.uhdk_session) u32 {
    if (handle == null) return n.UHDK_BACKEND_AUTO;

    const app = runtime.fromAppHandle(handle);
    return if (app.native_started) n.UHDK_BACKEND_WAYLAND else n.UHDK_BACKEND_AUTO;
}

pub fn capability(handle: ?*n.uhdk_session, cap: u32) n.uhdk_bool {
    if (handle == null) return 0;

    const b = instance orelse return 0;
    if (b.app != runtime.fromAppHandle(handle) or !b.app.running or b.failed.load(.acquire)) return 0;
    return @intFromBool(cap < 32 and b.capabilities.load(.acquire) & (@as(u32, 1) << @intCast(cap)) != 0);
}

pub fn setCapability(cap: u32, available: bool) void {
    const bits = @as(u32, 1) << @intCast(cap);
    if (available) _ = instance.?.capabilities.fetchOr(bits, .release) else _ = instance.?.capabilities.fetchAnd(~bits, .release);
}

export fn z_native_is_main_thread() c_int {
    // Wayland connections are thread-affine, but do not require the process's
    // initial thread. The first session records and enforces its owner thread.
    return 1;
}

export fn z_native_start(handle: ?*n.uhdk_session, _: n.uhdk_text) u32 {
    const app = runtime.fromAppHandle(handle);
    if (c.z_linux_libraries_open() == 0) return abi.UNAVAILABLE;

    const b = app.gpa.create(Backend) catch {
        c.z_linux_libraries_close();
        return abi.OOM;
    };

    b.* = .{ .app = app };
    instance = b;
    Input.initialize();

    const fd = c.eventfd(0, c.EFD_CLOEXEC | c.EFD_NONBLOCK);
    if (fd < 0) {
        z_native_finish();
        return n.UHDK_STATUS_OS_ERROR;
    }

    wake_fd.store(fd, .release);
    b.display = c.z_wl_display_connect.?(null);
    if (b.display == null) {
        z_native_finish();
        return abi.UNAVAILABLE;
    }

    b.registry = c.wl_display_get_registry(b.display);
    if (b.registry == null) {
        z_native_finish();
        return abi.OOM;
    }

    if (c.wl_registry_add_listener(b.registry, &registry_listener, b) != 0 or !initialRegistry(b)) {
        z_native_finish();
        return n.UHDK_STATUS_OS_ERROR;
    }

    if (b.compositor == null or b.shell == null) {
        z_native_finish();
        return n.UHDK_STATUS_UNSUPPORTED;
    }

    Input.setup();
    if (!initialRegistry(b)) {
        z_native_finish();
        return n.UHDK_STATUS_OS_ERROR;
    }

    Desktop.initialize();
    Portal.initialize();
    Egl.initialize(b);
    setCapability(n.UHDK_CAP_OPENGL, b.egl_display != null);
    return abi.OK;
}

// Startup also uses a bounded read/flush/poll handshake: an unresponsive
// compositor must not trap uhdk_open before returning a session.
fn initialRegistry(b: *Backend) bool {
    var done = false;
    const callback = c.wl_display_sync(b.display) orelse return false;
    defer c.wl_callback_destroy(callback);

    const listener: c.struct_wl_callback_listener = .{ .done = registryDone };
    if (c.wl_callback_add_listener(callback, &listener, &done) != 0) return false;

    const deadline = runtime.now(b.app.io) + 5 * std.time.ns_per_s;
    while (!done) {
        if (c.z_wl_display_dispatch_pending.?(b.display) < 0) return false;
        if (done) return true;

        const now = runtime.now(b.app.io);
        if (now >= deadline) return false;
        if (c.z_wl_display_prepare_read.?(b.display) != 0) continue;

        var events: c_short = c.POLLIN;
        if (c.z_wl_display_flush.?(b.display) < 0) {
            if (c.z_linux_errno() == c.EAGAIN) events |= c.POLLOUT else {
                c.z_wl_display_cancel_read.?(b.display);
                return false;
            }
        }

        var fd: c.struct_pollfd = .{ .fd = c.z_wl_display_get_fd.?(b.display), .events = events, .revents = 0 };
        const ready = c.z_linux_poll(&fd, 1, @intCast(@min(5000, (deadline - now + std.time.ns_per_ms - 1) / std.time.ns_per_ms)));
        if (ready > 0 and fd.revents & c.POLLIN != 0) {
            if (c.z_wl_display_read_events.?(b.display) < 0) return false;
        } else c.z_wl_display_cancel_read.?(b.display);
        if (ready < 0 and c.z_linux_errno() != c.EINTR) return false;
        if (fd.revents & (c.POLLHUP | c.POLLERR | c.POLLNVAL) != 0) return false;
    }

    return true;
}

fn registryDone(data: ?*anyopaque, _: ?*c.struct_wl_callback, _: u32) callconv(.c) void {
    const done: *bool = @ptrCast(@alignCast(data.?));
    done.* = true;
}

export fn z_native_finish() void {
    const b = instance orelse return;
    std.debug.assert(b.windows == null);
    while (b.watches) |w| Watch.destroy(w);
    Popup.deinit();
    Desktop.deinit();
    KdeAppMenu.deinit();
    Portal.deinit();
    Data.deinit();
    Input.deinit();
    Egl.finish(b);
    if (b.fractional != null) c.wp_fractional_scale_manager_v1_destroy(b.fractional);
    if (b.viewporter != null) c.wp_viewporter_destroy(b.viewporter);
    if (b.decorations != null) c.zxdg_decoration_manager_v1_destroy(b.decorations);
    if (b.shell != null) c.xdg_wm_base_destroy(b.shell);
    if (b.compositor != null) c.wl_compositor_destroy(b.compositor);
    if (b.registry != null) c.wl_registry_destroy(b.registry);
    if (b.display != null) c.z_wl_display_disconnect.?(b.display);

    const fd = wake_fd.swap(-1, .acq_rel);
    if (fd >= 0) _ = c.close(fd);

    const gpa = b.app.gpa;
    instance = null;
    gpa.destroy(b);
    c.z_linux_libraries_close();
}

export fn z_native_wake() void {
    const fd = wake_fd.load(.acquire);
    if (fd < 0) return;

    const one: u64 = 1;
    while (c.z_linux_write(fd, &one, @sizeOf(u64)) < 0) {
        if (c.z_linux_errno() != c.EINTR) break; // EAGAIN already means readable.
    }
}

export fn z_native_again() void {
    z_native_wake();
}

fn fail(b: *Backend) void {
    if (b.failed.swap(true, .acq_rel)) return;
    b.app.lock();
    b.app.stopping = true;
    b.app.native_error = n.UHDK_STATUS_OS_ERROR;
    b.app.notify();
    b.app.unlock();
    Popup.deinit();
    runtime.simpleEvent(b.app, n.UHDK_EVENT_QUIT_REQUESTED);
}

export fn z_native_pump(timeout_ns: u64) void {
    const b = instance orelse return;
    var fds: std.ArrayList(c.struct_pollfd) = .empty;
    defer fds.deinit(b.app.gpa);
    pump: {
        if (!b.failed.load(.acquire) and c.z_wl_display_dispatch_pending.?(b.display) < 0) fail(b);
        n.z_dispatch(runtime.toAppHandle(b.app));

        var cursor = b.windows;
        var timeout: c_int = Input.tick();
        Watch.tick();

        const popup_timeout = Popup.tick();
        if (popup_timeout >= 0) timeout = if (timeout < 0) popup_timeout else @min(timeout, popup_timeout);

        const desktop_timeout = Desktop.tick();
        if (desktop_timeout >= 0) timeout = if (timeout < 0) desktop_timeout else @min(timeout, desktop_timeout);

        const portal_timeout = Portal.tick();
        if (portal_timeout >= 0) timeout = if (timeout < 0) portal_timeout else @min(timeout, portal_timeout);

        const tray_timeout = Tray.tick();
        if (tray_timeout >= 0) timeout = if (timeout < 0) tray_timeout else @min(timeout, tray_timeout);

        const data_timeout = Data.tick();
        if (data_timeout >= 0) timeout = if (timeout < 0) data_timeout else @min(timeout, data_timeout);
        while (cursor) |w| {
            cursor = w.next;
            if (w.request != 0) {
                timeout = if (timeout < 0) 50 else @min(timeout, 50);
                if (runtime.now(b.app.io) >= w.deadline) {
                    completeCreation(w, abi.UNAVAILABLE);
                    continue;
                }
            }

            if (!b.failed.load(.acquire)) apply(w);
        }

        if (!b.running) return;
        var reading = false;
        var display_events: c_short = c.POLLIN;
        if (!b.failed.load(.acquire)) {
            if (c.z_wl_display_prepare_read.?(b.display) != 0) break :pump;

            reading = true;
            if (c.z_wl_display_flush.?(b.display) < 0) {
                if (c.z_linux_errno() == c.EAGAIN) display_events |= c.POLLOUT else {
                    c.z_wl_display_cancel_read.?(b.display);
                    fail(b);
                    break :pump;
                }
            }
        }

        fds.clearRetainingCapacity();
        fds.appendSlice(b.app.gpa, &.{
            .{ .fd = if (reading) c.z_wl_display_get_fd.?(b.display) else -1, .events = display_events, .revents = 0 },
            .{ .fd = wake_fd.load(.acquire), .events = c.POLLIN, .revents = 0 },
        }) catch {
            if (reading) c.z_wl_display_cancel_read.?(b.display);
            fail(b);
            break :pump;
        };

        Data.poll(&fds) catch {
            if (reading) c.z_wl_display_cancel_read.?(b.display);
            fail(b);
            break :pump;
        };

        Watch.poll(&fds) catch {
            if (reading) c.z_wl_display_cancel_read.?(b.display);
            fail(b);
            break :pump;
        };

        Tray.poll(&fds) catch {
            if (reading) c.z_wl_display_cancel_read.?(b.display);
            fail(b);
            break :pump;
        };

        Portal.poll(&fds) catch {
            if (reading) c.z_wl_display_cancel_read.?(b.display);
            fail(b);
            break :pump;
        };

        b.app.lock();
        const queued = (b.app.pending_head != null or b.app.native_error != abi.OK);
        b.app.unlock();

        const wait_ns: u64 = if (queued) 0 else timeout_ns;
        const budget: c_int = if (wait_ns == std.math.maxInt(u64)) -1 else @intCast(@min(std.math.maxInt(c_int), wait_ns / std.time.ns_per_ms + @intFromBool(wait_ns % std.time.ns_per_ms != 0)));
        if (budget >= 0) timeout = if (timeout < 0) budget else @min(timeout, budget);

        const ready = c.z_linux_poll(fds.items.ptr, fds.items.len, timeout);
        if (reading) {
            if (ready > 0 and fds.items[0].revents & c.POLLIN != 0) {
                if (c.z_wl_display_read_events.?(b.display) < 0 or
                    c.z_wl_display_dispatch_pending.?(b.display) < 0) fail(b);
            } else c.z_wl_display_cancel_read.?(b.display);
        }

        if (ready < 0 and c.z_linux_errno() != c.EINTR) fail(b);
        if (fds.items[0].revents & (c.POLLERR | c.POLLHUP | c.POLLNVAL) != 0) fail(b);
        if (fds.items[1].revents & c.POLLIN != 0) {
            var value: u64 = 0;
            _ = c.z_linux_read(fds.items[1].fd, &value, @sizeOf(u64));
        }
    }
}

fn registryGlobal(data: ?*anyopaque, registry: ?*c.struct_wl_registry, name: u32, interface: [*c]const u8, version: u32) callconv(.c) void {
    const b: *Backend = @ptrCast(@alignCast(data.?));
    const str = std.mem.span(interface);
    Input.global(registry, name, str, version);
    Data.global(registry, name, str, version);
    Portal.global(registry, name, str, version);
    KdeAppMenu.global(registry, name, str, version);
    Desktop.global(registry, name, str, version);
    Popup.capability();
    if (std.mem.eql(u8, str, "wl_compositor") and version >= 4) {
        b.compositor = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wl_compositor_interface, @min(version, 6)));
    } else if (std.mem.eql(u8, str, "xdg_wm_base")) {
        b.shell = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_xdg_wm_base_interface, @min(version, 6)));
        if (b.shell != null) _ = c.xdg_wm_base_add_listener(b.shell, &shell_listener, b);
    } else if (std.mem.eql(u8, str, "zxdg_decoration_manager_v1")) {
        b.decorations = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_zxdg_decoration_manager_v1_interface, 1));
    } else if (std.mem.eql(u8, str, "wp_viewporter")) {
        b.viewporter = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wp_viewporter_interface, 1));
    } else if (std.mem.eql(u8, str, "wp_fractional_scale_manager_v1")) {
        b.fractional = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wp_fractional_scale_manager_v1_interface, 1));
    }
}

fn registryRemove(_: ?*anyopaque, _: ?*c.struct_wl_registry, name: u32) callconv(.c) void {
    Input.remove(name);
    KdeAppMenu.remove(name);
}

const registry_listener: c.struct_wl_registry_listener = .{ .global = registryGlobal, .global_remove = registryRemove };
fn ping(_: ?*anyopaque, shell: ?*c.struct_xdg_wm_base, serial: u32) callconv(.c) void {
    c.xdg_wm_base_pong(shell, serial);
}

const shell_listener: c.struct_xdg_wm_base_listener = .{ .ping = ping };
fn window(data: ?*anyopaque) *Window {
    return @ptrCast(@alignCast(data.?));
}

fn configure(data: ?*anyopaque, _: ?*c.struct_xdg_surface, serial: u32) callconv(.c) void {
    const w = window(data);
    w.serial = serial;
    w.dirty = true;
}

const surface_listener: c.struct_xdg_surface_listener = .{ .configure = configure };
fn topConfigure(data: ?*anyopaque, _: ?*c.struct_xdg_toplevel, width: i32, height: i32, states: [*c]c.struct_wl_array) callconv(.c) void {
    const w = window(data);
    if (width > 0) w.width = width;
    if (height > 0) w.height = height;

    const values: []const u32 = if (states.*.size == 0) &.{} else @as([*]const u32, @ptrCast(@alignCast(states.*.data)))[0 .. states.*.size / @sizeOf(u32)];
    w.observation = WindowState.observe(c.xdg_toplevel_get_version(w.top), values);
    w.focused = w.observation.focused;
    if (!w.focused) Input.release(w, n.UHDK_CYCLE_FOCUS_LOST);
    w.state = w.observation.geometry;
}

fn emit(w: *Window, kind: u32) void {
    var event = std.mem.zeroes(n.z_event);
    event.type = kind;
    event.window = w.handle;
    n.z_emit(runtime.toAppHandle(w.owner), &event);
}

fn topClose(data: ?*anyopaque, _: ?*c.struct_xdg_toplevel) callconv(.c) void {
    emit(window(data), n.UHDK_EVENT_WINDOW_CLOSE_REQUESTED);
}

fn bounds(_: ?*anyopaque, _: ?*c.struct_xdg_toplevel, _: i32, _: i32) callconv(.c) void {}

fn wmCaps(data: ?*anyopaque, _: ?*c.struct_xdg_toplevel, caps: [*c]c.struct_wl_array) callconv(.c) void {
    const values: []const u32 = if (caps.*.size == 0) &.{} else @as([*]const u32, @ptrCast(@alignCast(caps.*.data)))[0 .. caps.*.size / @sizeOf(u32)];
    window(data).wm_caps = WindowState.Capabilities.announced(values);
}

const top_listener: c.struct_xdg_toplevel_listener = .{ .configure = topConfigure, .close = topClose, .configure_bounds = bounds, .wm_capabilities = wmCaps };
fn decorationConfigure(data: ?*anyopaque, _: ?*c.struct_zxdg_toplevel_decoration_v1, mode: u32) callconv(.c) void {
    const w = window(data);

    // Until the client-decoration adapter exists, don't silently create a
    // decorated window with no title bar on compositors that decline SSD.
    if (mode != c.ZXDG_TOPLEVEL_DECORATION_V1_MODE_SERVER_SIDE and w.style.decorated != 0 and w.request != 0) completeCreation(w, n.UHDK_STATUS_UNSUPPORTED);
}

const decoration_listener: c.struct_zxdg_toplevel_decoration_v1_listener = .{ .configure = decorationConfigure };
fn fraction(data: ?*anyopaque, _: ?*c.struct_wp_fractional_scale_v1, scale: u32) callconv(.c) void {
    const w = window(data);
    if (scale == 0 or scale > 120 * 16) return;
    w.scale = scale;
    w.dirty = true;
}

const fraction_listener: c.struct_wp_fractional_scale_v1_listener = .{ .preferred_scale = fraction };
fn enter(_: ?*anyopaque, _: ?*c.struct_wl_surface, _: ?*c.struct_wl_output) callconv(.c) void {}

fn bufferScale(data: ?*anyopaque, _: ?*c.struct_wl_surface, scale: i32) callconv(.c) void {
    const w = window(data);
    if (w.fractional == null and scale > 0 and scale <= 16) {
        w.scale = @as(u32, @intCast(scale)) * 120;
        w.dirty = true;
    }
}

fn bufferTransform(_: ?*anyopaque, _: ?*c.struct_wl_surface, _: u32) callconv(.c) void {}
const wl_surface_listener: c.struct_wl_surface_listener = .{ .enter = enter, .leave = enter, .preferred_buffer_scale = bufferScale, .preferred_buffer_transform = bufferTransform };

fn completeCreation(w: *Window, status: u32) void {
    const id = w.request;
    if (id == 0) return;
    w.request = 0;

    const app = runtime.toAppHandle(w.owner);
    if (status != abi.OK) {
        n.z_object_set_native(w.handle, null);
        destroyWindow(w);
    }

    n.z_complete(app, id, status, null);
}

fn apply(w: *Window) void {
    if (!w.dirty or !w.mutex.tryLock()) return;

    // Never block the display dispatcher behind eglSwapBuffers, which itself
    // may be waiting for the dispatcher. end_frame wakes us to retry.
    if (w.serial) |serial| {
        c.xdg_surface_ack_configure(w.xdg, serial);
        w.serial = null;
        w.configured = true;
    }

    if (!w.configured) {
        w.mutex.unlock(w.owner.io);
        return;
    }

    const width = @min(w.width, 65536);
    const height = @min(w.height, 65536);
    const pixel_width: u32 = @intCast(@divTrunc(@as(i64, width) * w.scale + 119, 120));
    const pixel_height: u32 = @intCast(@divTrunc(@as(i64, height) * w.scale + 119, 120));
    if (w.viewport != null) {
        c.wl_surface_set_buffer_scale(w.surface, 1);
        c.wp_viewport_set_destination(w.viewport, width, height);
    } else c.wl_surface_set_buffer_scale(w.surface, @intCast(w.scale / 120));
    c.xdg_surface_set_window_geometry(w.xdg, 0, 0, width, height);
    if (w.egl) |ctx| c.z_wl_egl_window_resize.?(ctx.native, @intCast(pixel_width), @intCast(pixel_height), 0, 0);
    if (!w.want_visible and w.visible) {
        if (w.egl) |ctx| Egl.resetSurface(ctx);
        c.wl_surface_attach(w.surface, null, 0, 0);
        c.wl_surface_commit(w.surface);
        w.configured = false;
    }

    w.visible = w.want_visible;
    w.metrics = .{ .struct_size = @sizeOf(n.uhdk_window_metrics), .framebuffer_width = pixel_width, .framebuffer_height = pixel_height, .logical_size = .{ .width = @floatFromInt(width), .height = @floatFromInt(height) }, .scale = @as(f32, @floatFromInt(w.scale)) / 120, .state = w.state, .focused = @intFromBool(w.focused), .visible = @intFromBool(w.visible), .observations = w.observation.known, .resizing = @intFromBool(w.observation.resizing), .suspended = @intFromBool(w.observation.suspended), .minimized = 0, .occluded = 0 };

    const metrics = w.metrics;
    w.dirty = false;
    w.mutex.unlock(w.owner.io);
    n.z_metrics(w.handle, &metrics);
    emit(w, n.UHDK_EVENT_WINDOW_REDRAW);
    if (w.request != 0) completeCreation(w, abi.OK);
}

fn createWindow(b: *Backend, command: *const n.z_command, id: u64) u32 {
    const desc = command.window;
    if (desc.style.decorated != 0 and b.decorations == null) return n.UHDK_STATUS_UNSUPPORTED;

    const w = b.app.gpa.create(Window) catch return abi.OOM;
    w.* = .{ .owner = b.app, .handle = @ptrCast(command.target), .width = @intFromFloat(@max(1, desc.content_size.width)), .height = @intFromFloat(@max(1, desc.content_size.height)), .min_width = @intFromFloat(desc.min_size.width), .min_height = @intFromFloat(desc.min_size.height), .max_width = @intFromFloat(desc.max_size.width), .max_height = @intFromFloat(desc.max_size.height), .flags = desc.flags, .style = desc.style };
    w.next = b.windows;
    b.windows = w;

    const status = setupWindow(b, w, desc);
    if (status != abi.OK) {
        destroyWindow(w);
        return status;
    }

    n.z_object_set_native(command.target, w);
    w.request = id;
    w.deadline = runtime.now(b.app.io) + 5 * std.time.ns_per_s;
    c.wl_surface_commit(w.surface); // Empty initial commit; wait for configure.
    return n.Z_DEFERRED;
}

fn setupWindow(b: *Backend, w: *Window, desc: n.z_window_desc) u32 {
    const title = b.app.gpa.dupeSentinel(u8, abi.textBytes(desc.title), 0) catch return abi.OOM;
    defer b.app.gpa.free(title);

    const app_id = b.app.gpa.dupeSentinel(u8, b.app.application_id, 0) catch return abi.OOM;
    defer b.app.gpa.free(app_id);
    w.surface = c.wl_compositor_create_surface(b.compositor) orelse return abi.OOM;
    if (c.wl_surface_add_listener(w.surface, &wl_surface_listener, w) != 0) return abi.OOM;

    w.xdg = c.xdg_wm_base_get_xdg_surface(b.shell, w.surface) orelse return abi.OOM;
    if (c.xdg_surface_add_listener(w.xdg, &surface_listener, w) != 0) return abi.OOM;

    w.top = c.xdg_surface_get_toplevel(w.xdg) orelse return abi.OOM;
    if (c.xdg_toplevel_add_listener(w.top, &top_listener, w) != 0) return abi.OOM;

    c.xdg_toplevel_set_title(w.top, title);
    c.xdg_toplevel_set_app_id(w.top, app_id);
    Desktop.applyIcon(w);
    KdeAppMenu.inherit(w) catch return abi.OOM;
    if (desc.parent) |parent| {
        const p: *Window = @ptrCast(@alignCast(n.z_object_native(parent) orelse return abi.UNAVAILABLE));
        c.xdg_toplevel_set_parent(w.top, p.top);
    }

    if (w.style.resizable != 0) {
        w.width = std.math.clamp(w.width, @max(1, w.min_width), if (w.max_width == 0) 65536 else w.max_width);
        w.height = std.math.clamp(w.height, @max(1, w.min_height), if (w.max_height == 0) 65536 else w.max_height);
    }

    setLimits(w);
    if (w.style.decorated != 0) {
        w.decoration = c.zxdg_decoration_manager_v1_get_toplevel_decoration(b.decorations, w.top) orelse return abi.OOM;
        if (c.zxdg_toplevel_decoration_v1_add_listener(w.decoration, &decoration_listener, w) != 0) return abi.OOM;

        c.zxdg_toplevel_decoration_v1_set_mode(w.decoration, c.ZXDG_TOPLEVEL_DECORATION_V1_MODE_SERVER_SIDE);
    }

    if (b.fractional != null and b.viewporter != null) {
        w.viewport = c.wp_viewporter_get_viewport(b.viewporter, w.surface) orelse return abi.OOM;
        w.fractional = c.wp_fractional_scale_manager_v1_get_fractional_scale(b.fractional, w.surface) orelse return abi.OOM;
        if (c.wp_fractional_scale_v1_add_listener(w.fractional, &fraction_listener, w) != 0) return abi.OOM;
    }

    return abi.OK;
}

fn setLimits(w: *Window) void {
    if (w.style.resizable != 0) {
        c.xdg_toplevel_set_min_size(w.top, w.min_width, w.min_height);
        c.xdg_toplevel_set_max_size(w.top, w.max_width, w.max_height);
    } else {
        c.xdg_toplevel_set_min_size(w.top, w.width, w.height);
        c.xdg_toplevel_set_max_size(w.top, w.width, w.height);
    }
}

fn setStyle(b: *Backend, w: *Window, style: n.uhdk_window_style) u32 {
    if (style.decorated != 0) {
        if (b.decorations == null) return n.UHDK_STATUS_UNSUPPORTED;
        if (w.decoration == null) {
            w.decoration = c.zxdg_decoration_manager_v1_get_toplevel_decoration(b.decorations, w.top) orelse return abi.OOM;
            if (c.zxdg_toplevel_decoration_v1_add_listener(w.decoration, &decoration_listener, w) != 0) {
                c.zxdg_toplevel_decoration_v1_destroy(w.decoration);
                w.decoration = null;
                return abi.OOM;
            }
        }

        c.zxdg_toplevel_decoration_v1_set_mode(w.decoration, c.ZXDG_TOPLEVEL_DECORATION_V1_MODE_SERVER_SIDE);
    } else if (w.decoration != null) {
        c.zxdg_toplevel_decoration_v1_set_mode(w.decoration, c.ZXDG_TOPLEVEL_DECORATION_V1_MODE_CLIENT_SIDE);
    }

    w.style = style;
    setLimits(w);
    return abi.OK;
}

fn destroyWindow(w: *Window) void {
    const b = instance.?;
    std.debug.assert(w.egl == null);
    Popup.forget(w);
    KdeAppMenu.forget(w);
    Desktop.forget(w);
    Data.forget(w);
    Input.forget(w);
    Text.deinit(w);

    var link = &b.windows;
    while (link.*) |item| {
        if (item == w) {
            link.* = item.next;
            break;
        }

        link = &item.next;
    }

    if (w.fractional != null) c.wp_fractional_scale_v1_destroy(w.fractional);
    if (w.viewport != null) c.wp_viewport_destroy(w.viewport);
    if (w.decoration != null) c.zxdg_toplevel_decoration_v1_destroy(w.decoration);
    if (w.top != null) c.xdg_toplevel_destroy(w.top);
    if (w.xdg != null) c.xdg_surface_destroy(w.xdg);
    if (w.surface != null) c.wl_surface_destroy(w.surface);
    w.owner.gpa.destroy(w);
}

export fn z_native_execute(_: ?*n.uhdk_session, raw: [*c]const n.z_command, id: u64, _: [*c]n.z_request_result) u32 {
    const b = instance.?;
    const cmd: *const n.z_command = &raw.*;
    if (cmd.op == n.Z_DESTROY) {
        if (n.z_object_native(cmd.target)) |ptr| {
            z_native_destroy(n.z_object_kind(cmd.target), ptr);
            n.z_object_set_native(cmd.target, null);
        }

        return abi.OK;
    }

    if (b.failed.load(.acquire)) return abi.UNAVAILABLE;
    if (cmd.op == n.Z_WINDOW) return createWindow(b, cmd, id);
    if (cmd.op == n.Z_APP_MENU) return KdeAppMenu.attach(null, cmd.other);
    if (cmd.op == n.Z_MENU_FLAGS) {
        Popup.flags();
        return KdeAppMenu.updateFlags();
    }

    if (cmd.op == n.Z_POPUP) return Popup.request(cmd, id);
    if (cmd.op == n.Z_ICON) return Desktop.setIcon(cmd.image);
    if (cmd.op == n.Z_DIALOG or cmd.op == n.Z_URL) return Portal.request(cmd, id);
    if (cmd.op == n.Z_CLIP_WRITE) return Data.write(cmd.text);
    if (cmd.op == n.Z_CLIP_READ) return Data.read(id, cmd.limit);

    const ptr = if (cmd.target != null) n.z_object_native(cmd.target) else null;
    const w: *Window = if (ptr) |p| @ptrCast(@alignCast(p)) else return n.UHDK_STATUS_UNSUPPORTED;
    switch (cmd.op) {
        n.Z_WINDOW_MENU => return KdeAppMenu.attach(w, cmd.other),
        n.Z_TITLE => {
            const title = b.app.gpa.dupeSentinel(u8, abi.textBytes(cmd.text), 0) catch return abi.OOM;
            defer b.app.gpa.free(title);
            c.xdg_toplevel_set_title(w.top, title);
        },
        n.Z_SIZE => {
            if (w.state != n.UHDK_WINDOW_NORMAL) return abi.UNAVAILABLE;

            w.width = @intFromFloat(@max(1, cmd.size.width));
            w.height = @intFromFloat(@max(1, cmd.size.height));
            if (w.style.resizable != 0) {
                w.width = std.math.clamp(w.width, @max(1, w.min_width), if (w.max_width == 0) 65536 else w.max_width);
                w.height = std.math.clamp(w.height, @max(1, w.min_height), if (w.max_height == 0) 65536 else w.max_height);
            }

            if (w.style.resizable == 0) setLimits(w);
            w.dirty = true;
        },
        n.Z_STATE => switch (cmd.number) {
            n.UHDK_WINDOW_MINIMIZED => {
                if (!w.wm_caps.minimize) return n.UHDK_STATUS_UNSUPPORTED;

                Input.release(w, n.UHDK_CYCLE_HIDDEN);
                c.xdg_toplevel_set_minimized(w.top);
            },
            n.UHDK_WINDOW_MAXIMIZED => {
                if (!w.wm_caps.maximize) return n.UHDK_STATUS_UNSUPPORTED;
                if (w.wm_caps.fullscreen) c.xdg_toplevel_unset_fullscreen(w.top);
                c.xdg_toplevel_set_maximized(w.top);
            },
            n.UHDK_WINDOW_FULLSCREEN => {
                if (!w.wm_caps.fullscreen) return n.UHDK_STATUS_UNSUPPORTED;

                c.xdg_toplevel_set_fullscreen(w.top, null);
            },
            else => {
                if (w.wm_caps.fullscreen) c.xdg_toplevel_unset_fullscreen(w.top);
                if (w.wm_caps.maximize) c.xdg_toplevel_unset_maximized(w.top);
            },
        },
        n.Z_VISIBLE => {
            w.want_visible = cmd.number != 0;
            if (!w.want_visible) {
                Input.release(w, n.UHDK_CYCLE_HIDDEN);
                Popup.forget(w);
                Input.clearPopupTrigger(w);
            }

            if (w.want_visible and !w.configured) c.wl_surface_commit(w.surface);
            w.dirty = true;
        },
        n.Z_STYLE => return setStyle(b, w, cmd.style),
        n.Z_DROP => return Data.enable(w, cmd.number != 0),
        n.Z_CURSOR => return Input.cursor(w, @intCast(cmd.number)),
        n.Z_POINTER => return Input.pointerMode(w, @intCast(cmd.number)),
        n.Z_FUNCTION_KEYS => {}, // No native window fallback for received function keys.
        n.Z_TEXT_ENABLE => return Text.enable(w, cmd.number != 0),
        n.Z_TEXT_STATE => return Text.snapshot(w, cmd.text_state),
        n.Z_TEXT_CANCEL => Text.cancel(w),
        n.Z_FOCUS => return Desktop.focus(w, id),
        n.Z_REDRAW => emit(w, n.UHDK_EVENT_WINDOW_REDRAW),
        n.Z_GL => return Egl.create(b, w),
        else => return n.UHDK_STATUS_UNSUPPORTED,
    }

    return abi.OK;
}

export fn z_native_cancel(id: u64) void {
    const b = instance orelse return;
    if (Popup.cancel(id) or Data.cancel(id) or Portal.cancel(id) or Desktop.cancel(id)) return;

    var cursor = b.windows;
    while (cursor) |w| : (cursor = w.next) {
        if (w.request == id) {
            completeCreation(w, abi.CANCELLED);
            return;
        }
    }
}

export fn z_native_tray_update(handle: ?*n.uhdk_tray, desc: [*c]const n.uhdk_tray_desc) u32 {
    return Tray.update(handle.?, desc);
}

export fn z_native_destroy(kind: u32, ptr: ?*anyopaque) void {
    const p = ptr orelse return;
    switch (kind) {
        n.Z_KIND_WINDOW => {
            const w: *Window = @ptrCast(@alignCast(p));
            if (w.request != 0) completeCreation(w, abi.CANCELLED) else destroyWindow(w);
        },
        n.Z_KIND_TRAY => Tray.destroy(@ptrCast(@alignCast(p))),
        n.Z_KIND_WATCH => Watch.destroy(@ptrCast(@alignCast(p))),
        n.Z_KIND_GL => {
            const w: *Window = @ptrCast(@alignCast(p));
            if (w.egl) |ctx| Egl.destroy(ctx);
        },
        else => {},
    }
}

export fn z_native_handles(ptr: ?*anyopaque, out: [*c]n.uhdk_native_window) void {
    const w: *Window = @ptrCast(@alignCast(ptr.?));
    out.* = .{ .struct_size = @sizeOf(n.uhdk_native_window), .backend = n.UHDK_BACKEND_WAYLAND, .primary = instance.?.display, .secondary = w.surface, .value = 0 };
}

export fn z_native_gl(ptr: ?*anyopaque, op: u32, out: ?*anyopaque) u32 {
    if (op == 4) return Egl.call(null, op, out);

    const w: *Window = @ptrCast(@alignCast(ptr orelse return abi.INVALID));
    return Egl.call(w.egl, op, out);
}

export fn z_native_gl_proc(ptr: ?*anyopaque, name: n.uhdk_text, out: [*c]n.uhdk_gl_proc) u32 {
    const w: *Window = @ptrCast(@alignCast(ptr orelse return abi.INVALID));
    return Egl.proc(w.egl, name, out);
}

export fn z_native_file_init(file: ?*n.uhdk_file, path: n.uhdk_bytes, uri: n.uhdk_text, grant: ?*anyopaque) u32 {
    return @import("Files.zig").init(file, path, uri, grant);
}

export fn z_native_watch_prepare(root: ?*n.uhdk_file, handle: ?*n.uhdk_watch, out: *?*anyopaque) u32 {
    return Watch.prepare(root, handle, out);
}

export fn z_native_watch_commit(handle: ?*n.uhdk_watch, prepared: *anyopaque) void {
    Watch.commit(handle, prepared);
}
