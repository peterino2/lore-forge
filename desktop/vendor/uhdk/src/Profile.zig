//! Optional compile-time instrumentation, disabled by default.
const std = @import("std");
const builtin = @import("builtin");
pub const enabled = @import("profile_options").enabled;
const verify_stack_order = builtin.mode == .debug or builtin.mode == .safe;

// Tracy 0.14.1 C ABI with TRACY_ON_DEMAND; the consumer supplies the client.
// No C header translation or references to Tracy symbols in disabled builds.
const SourceLocation = extern struct {
    name: [*:0]const u8,
    function: [*:0]const u8,
    file: [*:0]const u8,
    line: u32,
    color: u32 = 0,
};

const Token = extern struct {
    id: u32 = 0,
    active: i32 = 0,
    connection: u64 = 0,
};

extern fn ___tracy_emit_zone_begin(source: *const SourceLocation, active: i32) Token;
extern fn ___tracy_emit_zone_end(zone: Token) void;
extern fn ___tracy_emit_frame_mark(name: ?[*:0]const u8) void;
extern fn ___tracy_set_thread_name(name: [*:0]const u8) void;

threadlocal var stack_depth: usize = 0;

pub const Zone = if (enabled) struct {
    token: Token,
    depth: if (verify_stack_order) usize else void,
    owner: if (verify_stack_order) std.Thread.Id else void,

    pub inline fn end(self: @This()) void {
        if (verify_stack_order) {
            std.debug.assert(self.owner == std.Thread.getCurrentId());
            std.debug.assert(self.depth == stack_depth);
            stack_depth -= 1;
        }

        if (self.token.active != 0) ___tracy_emit_zone_end(self.token);
    }
} else struct {
    pub inline fn end(_: @This()) void {}
};

// The complete @src() (including column) specializes this type. Mutable static
// storage guarantees a unique address even when two records have equal fields.
// It is initialized at comptime and never rewritten, so threads can share it.
fn StaticSource(comptime source: std.builtin.SourceLocation, comptime name: [:0]const u8) type {
    return struct {
        var location: SourceLocation = .{
            .name = name,
            .function = source.fn_name,
            .file = source.file,
            .line = source.line,
        };
    };
}

pub inline fn begin(comptime source: std.builtin.SourceLocation, comptime name: [:0]const u8) Zone {
    if (!enabled) return .{};

    const Statics = StaticSource(source, name);
    const token = ___tracy_emit_zone_begin(&Statics.location, 1);
    if (verify_stack_order) stack_depth += 1;
    return .{
        // Tracy leaves id/connection unspecified for inactive zones.
        .token = if (token.active != 0) token else .{},
        .depth = if (verify_stack_order) stack_depth else {},
        .owner = if (verify_stack_order) std.Thread.getCurrentId() else {},
    };
}

pub inline fn frame() void {
    if (enabled) ___tracy_emit_frame_mark(null);
}

pub inline fn thread(comptime name: [:0]const u8) void {
    if (enabled) ___tracy_set_thread_name(name);
}

extern fn ___tracy_emit_memory_alloc_named(ptr: *const anyopaque, size: usize, name: [*:0]const u8) void;
extern fn ___tracy_emit_memory_free_named(ptr: *const anyopaque, name: [*:0]const u8) void;

pub inline fn alloc(ptr: *const anyopaque, size: usize, comptime pool: [:0]const u8) void {
    if (enabled) ___tracy_emit_memory_alloc_named(ptr, size, pool);
}

pub inline fn free(ptr: *const anyopaque, comptime pool: [:0]const u8) void {
    if (enabled) ___tracy_emit_memory_free_named(ptr, pool);
}

/// Keep this wrapper alive and at a stable address while its allocator is used.
/// No wrapper or instrumentation overhead when disabled. Tracks backing blocks,
/// not arena suballocations. Thread safety is inherited from the child allocator.
pub fn TrackingAllocator(comptime pool: [:0]const u8) type {
    return struct {
        child: std.mem.Allocator,
        const Self = @This();
        pub fn allocator(self: *Self) std.mem.Allocator {
            if (!enabled) return self.child;
            return .{
                .ptr = self,
                .vtable = &.{
                    .alloc = allocate,
                    .resize = resize,

                    // Let Allocator.realloc use alloc/copy/free. A moving rawRemap
                    // releases the old address before we can report its free, so
                    // another thread could reuse it and emit an out-of-order alloc.
                    .remap = std.mem.Allocator.noRemap,
                    .free = release,
                },
            };
        }

        fn allocate(ctx: *anyopaque, len: usize, alignment: std.mem.Alignment, ret: usize) ?[*]u8 {
            const self: *Self = @ptrCast(@alignCast(ctx));
            const ptr = self.child.rawAlloc(len, alignment, ret) orelse return null;
            alloc(ptr, len, pool);
            return ptr;
        }

        fn resize(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, len: usize, ret: usize) bool {
            const self: *Self = @ptrCast(@alignCast(ctx));
            if (!self.child.rawResize(memory, alignment, len, ret)) return false;

            free(memory.ptr, pool);
            alloc(memory.ptr, len, pool);
            return true;
        }

        fn release(ctx: *anyopaque, memory: []u8, alignment: std.mem.Alignment, ret: usize) void {
            const self: *Self = @ptrCast(@alignCast(ctx));
            free(memory.ptr, pool);
            self.child.rawFree(memory, alignment, ret);
        }
    };
}

var uhdk_allocator: TrackingAllocator("UHDK") = .{ .child = std.heap.smp_allocator };
pub fn allocator() std.mem.Allocator {
    return uhdk_allocator.allocator();
}
