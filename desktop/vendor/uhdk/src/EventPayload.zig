//! Convert private producer unions to immutable, arena-owned public payloads.
const std = @import("std");
const c = @import("native");
const abi = @import("abi.zig");
const Data = struct {
    ptr: ?*const anyopaque = null,
    size: u64 = 0,
};

fn store(comptime T: type, allocator: std.mem.Allocator, value: T) !Data {
    const ptr = try allocator.create(T);
    ptr.* = value;
    return .{ .ptr = ptr, .size = @sizeOf(T) };
}

fn files(allocator: std.mem.Allocator, value: c.uhdk_file_list) !c.uhdk_file_list {
    if (value.len == 0) return .{ .ptr = null, .len = 0 };

    const ptr = try allocator.dupe(?*c.uhdk_file, value.ptr[0..@intCast(value.len)]);
    return .{ .ptr = ptr.ptr, .len = ptr.len };
}

fn result(allocator: std.mem.Allocator, source: c.z_request_result) !c.uhdk_request_result {
    const data: Data = if (source.status != abi.OK) .{} else switch (source.kind) {
        c.UHDK_REQUEST_FILE_DIALOG => try store(c.uhdk_file_list, allocator, try files(allocator, source.value.files)),
        c.UHDK_REQUEST_CLIPBOARD_TEXT => try store(c.uhdk_text, allocator, try abi.copyText(allocator, source.value.text)),
        c.UHDK_REQUEST_FILE_READ => try store(c.uhdk_bytes, allocator, try abi.copyBytes(allocator, source.value.bytes)),
        c.UHDK_REQUEST_FILE_INFO => try store(c.uhdk_file_info, allocator, source.value.info),
        c.UHDK_REQUEST_WATCH => try store(c.uhdk_watch_result, allocator, .{ .watch = source.value.watch }),
        else => .{},
    };
    return .{
        .tag = source.tag,
        .kind = source.kind,
        .status = source.status,
        .diagnostic = if (source.status != abi.OK and source.diagnostic.len == 0)
            abi.statusMessage(source.status)
        else
            try abi.copyText(allocator, source.diagnostic),
        .data = data.ptr,
        .data_size = data.size,
    };
}

pub fn pack(allocator: std.mem.Allocator, source: c.z_event) !c.uhdk_event {
    const data: Data = switch (source.type) {
        c.UHDK_EVENT_APP_ACTIVATION => try store(c.uhdk_app_activation_event, allocator, .{ .active = source.data.active }),
        c.UHDK_EVENT_OPEN_FILES => try store(c.uhdk_file_list, allocator, try files(allocator, source.data.files)),
        c.UHDK_EVENT_WINDOW_METRICS => try store(c.uhdk_window_metrics, allocator, source.data.metrics),
        c.UHDK_EVENT_PREFERENCES_CHANGED => try store(c.uhdk_preferences, allocator, source.data.preferences),
        c.UHDK_EVENT_KEY => try store(c.uhdk_key_event, allocator, source.data.key),
        c.UHDK_EVENT_POINTER_ENTER,
        c.UHDK_EVENT_POINTER_LEAVE,
        c.UHDK_EVENT_POINTER_MOVE,
        c.UHDK_EVENT_POINTER_BUTTON,
        => try store(c.uhdk_pointer_event, allocator, source.data.pointer),
        c.UHDK_EVENT_POINTER_MODE_CHANGED => try store(c.uhdk_pointer_mode_event, allocator, .{ .mode = source.data.pointer_mode }),
        c.UHDK_EVENT_SCROLL => try store(c.uhdk_scroll_event, allocator, source.data.scroll),
        c.UHDK_EVENT_TEXT_COMMIT, c.UHDK_EVENT_TEXT_PREEDIT => data: {
            var text = source.data.text;
            text.text = try abi.copyText(allocator, text.text);
            break :data try store(c.uhdk_text_event, allocator, text);
        },
        c.UHDK_EVENT_EDIT_COMMAND => try store(c.uhdk_edit_event, allocator, source.data.edit),
        c.UHDK_EVENT_DROP_FILES => data: {
            var drop = source.data.drop_files;
            drop.files = try files(allocator, drop.files);
            break :data try store(c.uhdk_drop_files_event, allocator, drop);
        },
        c.UHDK_EVENT_MENU_COMMAND => try store(c.uhdk_menu_event, allocator, source.data.menu),
        c.UHDK_EVENT_TRAY_ACTIVATE => try store(c.uhdk_tray_event, allocator, source.data.tray),
        c.UHDK_EVENT_TRAY_STATE => try store(c.uhdk_tray_state_event, allocator, source.data.tray_state),
        c.UHDK_EVENT_WATCH => try store(c.uhdk_watch_event, allocator, source.data.watch),
        c.UHDK_EVENT_CYCLE_END => try store(c.uhdk_cycle_end_event, allocator, source.data.cycle_end),
        c.UHDK_EVENT_REQUEST_DONE => try store(c.uhdk_request_result, allocator, try result(allocator, source.data.request)),
        else => .{},
    };
    return .{
        .struct_size = @sizeOf(c.uhdk_event),
        .type = source.type,
        .time_ns = source.time_ns,
        .input_id = source.input_id,
        .cycle_id = source.cycle_id,
        .window = source.window,
        .data = data.ptr,
        .data_size = data.size,
    };
}
