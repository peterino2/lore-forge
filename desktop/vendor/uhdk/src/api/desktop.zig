//! C ABI entry points for desktop.
const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");

pub export fn uhdk_clipboard_write_text(
    handle: ?*c.uhdk_session,
    text: c.uhdk_text,
) abi.Status {
    if (!abi.validText(text, false)) return abi.INVALID;

    const command = runtime.createAppCommand(handle, c.Z_CLIP_WRITE) catch |err| return runtime.applicationError(err);
    command.data.text = abi.copyText(command.arena.allocator(), text) catch {
        runtime.abandon(command);
        return abi.OOM;
    };
    return runtime.submitCommand(runtime.fromAppHandle(handle), command);
}

pub export fn uhdk_clipboard_read_text_async(
    handle: ?*c.uhdk_session,
    limit: u64,
    tag: u64,
) abi.Status {
    const command = runtime.createAppCommand(handle, c.Z_CLIP_READ) catch |err| return runtime.applicationError(err);
    command.kind = c.UHDK_REQUEST_CLIPBOARD_TEXT;
    command.data.limit = limit;
    return runtime.submit(runtime.fromAppHandle(handle), command, tag);
}

pub export fn uhdk_shell_open_url_async(
    handle: ?*c.uhdk_session,
    text: c.uhdk_text,
    tag: u64,
) abi.Status {
    if (!abi.validText(text, true) or text.len == 0) return abi.INVALID;

    const command = runtime.createAppCommand(handle, c.Z_URL) catch |err| return runtime.applicationError(err);
    command.kind = c.UHDK_REQUEST_SHELL;
    command.data.text = abi.copyText(command.arena.allocator(), text) catch {
        runtime.abandon(command);
        return abi.OOM;
    };
    return runtime.submit(runtime.fromAppHandle(handle), command, tag);
}

pub export fn uhdk_set_icon(
    handle: ?*c.uhdk_session,
    image: [*c]const c.uhdk_image,
) abi.Status {
    if (!abi.validDescriptor(c.uhdk_image, image)) return abi.INVALID;

    const i = image.*;
    if (i.reserved != 0 or
        i.width == 0 or
        i.height == 0 or
        i.width > 4096 or
        i.height > 4096 or
        i.pixels.len < @as(u64, i.width) * i.height * 4 or
        !abi.validSpan(i.pixels.ptr, i.pixels.len)) return abi.INVALID;
    const command = runtime.createAppCommand(handle, c.Z_ICON) catch |err| return runtime.applicationError(err);
    command.data.image = i;
    command.data.image.pixels = abi.copyBytes(command.arena.allocator(), i.pixels) catch {
        runtime.abandon(command);
        return abi.OOM;
    };
    return runtime.submitCommand(runtime.fromAppHandle(handle), command);
}

pub export fn uhdk_get_preferences(
    handle: ?*c.uhdk_session,
    out: [*c]c.uhdk_preferences,
) abi.Status {
    if (handle == null) return abi.INVALID;

    const application = runtime.fromAppHandle(handle);
    if (runtime.validateMainThreadSessionReady(application) != abi.OK) return c.UHDK_STATUS_WRONG_THREAD;

    application.lock();
    defer application.unlock();
    return abi.writeOutput(c.uhdk_preferences, out, application.preferences);
}
