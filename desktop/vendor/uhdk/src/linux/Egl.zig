//! EGL owns presentation resources only. The compositor thread must never wait
//! for a frame lock: drivers may wait for Wayland events during presentation.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const abi = @import("../abi.zig");
const native = @import("native.zig");

pub const Context = struct {
    window: *native.Window,
    native: ?*c.struct_wl_egl_window,
    surface: c.EGLSurface,
    context: c.EGLContext,
};

threadlocal var frame: ?*Context = null;

pub fn initialize(b: *native.Backend) void {
    if (c.z_linux_egl_available() == 0) return;

    const display = c.z_eglGetPlatformDisplay.?(c.EGL_PLATFORM_WAYLAND_KHR, b.display, null);
    if (display == null) return;

    var major: c.EGLint = 0;
    var minor: c.EGLint = 0;
    if (c.z_eglInitialize.?(display, &major, &minor) == c.EGL_FALSE) return;
    if (major < 1 or (major == 1 and minor < 5)) {
        _ = c.z_eglTerminate.?(display);
        return;
    }

    const attributes = [_]c.EGLint{ c.EGL_SURFACE_TYPE, c.EGL_WINDOW_BIT, c.EGL_RENDERABLE_TYPE, c.EGL_OPENGL_BIT, c.EGL_RED_SIZE, 8, c.EGL_GREEN_SIZE, 8, c.EGL_BLUE_SIZE, 8, c.EGL_ALPHA_SIZE, 8, c.EGL_NONE };
    var config: c.EGLConfig = null;
    var count: c.EGLint = 0;
    if (c.z_eglChooseConfig.?(display, &attributes, &config, 1, &count) == c.EGL_FALSE or count == 0) {
        _ = c.z_eglTerminate.?(display);
        return;
    }

    b.egl_display = display;
    b.egl_config = config;
}

pub fn finish(b: *native.Backend) void {
    if (b.egl_display != null) {
        _ = c.z_eglTerminate.?(b.egl_display);
        _ = c.z_eglReleaseThread.?();
        b.egl_display = null;
    }
}

pub fn create(b: *native.Backend, w: *native.Window) u32 {
    if (b.egl_display == null or w.flags & n.Z_WINDOW_OPENGL == 0) return n.UHDK_STATUS_UNSUPPORTED;
    if (w.egl != null) return n.UHDK_STATUS_BUSY;
    if (c.z_eglBindAPI.?(c.EGL_OPENGL_API) == c.EGL_FALSE) return n.UHDK_STATUS_OS_ERROR;

    const attrs = [_]c.EGLint{ c.EGL_CONTEXT_MAJOR_VERSION, 3, c.EGL_CONTEXT_MINOR_VERSION, 3, c.EGL_CONTEXT_OPENGL_PROFILE_MASK, c.EGL_CONTEXT_OPENGL_CORE_PROFILE_BIT, c.EGL_NONE };
    const context = c.z_eglCreateContext.?(b.egl_display, b.egl_config, null, &attrs);
    if (context == null) return n.UHDK_STATUS_UNSUPPORTED;

    const win = c.z_wl_egl_window_create.?(w.surface, @intCast(w.metrics.framebuffer_width), @intCast(w.metrics.framebuffer_height));
    if (win == null) {
        _ = c.z_eglDestroyContext.?(b.egl_display, context);
        return abi.OOM;
    }

    const surface = c.z_eglCreateWindowSurface.?(b.egl_display, b.egl_config, @ptrCast(win), null);
    if (surface == null) {
        c.z_wl_egl_window_destroy.?(win);
        _ = c.z_eglDestroyContext.?(b.egl_display, context);
        return n.UHDK_STATUS_OS_ERROR;
    }

    const ctx = b.app.gpa.create(Context) catch {
        _ = c.z_eglDestroySurface.?(b.egl_display, surface);
        c.z_wl_egl_window_destroy.?(win);
        _ = c.z_eglDestroyContext.?(b.egl_display, context);
        return abi.OOM;
    };

    ctx.* = .{ .window = w, .native = win, .surface = surface, .context = context };
    w.egl = ctx;
    return abi.OK;
}

pub fn destroy(ctx: *Context) void {
    const b = native.instance.?;
    _ = c.z_eglDestroySurface.?(b.egl_display, ctx.surface);
    _ = c.z_eglDestroyContext.?(b.egl_display, ctx.context);
    c.z_wl_egl_window_destroy.?(ctx.native);
    ctx.window.egl = null;
    b.app.gpa.destroy(ctx);
}

