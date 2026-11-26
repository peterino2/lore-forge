//! C ABI entry points for input.
const std = @import("std");
const c = @import("native");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");

pub export fn uhdk_window_set_function_key_policy(handle: ?*c.uhdk_window, policy: u32) abi.Status {
    if (policy > c.UHDK_FUNCTION_KEYS_APPLICATION) return abi.INVALID;
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_FUNCTION_KEYS, policy);
}

pub export fn uhdk_window_set_cursor_shape(handle: ?*c.uhdk_window, shape: u32) abi.Status {
    if (shape > c.UHDK_CURSOR_HIDDEN) return abi.INVALID;
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_CURSOR, shape);
}

pub export fn uhdk_window_set_pointer_mode(handle: ?*c.uhdk_window, mode: u32) abi.Status {
    if (mode > c.UHDK_POINTER_CONFINED) return abi.INVALID;
    const command = runtime.createObjectCommand(
        handle,
        c.Z_KIND_WINDOW,
        c.Z_POINTER,
    ) catch |err| return runtime.objectError(err);
    const application = runtime.fromObjectHandle(handle).app;
    if (mode == c.UHDK_POINTER_CONFINED) {
        const supported = @import("app.zig").uhdk_has_capability(
            runtime.toAppHandle(application),
            c.UHDK_CAP_POINTER_CONFINEMENT,
        );
        if (supported == 0) {
            runtime.abandon(command);
            return c.UHDK_STATUS_UNSUPPORTED;
        }
    }

    command.data.number = mode;
    return runtime.submitCommand(application, command);
}

pub export fn uhdk_window_set_text_input(handle: ?*c.uhdk_window, enabled: c.uhdk_bool) abi.Status {
    if (enabled != 0 and enabled != 1) return abi.INVALID;
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_TEXT_ENABLE, @intCast(enabled));
}

pub export fn uhdk_window_cancel_composition(handle: ?*c.uhdk_window) abi.Status {
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_TEXT_CANCEL, 0);
}

pub export fn uhdk_window_set_text_state(
    handle: ?*c.uhdk_window,
    state: [*c]const c.uhdk_text_state,
) abi.Status {
    if (!abi.validDescriptor(c.uhdk_text_state, state) or
        state.*.reserved != 0 or
        !abi.validText(state.*.surrounding_text, false)) return abi.INVALID;
    const s = state.*;
    const txt = abi.textBytes(s.surrounding_text);
    if (s.selection_start > txt.len or
        s.selection_len > txt.len - s.selection_start or
        !abi.boundary(txt, s.selection_start) or
        !abi.boundary(txt, s.selection_start + s.selection_len) or
        s.document_offset > std.math.maxInt(u64) - txt.len) return abi.INVALID;
    if (!std.math.isFinite(s.caret.x) or
        !std.math.isFinite(s.caret.y) or
        !abi.finiteSize(.{ .width = s.caret.width, .height = s.caret.height })) return abi.INVALID;
    const command = runtime.createObjectCommand(handle, c.Z_KIND_WINDOW, c.Z_TEXT_STATE) catch |err| return runtime.objectError(err);
    command.data.text_state = s;
    command.data.text_state.surrounding_text = abi.copyText(command.arena.allocator(), s.surrounding_text) catch {
        runtime.abandon(command);
        return abi.OOM;
    };

    const application = runtime.fromObjectHandle(handle).app;
    application.lock();
    if (application.queue_tail) |tail| tail.queued_next = command else application.queue_head = command;
    application.queue_tail = command;
    application.unlock();
    c.z_native_wake();
    return abi.OK;
}

pub export fn uhdk_window_set_drop_enabled(handle: ?*c.uhdk_window, enabled: c.uhdk_bool) abi.Status {
    if (enabled != 0 and enabled != 1) return abi.INVALID;
    return runtime.scalarCommandValue(handle, c.Z_KIND_WINDOW, c.Z_DROP, @intCast(enabled));
}
