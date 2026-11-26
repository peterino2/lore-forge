//! One active Wayland seat. All mutable input state belongs to the native thread.
const std = @import("std");
const c = @import("linux_c");
const n = @import("native");
const native = @import("native.zig");
const runtime = @import("../runtime.zig");
const abi = @import("../abi.zig");
const Popup = @import("Popup.zig");
const KdeAppMenu = @import("KdeAppMenu.zig");
const Keyboard = @import("Keyboard.zig");
const Data = @import("Data.zig");
const Text = @import("Text.zig");

const Key = struct {
    code: u32,
    down: bool,
    repeated: bool,
    sym: u32,
    modifiers: u32,
    text: [256]u8 = undefined,
    len: usize = 0,
};

pub const State = struct {
    seat: ?*c.struct_wl_seat = null,
    seat_name: u32 = 0,

    keyboard: ?*c.struct_wl_keyboard = null,
    pointer: ?*c.struct_wl_pointer = null,
    cursor_manager: ?*c.struct_wp_cursor_shape_manager_v1 = null,
    cursor_device: ?*c.struct_wp_cursor_shape_device_v1 = null,
    constraints: ?*c.struct_zwp_pointer_constraints_v1 = null,
    constraints_name: u32 = 0,
    confined: ?*c.struct_zwp_confined_pointer_v1 = null,

    text_manager: ?*c.struct_zwp_text_input_manager_v3 = null,
    text_input: ?*c.struct_zwp_text_input_v3 = null,
    text_focus: ?*native.Window = null,
    text_serial: u32 = 0,

    key_focus: ?*native.Window = null,
    pointer_focus: ?*native.Window = null,
    context: ?*c.struct_xkb_context = null,
    keymap: ?*c.struct_xkb_keymap = null,
    state: ?*c.struct_xkb_state = null,
    compose_table: ?*c.struct_xkb_compose_table = null,
    compose: ?*c.struct_xkb_compose_state = null,
    modifiers: u32 = 0,
    active: bool = false,
    pending_key: ?Key = null,
    key_sync: ?*c.struct_wl_callback = null,

    serial: u32 = 0,
    serial_time: u64 = 0,
    popup_serial: u32 = 0,
    popup_time: u64 = 0,
    popup_window: ?*native.Window = null,
    popup_buttons: u32 = 0,
    pointer_serial: u32 = 0,
    next_id: u64 = 0,

    position: n.uhdk_point = .{ .x = 0, .y = 0 },
    buttons: u32 = 0,
    pointer_mode: u32 = n.UHDK_POINTER_NORMAL,
    mode_window: ?*native.Window = null,

    last_click_time: u64 = 0,
    last_click_button: u32 = 0,
    last_click_position: n.uhdk_point = .{ .x = 0, .y = 0 },
    click_count: u32 = 0,

    repeat_key: ?u32 = null,
    repeat_rate: u32 = 0,
    repeat_delay: u32 = 600,
    repeat_at: u64 = 0,
    held: [256]bool = @splat(false),
    menu_keys: [256]bool = @splat(false),

    axis: n.uhdk_point = .{ .x = 0, .y = 0 },
    wheel: n.uhdk_point = .{ .x = 0, .y = 0 },
    axis_source: u32 = c.WL_POINTER_AXIS_SOURCE_WHEEL,
    axis_stop: bool = false,
    scrolling: bool = false,
};

fn backend() *native.Backend {
    return native.instance.?;
}

pub fn state() *State {
    return &backend().input;
}

pub fn find(surface: ?*c.struct_wl_surface) ?*native.Window {
    var item = backend().windows;
    while (item) |w| : (item = w.next) if (w.surface == surface) return w;
    return null;
}

pub fn send(w: *native.Window, event: *n.z_event) void {
    event.window = w.handle;
    n.z_emit(runtime.toAppHandle(w.owner), event);
}

pub fn id() u64 {
    state().next_id += 1;
    return state().next_id;
}

pub fn provenance(serial: u32) void {
    state().serial = serial;
    state().serial_time = runtime.now(backend().app.io);
}