pub fn resetSurface(ctx: *Context) void {
    const b = native.instance.?;

    // An unmapped surface may never receive the driver's outstanding frame
    // callback. Drop its EGL surface before hiding so remapping cannot wait
    // forever in the next swap; the GL context and application resources survive.
    if (ctx.surface != null) _ = c.z_eglDestroySurface.?(b.egl_display, ctx.surface);
    ctx.surface = c.z_eglCreateWindowSurface.?(b.egl_display, b.egl_config, ctx.native, null);
}

fn makeCurrent(b: *native.Backend, ctx: *Context) bool {
    return ctx.surface != null and c.z_eglBindAPI.?(c.EGL_OPENGL_API) != c.EGL_FALSE and
        c.z_eglMakeCurrent.?(b.egl_display, ctx.surface, ctx.surface, ctx.context) != c.EGL_FALSE;
}

pub fn call(ptr: ?*anyopaque, op: u32, out: ?*anyopaque) u32 {
    const b = native.instance orelse return abi.UNAVAILABLE;
    if (b.egl_display == null) return n.UHDK_STATUS_UNSUPPORTED;
    if (op == 4 or op == 8) {
        if (op == 8 and frame != null) return n.UHDK_STATUS_BUSY;
        return if (c.z_eglMakeCurrent.?(b.egl_display, null, null, null) != c.EGL_FALSE) abi.OK else n.UHDK_STATUS_OS_ERROR;
    }

    const ctx: *Context = @ptrCast(@alignCast(ptr orelse return abi.INVALID));
    if (op == 1) {
        if (frame != null) return n.UHDK_STATUS_BUSY;
        if (b.failed.load(.acquire)) return abi.UNAVAILABLE;

        ctx.window.mutex.lockUncancelable(b.app.io);
        if (!makeCurrent(b, ctx)) {
            ctx.window.mutex.unlock(b.app.io);
            return n.UHDK_STATUS_OS_ERROR;
        }

        frame = ctx;
        return abi.OK;
    }

    if (frame != ctx) return n.UHDK_STATUS_BUSY;

    switch (op) {
        2 => {
            // Keep ownership on failure so a caller cannot destroy a current context.
            if (c.z_eglMakeCurrent.?(b.egl_display, null, null, null) == c.EGL_FALSE) return n.UHDK_STATUS_OS_ERROR;

            frame = null;
            ctx.window.mutex.unlock(b.app.io);
            n.z_native_wake();
            return abi.OK;
        },
        6 => {
            if (b.failed.load(.acquire)) return abi.UNAVAILABLE;
            if (!ctx.window.visible or !ctx.window.configured) return abi.UNAVAILABLE;
            if (c.z_eglGetCurrentContext.?() != ctx.context) return n.UHDK_STATUS_BUSY;
            if (c.z_eglSwapBuffers.?(b.egl_display, ctx.surface) == c.EGL_FALSE) return n.UHDK_STATUS_OS_ERROR;
        },
        7 => {
            if (c.z_eglGetCurrentContext.?() != ctx.context) return n.UHDK_STATUS_BUSY;

            const interval: *const i32 = @ptrCast(@alignCast(out.?));
            if (c.z_eglSwapInterval.?(b.egl_display, interval.*) == c.EGL_FALSE) return n.UHDK_STATUS_OS_ERROR;
        },
        else => return abi.INVALID,
    }

    return abi.OK;
}

pub fn proc(ptr: ?*anyopaque, name: n.uhdk_text, out: [*c]n.uhdk_gl_proc) u32 {
    const ctx: *Context = @ptrCast(@alignCast(ptr orelse return abi.INVALID));
    if (frame != ctx or c.z_eglGetCurrentContext.?() != ctx.context) return n.UHDK_STATUS_BUSY;

    const allocator = ctx.window.owner.gpa;
    const terminated = allocator.dupeSentinel(u8, abi.textBytes(name), 0) catch return abi.OOM;
    defer allocator.free(terminated);

    const address = c.z_eglGetProcAddress.?(terminated) orelse return n.UHDK_STATUS_NOT_FOUND;
    out.* = @ptrCast(address);
    return abi.OK;
}