pub fn initialize() void {
    const s = state();
    if (c.z_linux_xkb_available() != 0) {
        s.context = c.z_xkb_context_new.?(c.XKB_CONTEXT_NO_FLAGS);
        if (s.context != null) {
            var locale: [*c]const u8 = c.getenv("LC_ALL");
            if (locale == null or locale[0] == 0) locale = c.getenv("LC_CTYPE");
            if (locale == null or locale[0] == 0) locale = c.getenv("LANG");
            if (locale == null or locale[0] == 0) locale = "C.UTF-8";
            s.compose_table = c.z_xkb_compose_table_new_from_locale.?(s.context, locale, c.XKB_COMPOSE_COMPILE_NO_FLAGS);
            if (s.compose_table != null) s.compose = c.z_xkb_compose_state_new.?(s.compose_table, c.XKB_COMPOSE_STATE_NO_FLAGS);
        }
    }
}

pub fn global(registry: ?*c.struct_wl_registry, name: u32, interface: []const u8, version: u32) void {
    const s = state();
    if (std.mem.eql(u8, interface, "wl_seat") and s.seat == null and version >= 5) {
        s.seat = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wl_seat_interface, @min(version, 8)));
        s.seat_name = name;
        if (s.seat != null) _ = c.wl_seat_add_listener(s.seat, &seat_listener, null);
    } else if (std.mem.eql(u8, interface, "wp_cursor_shape_manager_v1")) {
        s.cursor_manager = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_wp_cursor_shape_manager_v1_interface, 1));
    } else if (std.mem.eql(u8, interface, "zwp_pointer_constraints_v1") and s.constraints == null) {
        s.constraints = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_zwp_pointer_constraints_v1_interface, 1));
        s.constraints_name = name;
        native.setCapability(n.UHDK_CAP_POINTER_CONFINEMENT, s.pointer != null and s.constraints != null);
    } else if (std.mem.eql(u8, interface, "zwp_text_input_manager_v3")) {
        s.text_manager = @ptrCast(c.wl_registry_bind(registry, name, &c.z_uhdk_zwp_text_input_manager_v3_interface, 1));
    }
}

pub fn setup() void {
    const s = state();
    if (s.pointer != null and s.cursor_manager != null and s.cursor_device == null)
        s.cursor_device = c.wp_cursor_shape_manager_v1_get_pointer(s.cursor_manager, s.pointer);
    if (s.seat != null and s.text_manager != null and s.text_input == null) {
        s.text_input = c.zwp_text_input_manager_v3_get_text_input(s.text_manager, s.seat);
        if (s.text_input != null) Text.listen(s.text_input);
    }

    Data.setup();
    Popup.capability();
    native.setCapability(n.UHDK_CAP_POINTER_CAPTURE, s.pointer != null);
    native.setCapability(n.UHDK_CAP_POINTER_CONFINEMENT, s.pointer != null and s.constraints != null);
    native.setCapability(n.UHDK_CAP_TEXT_INPUT, s.context != null and s.keyboard != null);
}

fn seatCapabilities(_: ?*anyopaque, seat: ?*c.struct_wl_seat, caps: u32) callconv(.c) void {
    const s = state();
    if (caps & c.WL_SEAT_CAPABILITY_KEYBOARD != 0 and s.keyboard == null) {
        s.keyboard = c.wl_seat_get_keyboard(seat);
        if (s.keyboard != null) _ = c.wl_keyboard_add_listener(s.keyboard, &keyboard_listener, null);
    } else if (caps & c.WL_SEAT_CAPABILITY_KEYBOARD == 0 and s.keyboard != null) {
        leaveKeyboard();
        c.wl_keyboard_release(s.keyboard);
        s.keyboard = null;
    }

    if (caps & c.WL_SEAT_CAPABILITY_POINTER != 0 and s.pointer == null) {
        s.pointer = c.wl_seat_get_pointer(seat);
        if (s.pointer != null) _ = c.wl_pointer_add_listener(s.pointer, &pointer_listener, null);
    } else if (caps & c.WL_SEAT_CAPABILITY_POINTER == 0 and s.pointer != null) {
        leavePointer();
        if (s.cursor_device != null) c.wp_cursor_shape_device_v1_destroy(s.cursor_device);
        s.cursor_device = null;
        c.wl_pointer_release(s.pointer);
        s.pointer = null;
    }

    setup();
}

fn seatName(_: ?*anyopaque, _: ?*c.struct_wl_seat, _: [*c]const u8) callconv(.c) void {}
const seat_listener: c.struct_wl_seat_listener = .{
    .capabilities = seatCapabilities,
    .name = seatName,
};

fn keymap(_: ?*anyopaque, _: ?*c.struct_wl_keyboard, format: u32, fd: i32, size: u32) callconv(.c) void {
    flushKey();
    defer _ = c.close(fd);

    const s = state();
    s.repeat_key = null;
    if (s.compose != null) c.z_xkb_compose_state_reset.?(s.compose);
    if (s.key_focus) |w| Text.cancel(w);
    if (s.state != null) c.z_xkb_state_unref.?(s.state);
    if (s.keymap != null) c.z_xkb_keymap_unref.?(s.keymap);
    s.state = null;
    s.keymap = null;
    if (s.context == null or format != c.WL_KEYBOARD_KEYMAP_FORMAT_XKB_V1 or size == 0 or size > 16 * 1024 * 1024) return;

    const mapped = c.mmap(null, size, c.PROT_READ, c.MAP_PRIVATE, fd, 0);
    if (mapped == c.MAP_FAILED) return;
    defer _ = c.munmap(mapped, size);

    const bytes: [*]const u8 = @ptrCast(mapped.?);
    if (bytes[size - 1] != 0) return;
    s.keymap = c.z_xkb_keymap_new_from_string.?(s.context, @ptrCast(mapped), c.XKB_KEYMAP_FORMAT_TEXT_V1, c.XKB_KEYMAP_COMPILE_NO_FLAGS);
    if (s.keymap != null) s.state = c.z_xkb_state_new.?(s.keymap);
}

fn keyEnter(_: ?*anyopaque, _: ?*c.struct_wl_keyboard, _: u32, surface: ?*c.struct_wl_surface, keys: [*c]c.struct_wl_array) callconv(.c) void {
    leaveKeyboard();

    const s = state();
    s.key_focus = Popup.owner(surface) orelse find(surface);

    const suppressed = s.menu_keys;
    s.menu_keys = @splat(false);
    if (s.state != null and keys.*.size != 0) {
        const held: [*]const u32 = @ptrCast(@alignCast(keys.*.data));
        for (held[0 .. keys.*.size / 4]) |code| {
            if (code < s.held.len) {
                s.held[code] = true;
                s.menu_keys[code] = suppressed[code];
            }
        }
    }
}

fn keyLeave(_: ?*anyopaque, _: ?*c.struct_wl_keyboard, _: u32, _: ?*c.struct_wl_surface) callconv(.c) void {
    leaveKeyboard();
}

fn updateModifiers() void {
    const s = state();
    s.modifiers = 0;
    if (s.state == null) return;

    const names = [_][*:0]const u8{ "Shift", "Control", "Mod1", "Mod4", "Lock", "Mod2" };
    for (names, 0..) |name, index| if (c.z_xkb_state_mod_name_is_active.?(s.state, name, c.XKB_STATE_MODS_EFFECTIVE) > 0) {
        s.modifiers |= @as(u32, 1) << @intCast(index);
    };
}

fn modifiers(_: ?*anyopaque, _: ?*c.struct_wl_keyboard, _: u32, depressed: u32, latched: u32, locked: u32, group: u32) callconv(.c) void {
    const s = state();
    if (s.state != null) _ = c.z_xkb_state_update_mask.?(s.state, depressed, latched, locked, 0, 0, group);
    updateModifiers();
    flushKey();
}

fn key(_: ?*anyopaque, _: ?*c.struct_wl_keyboard, serial: u32, _: u32, code: u32, pressed: u32) callconv(.c) void {
    const s = state();
    flushKey();
    if (code > 0xffff) return;
    provenance(serial);
    if (pressed != 0 and !Popup.active()) popupTrigger(s.key_focus, serial);
    if (code < s.held.len) s.held[code] = pressed != 0;

    // The compositor supplies the authoritative modifier/group mask. Running
    // XKB key actions locally as well would apply latch/lock actions twice.
    s.pending_key = prepareKey(code, pressed != 0, false);

    // wl_keyboard has no frame event. A sync boundary lets the following
    // authoritative modifiers event supply the public post-event flags even
    // when the key and modifier messages arrive in separate socket reads.
    if (s.key_sync == null) {
        s.key_sync = c.wl_display_sync(backend().display);
        if (s.key_sync != null) _ = c.wl_callback_add_listener(s.key_sync, &key_sync_listener, null) else flushKey();
    }

    if (pressed != 0 and s.repeat_rate > 0 and s.keymap != null and c.z_xkb_keymap_key_repeats.?(s.keymap, code + 8) != 0) {
        s.repeat_key = code;
        s.repeat_at = runtime.now(backend().app.io) + @as(u64, s.repeat_delay) * std.time.ns_per_ms;
    } else if (s.repeat_key == code) s.repeat_key = null;
}

fn prepareKey(code: u32, down: bool, repeated: bool) Key {
    const s = state();
    var value: Key = .{
        .code = code,
        .down = down,
        .repeated = repeated,
        .sym = if (s.state != null)
            c.z_xkb_state_key_get_one_sym.?(s.state, code + 8)
        else
            0,
        .modifiers = s.modifiers,
    };

    if (down and s.state != null) {
        const length = c.z_xkb_state_key_get_utf8.?(s.state, code + 8, &value.text, value.text.len);
        if (length > 0 and length < value.text.len) value.len = @intCast(length);
    }

    return value;
}

fn deliverKey(code: u32, down: bool, repeated: bool) void {
    emitKey(prepareKey(code, down, repeated));
}

fn emitKey(value: Key) void {
    const s = state();
    const w = s.key_focus orelse return;
    var event = std.mem.zeroes(n.z_event);
    event.type = n.UHDK_EVENT_KEY;
    event.input_id = id();
    event.data.key = .{
        .physical_key = Keyboard.physical(value.code),
        .logical_key = if (s.state != null) Keyboard.logical(value.sym) else 0,
        .modifiers = s.modifiers,
        .pressed = @intFromBool(value.down),
        .repeat = @intFromBool(value.repeated),
    };

    if (value.code < s.menu_keys.len) {
        if (s.menu_keys[value.code]) {
            if (!value.down) s.menu_keys[value.code] = false else if (Popup.active()) Popup.key(event.data.key.logical_key, true, s.serial);
            return; // Consume the release/repeats even after flags or focus change.
        }

        if (Popup.active()) {
            s.menu_keys[value.code] = value.down;
            Popup.key(event.data.key.logical_key, value.down, s.serial);
            return;
        }

        if (value.down and
            !value.repeated and
            !w.text.composing and
            KdeAppMenu.shortcut(w, event.data.key.logical_key, value.modifiers, event.input_id))
        {
            s.menu_keys[value.code] = true;
            return;
        }
    }

    if (Popup.active()) return;
    send(w, &event);

    // Resolve symbols/text before consuming a latched modifier, while reporting
    // the compositor's post-event flags in the observational raw event.
    if (value.down and w.text.enabled) {
        Text.key(
            w,
            value.sym,
            event.data.key.logical_key,
            event.input_id,
            value.modifiers,
            value.text[0..value.len],
        );
    }
}

pub fn flushKey() void {
    if (state().pending_key) |value| {
        state().pending_key = null;
        emitKey(value);
    }
}

fn keySynced(_: ?*anyopaque, callback: ?*c.struct_wl_callback, _: u32) callconv(.c) void {
    c.wl_callback_destroy(callback);
    state().key_sync = null;
    flushKey();
}

const key_sync_listener: c.struct_wl_callback_listener = .{ .done = keySynced };

fn repeatInfo(_: ?*anyopaque, _: ?*c.struct_wl_keyboard, rate: i32, delay: i32) callconv(.c) void {
    state().repeat_rate = @intCast(std.math.clamp(rate, 0, 1000));
    state().repeat_delay = @intCast(@max(0, delay));
    if (rate <= 0) state().repeat_key = null;
}

const keyboard_listener: c.struct_wl_keyboard_listener = .{
    .keymap = keymap,
    .enter = keyEnter,
    .leave = keyLeave,
    .key = key,
    .modifiers = modifiers,
    .repeat_info = repeatInfo,
};

pub fn tick() i32 {
    const s = state();
    const active = s.key_focus != null;
    if (active != s.active) {
        s.active = active;

        var event = std.mem.zeroes(n.z_event);
        event.type = n.UHDK_EVENT_APP_ACTIVATION;
        event.data.active = @intFromBool(active);
        n.z_emit(runtime.toAppHandle(backend().app), &event);
    }

    if (s.pending_key != null) return -1;
    if (s.repeat_key) |code| {
        const now = runtime.now(backend().app.io);
        if (now >= s.repeat_at) {
            deliverKey(code, true, true);
            s.repeat_at = now + std.time.ns_per_s / @max(1, s.repeat_rate);
        }

        return @intCast(@min(1000, (s.repeat_at -| now) / std.time.ns_per_ms + 1));
    }

    return -1;
}

fn leaveKeyboard() void {
    flushKey();

    const s = state();
    s.modifiers = 0;
    s.repeat_key = null;
    if (s.key_focus) |w| {
        if (!Popup.active()) clearPopupTrigger(w);
        for (&s.held, 0..) |*held, code| if (held.*) {
            held.* = false;
            if (!s.menu_keys[code]) deliverKey(@intCast(code), false, false);
        };

        Text.cancel(w);
    }

    s.key_focus = null;
    // Preserve consumed held keys until the next enter supplies its held-key set.
    s.modifiers = 0;
    s.serial = 0;
    if (s.state != null) _ = c.z_xkb_state_update_mask.?(s.state, 0, 0, 0, 0, 0, 0);
    normal(n.UHDK_CYCLE_FOCUS_LOST);
}

fn pointerEvent(kind: u32, button_: u32, pressed: bool, delta: n.uhdk_point) void {
    if (Popup.active()) return;

    const s = state();
    const w = s.pointer_focus orelse return;
    var e = std.mem.zeroes(n.z_event);
    e.type = kind;
    e.input_id = id();
    e.data.pointer = .{
        .position = s.position,
        .delta = delta,
        .button = button_,
        .pressed = @intFromBool(pressed),
        .modifiers = s.modifiers,
        .click_count = if (pressed) s.click_count else 0,
    };

    send(w, &e);
}

fn pointerEnter(_: ?*anyopaque, _: ?*c.struct_wl_pointer, serial: u32, surface: ?*c.struct_wl_surface, x: i32, y: i32) callconv(.c) void {
    leavePointer();

    const s = state();
    s.pointer_focus = find(surface);
    s.pointer_serial = serial;
    s.position = .{ .x = @as(f32, @floatFromInt(x)) / 256, .y = @as(f32, @floatFromInt(y)) / 256 };
    if (Popup.pointerEnter(surface, s.position.x, s.position.y, serial)) return;
    pointerEvent(n.UHDK_EVENT_POINTER_ENTER, 0, false, .{ .x = 0, .y = 0 });
    if (s.pointer_focus) |w| _ = cursor(w, w.cursor);
}

fn pointerLeave(_: ?*anyopaque, _: ?*c.struct_wl_pointer, _: u32, _: ?*c.struct_wl_surface) callconv(.c) void {
    leavePointer();
}

fn leavePointer() void {
    Popup.pointerLeave();

    const s = state();
    normal(n.UHDK_CYCLE_CAPTURE_LOST);
    pointerEvent(n.UHDK_EVENT_POINTER_LEAVE, 0, false, .{ .x = 0, .y = 0 });
    s.pointer_focus = null;
    s.buttons = 0;
    s.pointer_serial = 0;
    s.scrolling = false;
    s.axis = .{ .x = 0, .y = 0 };
    s.wheel = .{ .x = 0, .y = 0 };
    s.axis_stop = false;
    s.last_click_button = 0;
}

fn motion(_: ?*anyopaque, _: ?*c.struct_wl_pointer, _: u32, x: i32, y: i32) callconv(.c) void {
    const s = state();
    const previous = s.position;
    s.position = .{ .x = @as(f32, @floatFromInt(x)) / 256, .y = @as(f32, @floatFromInt(y)) / 256 };
    if (Popup.active()) {
        Popup.motion(s.position.x, s.position.y);
        return;
    }

    pointerEvent(n.UHDK_EVENT_POINTER_MOVE, 0, false, .{ .x = s.position.x - previous.x, .y = s.position.y - previous.y });
}

fn button(_: ?*anyopaque, _: ?*c.struct_wl_pointer, serial: u32, _: u32, code: u32, pressed: u32) callconv(.c) void {
    const s = state();
    provenance(serial);

    const mapped: u32 = switch (code) {
        0x110 => n.UHDK_BUTTON_PRIMARY,
        0x111 => n.UHDK_BUTTON_SECONDARY,
        0x112 => n.UHDK_BUTTON_MIDDLE,
        0x113, 0x116 => n.UHDK_BUTTON_BACK,
        0x114, 0x115 => n.UHDK_BUTTON_FORWARD,
        else => 0,
    };

    if (mapped == 0) return;
    const mask = @as(u32, 1) << @intCast(mapped);
    if (Popup.active()) {
        if (pressed != 0) s.popup_buttons |= mask else s.popup_buttons &= ~mask;
        Popup.button(code, pressed != 0, serial);
        return;
    }

    if (pressed == 0 and s.popup_buttons & mask != 0) {
        s.popup_buttons &= ~mask;
        return;
    }

    if (pressed != 0) popupTrigger(s.pointer_focus, serial);

    if (pressed != 0) {
        s.buttons |= mask;

        const now = runtime.now(backend().app.io);
        const dx = s.position.x - s.last_click_position.x;
        const dy = s.position.y - s.last_click_position.y;
        const repeated_click = s.last_click_button == mapped and
            now -| s.last_click_time <= 500 * std.time.ns_per_ms and
            dx * dx + dy * dy <= 25;
        s.click_count = if (repeated_click) @min(3, s.click_count + 1) else 1;
        s.last_click_time = now;
        s.last_click_button = mapped;
        s.last_click_position = s.position;
    } else s.buttons &= ~mask;
    pointerEvent(n.UHDK_EVENT_POINTER_BUTTON, mapped, pressed != 0, .{ .x = 0, .y = 0 });
    if (s.buttons == 0 and s.pointer_mode == n.UHDK_POINTER_CAPTURE) normal(n.UHDK_CYCLE_COMPLETED);
}

fn axis(_: ?*anyopaque, _: ?*c.struct_wl_pointer, _: u32, which: u32, value: i32) callconv(.c) void {
    const v: f32 = @as(f32, @floatFromInt(value)) / 256;
    if (which == c.WL_POINTER_AXIS_VERTICAL_SCROLL) state().axis.y += v else state().axis.x += v;
}

fn axisSource(_: ?*anyopaque, _: ?*c.struct_wl_pointer, source: u32) callconv(.c) void {
    state().axis_source = source;
}

fn axisStop(_: ?*anyopaque, _: ?*c.struct_wl_pointer, _: u32, _: u32) callconv(.c) void {
    state().axis_stop = true;
}

fn axisDiscrete(_: ?*anyopaque, _: ?*c.struct_wl_pointer, which: u32, value: i32) callconv(.c) void {
    if (c.wl_pointer_get_version(state().pointer) >= 8) return;
    if (which == c.WL_POINTER_AXIS_VERTICAL_SCROLL) state().wheel.y += @floatFromInt(value) else state().wheel.x += @floatFromInt(value);
}

fn axis120(_: ?*anyopaque, _: ?*c.struct_wl_pointer, which: u32, value: i32) callconv(.c) void {
    const amount = @as(f32, @floatFromInt(value)) / 120;
    if (which == c.WL_POINTER_AXIS_VERTICAL_SCROLL) {
        state().wheel.y += amount;
    } else {
        state().wheel.x += amount;
    }
}

fn frame(_: ?*anyopaque, _: ?*c.struct_wl_pointer) callconv(.c) void {
    const s = state();
    defer {
        s.axis = .{ .x = 0, .y = 0 };
        s.wheel = .{ .x = 0, .y = 0 };
        s.axis_stop = false;
    }

    if (Popup.active()) {
        const delta = if (s.wheel.y != 0) s.wheel.y * 26 else s.axis.y;
        if (delta != 0) Popup.scroll(delta);
        return;
    }

    const w = s.pointer_focus orelse return;
    const discrete = s.axis_source == c.WL_POINTER_AXIS_SOURCE_WHEEL or s.axis_source == c.WL_POINTER_AXIS_SOURCE_WHEEL_TILT;
    const has_wheel = s.wheel.x != 0 or s.wheel.y != 0;
    if (s.axis.x == 0 and s.axis.y == 0 and !has_wheel and !s.axis_stop) return;

    var e = std.mem.zeroes(n.z_event);
    e.type = n.UHDK_EVENT_SCROLL;
    e.input_id = id();
    e.data.scroll = .{
        .position = s.position,
        .delta = if (has_wheel) s.wheel else s.axis,
        .unit = if (has_wheel) n.UHDK_SCROLL_LINES else n.UHDK_SCROLL_LOGICAL_PIXELS,
        .phase = if (discrete)
            n.UHDK_SCROLL_DISCRETE
        else if (s.axis_stop)
            n.UHDK_SCROLL_END
        else if (!s.scrolling)
            n.UHDK_SCROLL_BEGIN
        else
            n.UHDK_SCROLL_UPDATE,
        .modifiers = s.modifiers,
        .momentum = 0,
    };

    s.scrolling = !discrete and !s.axis_stop;
    send(w, &e);
}

const pointer_listener: c.struct_wl_pointer_listener = .{
    .enter = pointerEnter,
    .leave = pointerLeave,
    .motion = motion,
    .button = button,
    .axis = axis,
    .frame = frame,
    .axis_source = axisSource,
    .axis_stop = axisStop,
    .axis_discrete = axisDiscrete,
    .axis_value120 = axis120,
    .axis_relative_direction = null,
};

pub fn cursor(w: *native.Window, shape: u32) u32 {
    w.cursor = shape;

    const s = state();
    if (shape != n.UHDK_CURSOR_HIDDEN and s.cursor_device == null) return n.UHDK_STATUS_UNSUPPORTED;
    if (s.pointer_focus != w) return abi.OK;
    if (shape == n.UHDK_CURSOR_HIDDEN) {
        c.wl_pointer_set_cursor(s.pointer, s.pointer_serial, null, 0, 0);
        return abi.OK;
    }

    if (s.cursor_device == null) return n.UHDK_STATUS_UNSUPPORTED;

    const shapes = [_]u32{
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_DEFAULT,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_TEXT,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_CROSSHAIR,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_POINTER,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_EW_RESIZE,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_NS_RESIZE,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_NWSE_RESIZE,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_NESW_RESIZE,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_MOVE,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_NOT_ALLOWED,
        c.WP_CURSOR_SHAPE_DEVICE_V1_SHAPE_WAIT,
    };

    c.wp_cursor_shape_device_v1_set_shape(s.cursor_device, s.pointer_serial, shapes[shape]);
    return abi.OK;
}

pub fn pointerMode(w: *native.Window, mode: u32) u32 {
    const s = state();
    if (mode == n.UHDK_POINTER_NORMAL) {
        release(w, n.UHDK_CYCLE_CAPTURE_RELEASED);
        return abi.OK;
    }

    if (s.mode_window == w and (s.pointer_mode == mode or (mode == n.UHDK_POINTER_CONFINED and s.confined != null))) {
        return abi.OK;
    }
    if (mode == n.UHDK_POINTER_CAPTURE and (s.pointer_focus != w or s.buttons == 0)) return abi.UNAVAILABLE;
    if (mode == n.UHDK_POINTER_CONFINED) {
        if (s.constraints == null or s.pointer == null) return n.UHDK_STATUS_UNSUPPORTED;
        if (s.key_focus != w or s.pointer_focus != w or !w.want_visible or s.position.x < 0 or s.position.y < 0 or s.position.x >= @as(f32, @floatFromInt(w.width)) or s.position.y >= @as(f32, @floatFromInt(w.height))) {
            return abi.UNAVAILABLE;
        }

        const constraint = c.zwp_pointer_constraints_v1_confine_pointer(
            s.constraints,
            w.surface,
            s.pointer,
            null, // The complete surface input region follows content resizes.
            c.ZWP_POINTER_CONSTRAINTS_V1_LIFETIME_ONESHOT,
        ) orelse return abi.OOM;
        normal(n.UHDK_CYCLE_CAPTURE_RELEASED);
        s.mode_window = w;
        s.confined = constraint;
        _ = c.zwp_confined_pointer_v1_add_listener(constraint, &confined_listener, null);
        return abi.OK; // Only the compositor's confined event confirms activation.
    }

    normal(n.UHDK_CYCLE_CAPTURE_RELEASED);
    s.mode_window = w;
    s.pointer_mode = mode;
    modeEvent(w, mode, n.UHDK_CYCLE_CAPTURE_RELEASED);
    return abi.OK;
}

fn modeEvent(w: *native.Window, mode: u32, reason: n.uhdk_cycle_end_reason) void {
    var e = std.mem.zeroes(n.z_event);
    e.type = n.UHDK_EVENT_POINTER_MODE_CHANGED;
    e.data.pointer_mode = mode;
    e.cycle_end_reason = reason;
    send(w, &e);
}

fn normal(reason: n.uhdk_cycle_end_reason) void {
    const s = state();
    const w = s.mode_window orelse return;
    if (s.confined != null) c.zwp_confined_pointer_v1_destroy(s.confined);
    s.confined = null;
    s.mode_window = null;
    s.pointer_mode = n.UHDK_POINTER_NORMAL;
    modeEvent(w, n.UHDK_POINTER_NORMAL, reason);
}

pub fn release(w: *native.Window, reason: n.uhdk_cycle_end_reason) void {
    if (state().mode_window == w) normal(reason);
}

fn confined(_: ?*anyopaque, object: ?*c.struct_zwp_confined_pointer_v1) callconv(.c) void {
    const s = state();
    if (object != s.confined) return;
    const w = s.mode_window orelse return;
    if (s.pointer_mode == n.UHDK_POINTER_CONFINED) return;
    s.pointer_mode = n.UHDK_POINTER_CONFINED;
    modeEvent(w, n.UHDK_POINTER_CONFINED, n.UHDK_CYCLE_COMPLETED);
}

fn unconfined(_: ?*anyopaque, object: ?*c.struct_zwp_confined_pointer_v1) callconv(.c) void {
    if (object == state().confined) normal(n.UHDK_CYCLE_CAPTURE_LOST);
}

const confined_listener: c.struct_zwp_confined_pointer_v1_listener = .{
    .confined = confined,
    .unconfined = unconfined,
};

fn popupTrigger(w: ?*native.Window, serial: u32) void {
    const s = state();
    s.popup_window = w;
    s.popup_serial = serial;
    s.popup_time = runtime.now(backend().app.io);
}

pub fn beginPopup() void {
    normal(n.UHDK_CYCLE_CAPTURE_LOST);
    state().buttons = 0;
    state().scrolling = false;
}

pub fn clearPopupTrigger(w: *native.Window) void {
    if (state().popup_window == w) {
        state().popup_window = null;
        state().popup_serial = 0;
    }
}

pub fn forget(w: *native.Window) void {
    release(w, n.UHDK_CYCLE_CANCELLED);
    clearPopupTrigger(w);
    if (state().key_focus == w) leaveKeyboard();
    if (state().pointer_focus == w) leavePointer();
    Text.forget(w);
}

pub fn remove(name: u32) void {
    if (name == state().seat_name) releaseSeat();
    if (state().constraints != null and name == state().constraints_name) {
        if (state().confined != null) normal(n.UHDK_CYCLE_CAPTURE_LOST);
        c.zwp_pointer_constraints_v1_destroy(state().constraints);
        state().constraints = null;
        state().constraints_name = 0;
        setup();
    }
}

fn releaseSeat() void {
    Popup.deinit();
    state().popup_serial = 0;
    state().popup_window = null;
    Data.releaseSeat();

    const s = state();
    if (s.key_sync != null) c.wl_callback_destroy(s.key_sync);
    s.key_sync = null;
    leaveKeyboard();
    leavePointer();
    if (s.text_focus) |w| Text.forget(w);
    if (s.text_input != null) c.zwp_text_input_v3_destroy(s.text_input);
    if (s.cursor_device != null) c.wp_cursor_shape_device_v1_destroy(s.cursor_device);
    if (s.keyboard != null) c.wl_keyboard_release(s.keyboard);
    if (s.pointer != null) c.wl_pointer_release(s.pointer);
    if (s.seat != null) c.wl_seat_release(s.seat);
    s.text_input = null;
    s.cursor_device = null;
    s.keyboard = null;
    s.pointer = null;
    s.seat = null;
    setup();
}

pub fn deinit() void {
    const s = state();
    releaseSeat();
    if (s.text_manager != null) c.zwp_text_input_manager_v3_destroy(s.text_manager);
    if (s.cursor_manager != null) c.wp_cursor_shape_manager_v1_destroy(s.cursor_manager);
    if (s.constraints != null) c.zwp_pointer_constraints_v1_destroy(s.constraints);
    if (s.compose != null) c.z_xkb_compose_state_unref.?(s.compose);
    if (s.compose_table != null) c.z_xkb_compose_table_unref.?(s.compose_table);
    if (s.state != null) c.z_xkb_state_unref.?(s.state);
    if (s.keymap != null) c.z_xkb_keymap_unref.?(s.keymap);
    if (s.context != null) c.z_xkb_context_unref.?(s.context);
}
