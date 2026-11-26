//! UHDK-owned scratch arena and supporting paged storage.
//! Derived from RibtechEngine lib/p2 at 39697f9afba2933f92361586bf8802c22dfbe709.
//! Maintained as part of UHDK; this is not a vendored dependency.

const std = @import("std");

pub const PoolStatistics = struct {
    statName: []const u8,
    instanceCount: usize,
    memoryReserved: usize,
    memoryUsed: usize,
};

// mutex based, fast bump-only allocator
pub const BumpArena = struct {
    const PageSize = 8192 * 2;
    const SmallAllocPages = PagedVectorAdvanced([PageSize]u8, 1);

    smallBumpOffset: usize = 0,
    pageIndex: usize = 0,

    allocatedBytes: usize = 0,
    allocCount: usize = 0,

    backing: std.mem.Allocator,
    io_context: std.Io,
    small: SmallAllocPages,
    large: std.heap.ArenaAllocator,
    mutex: std.Io.Mutex,

    pub var vtable: std.mem.Allocator.VTable = .{
        .alloc = alloc,
        .free = free,
        .resize = resize,
        .remap = std.mem.Allocator.noRemap,
    };

    pub fn usage(self: *@This()) usize {
        return self.allocatedBytes;
    }

    pub fn getStatistics(self: *@This()) PoolStatistics {
        return .{
            .statName = "BumpArena",
            .instanceCount = self.allocCount,
            .memoryReserved = self.small.pages.items.len * PageSize +
                self.small.pages.capacity * @sizeOf(usize) +
                self.large.queryCapacity(),
            .memoryUsed = self.allocatedBytes,
        };
    }

    pub fn init(backing: std.mem.Allocator, io_context: std.Io) !@This() {
        return .{
            .backing = backing,
            .io_context = io_context,
            .small = try SmallAllocPages.init(backing),
            .large = std.heap.ArenaAllocator.init(backing),
            .mutex = .init,
        };
    }

    pub fn io(self: *const @This()) std.Io {
        return self.io_context;
    }

    pub fn deinit(self: *@This()) void {
        self.mutex.lockUncancelable(self.io());
        defer self.mutex.unlock(self.io());
        self.small.deinit(self.backing);
        self.large.deinit();
    }

    pub fn alloc(ctx: *anyopaque, len: usize, ptr_align: std.mem.Alignment, ret_addr: usize) ?[*]u8 {
        const self: *@This() = @ptrCast(@alignCast(ctx));
        self.mutex.lockUncancelable(self.io());
        defer self.mutex.unlock(self.io());

        const alignment = ptr_align.toByteUnits();
        const result: [*]u8 = if (len > 4096 or alignment > 8) result: {
            break :result self.largeAllocator().rawAlloc(len, ptr_align, ret_addr) orelse return null;
        } else result: {
            var offset = std.mem.alignForward(usize, self.smallBumpOffset, alignment);
            if (offset + len > PageSize) {
                // The first page exists at init; materialize its logical entry
                // before advancing. append is transactional on allocation failure.
                if (self.small.pages.items[0].len == 0) self.small.pages.items[0].len = 1;
                self.small.append(self.backing, undefined) catch return null;
                self.pageIndex += 1;
                offset = 0;
            }

            const memory = self.small.getMutable(self.pageIndex)[offset .. offset + len];
            self.smallBumpOffset = offset + len;
            break :result memory.ptr;
        };

        self.allocatedBytes += len;
        self.allocCount += 1;
        return result;
    }

    inline fn largeAllocator(self: *@This()) std.mem.Allocator {
        return self.large.allocator();
    }

    pub fn free(ctx: *anyopaque, buf: []u8, buf_align: std.mem.Alignment, ret_addr: usize) void {
        // it's a bump allocator, it does nothing on free.
        _ = ctx;
        _ = buf;
        _ = buf_align;
        _ = ret_addr;
    }

    // do not support resize in place.
    pub fn resize(ctx: *anyopaque, buf: []u8, buf_align: std.mem.Alignment, new_len: usize, ret_addr: usize) bool {
        _ = ctx;
        _ = buf;
        _ = buf_align;
        _ = new_len;
        _ = ret_addr;

        return false;
    }

    pub fn allocator(self: *@This()) std.mem.Allocator {
        return .{ .ptr = self, .vtable = &vtable };
    }

    pub fn reset(self: *@This()) void {
        self.mutex.lockUncancelable(self.io());
        defer self.mutex.unlock(self.io());

        _ = self.large.reset(.free_all);
        self.small.reset(self.backing);
        self.smallBumpOffset = 0;
        self.pageIndex = 0;
        self.allocatedBytes = 0;
        self.allocCount = 0;
    }
};

// it's like an normal vector/ arraylist except it never invalidates old pointers.
// and never causes re-allocations. (excepting in the control block, which is just a vector of things)
//
// It is implemented with a control block which which contains a list of pages.
// these pages contain the actual memory of the vector.
//
// it has a growth factor, which can be configured.
//
// use cases:
//
// - this is highly performant for cases where
// - YOU WANT generally fast insertion time
// - YOU WANT fast random access time
// - YOU WANT cache-coherent and efficient linear iteration
// - YOU WANT to retain pointers across operations
// - YOU WANT to avoid reallocations (eg. if the data set is remarkably big)
// - YOU KNOW that you have linear growth factors and exponential growth is overkill.
//
// great for:
// - event logging.
// - output buffering.
// - recording timelines.

pub fn PagedVectorAdvanced(comptime T: type, comptime growth: usize) type {
    return struct {
        const Page = struct {
            data: [growth]T align(8) = undefined,
            len: u32 = 0,
        };

        pages: std.ArrayListUnmanaged(*Page) = .empty,
        currentPageId: usize = 0,
        head: *T,

        pub fn init(allocator: std.mem.Allocator) !@This() {
            var rv = @This(){
                .head = undefined,
            };

            const page = try allocator.create(Page);
            errdefer allocator.destroy(page);
            page.* = .{};
            try rv.pages.append(allocator, page);
            rv.head = &rv.pages.items[0].data[0];
            return rv;
        }

        pub fn capacity(self: @This()) usize {
            return self.pages.items.len * growth;
        }

        pub fn len(self: @This()) usize {
            return (self.currentPageId) * growth + self.currentPage().len;
        }

        pub fn getStatistics(self: *const @This()) PoolStatistics {
            return .{
                .statName = "PagedVector",
                .instanceCount = self.len(),
                .memoryReserved = self.pages.items.len * @sizeOf(Page) +
                    self.pages.capacity * @sizeOf(*Page),
                .memoryUsed = self.len() * @sizeOf(T),
            };
        }

        pub fn deinit(self: *@This(), allocator: std.mem.Allocator) void {
            for (self.pages.items) |page| {
                allocator.destroy(page);
            }

            self.pages.deinit(allocator);
        }

        fn maybeExpand(self: *@This(), allocator: std.mem.Allocator) !void {
            if (self.currentPageId == self.pages.items.len - 1) {
                const page = try allocator.create(Page);
                errdefer allocator.destroy(page);
                page.* = .{};
                try self.pages.append(allocator, page);
                self.currentPageId = self.pages.items.len - 1;
            } else {
                self.currentPageId += 1;
            }
        }

        // Retain pages; no live element survives reset.
        pub fn reset(self: *@This(), allocator: std.mem.Allocator) void {
            _ = allocator;
            for (self.pages.items) |page| page.len = 0;
            self.currentPageId = 0;
            self.head = &self.pages.items[0].data[0];
        }

        pub fn append(self: *@This(), allocator: std.mem.Allocator, value: T) !void {
            if (self.currentPage().len == growth) try self.maybeExpand(allocator);

            const page = self.currentPage();
            self.head = &page.data[page.len];
            self.head.* = value;
            page.len += 1;
        }

        pub fn appendSlice(self: *@This(), allocator: std.mem.Allocator, slice: []const T) !void {
            for (slice) |value| {
                try self.append(allocator, value);
            }
        }

        pub fn getMutable(self: *@This(), index: usize) *T {
            const pageIndex = std.math.divFloor(usize, index, growth) catch unreachable;
            return &self.pages.items[pageIndex].data[index % growth];
        }

        pub fn get(self: @This(), index: usize) *const T {
            const pageIndex = std.math.divFloor(usize, index, growth) catch unreachable;
            return &self.pages.items[pageIndex].data[index % growth];
        }

        // swaps the element at the index with the element currently pointed to by head
        // then pops back the head, shrinking length by 1
        //
        // Efficient removal of an element at an index but does not preserve order.
        pub fn swapRemove(self: *@This(), index: usize) void {
            const ptr = self.getMutable(index);
            ptr.* = self.head.*;
            _ = try self.pop();
        }

        fn currentPage(self: @This()) *Page {
            return self.pages.items[self.currentPageId];
        }

        // // retrieves a value, shrinking length by 1
        pub fn pop(self: *@This()) !T {
            const rv = self.head.*;
            var page = self.currentPage();
            page.len -= 1;
            if (page.len < 1) {
                page.len = 0;
                self.currentPageId -= 1;
            }

            self.head = &self.currentPage().data[self.currentPage().len - 1];
            return rv;
        }
    };
}

test "paged storage preserves values and pointers across growth, removal and reset" {
    const gpa = std.testing.allocator;
    var vector = try PagedVectorAdvanced(u32, 4).init(gpa);
    defer vector.deinit(gpa);

    try vector.append(gpa, 0);
    const first = vector.get(0);
    for (1..13) |i| try vector.append(gpa, @intCast(i));
    try std.testing.expect(first == vector.get(0));
    for (0..13) |i| try std.testing.expectEqual(@as(u32, @intCast(i)), vector.get(i).*);

    // Remove across a page boundary, checking values rather than page layout.
    try std.testing.expectEqual(@as(u32, 12), try vector.pop());
    vector.swapRemove(1);
    try std.testing.expectEqual(@as(u32, 11), vector.get(1).*);
    try std.testing.expectEqual(@as(usize, 11), vector.len());
    try std.testing.expectEqual(@as(u32, 0), first.*);

    vector.reset(gpa);
    try std.testing.expectEqual(@as(usize, 0), vector.len());
    for (0..13) |_| try vector.append(gpa, 42);
    for (0..13) |i| try std.testing.expectEqual(@as(u32, 42), vector.get(i).*);
}

fn exercise(gpa: std.mem.Allocator) !void {
    var arena = try BumpArena.init(gpa, std.testing.io);
    defer arena.deinit();

    const a = arena.allocator();
    const first = try a.alloc(u8, 4096);
    @memset(first, 17);
    _ = try a.alloc(u8, 4096);
    _ = try a.alloc(u8, 4096);
    _ = try a.alloc(u8, 4093);

    // Alignment rounding takes this allocation across the first page boundary.
    const aligned = try a.create(u64);
    aligned.* = 0x12345678;
    try std.testing.expectEqual(@as(usize, 0), @intFromPtr(aligned) % @alignOf(u64));

    const OverAligned = struct { value: u8 align(256) };
    const over = try a.create(OverAligned);
    over.* = .{ .value = 42 };
    try std.testing.expectEqual(@as(usize, 0), @intFromPtr(over) % 256);

    const large = try a.alloc(u8, 20000);
    @memset(large, 29);
    for (first) |v| try std.testing.expectEqual(@as(u8, 17), v);
    try std.testing.expectEqual(@as(u64, 0x12345678), aligned.*);
    arena.reset();
    try std.testing.expectEqual(@as(usize, 0), arena.usage());

    const reused = try a.alloc(u8, 4096);
    @memset(reused, 31);
    for (0..12) |_| _ = try a.alloc(u8, 4096);
    arena.reset();
    for (0..12) |_| _ = try a.alloc(u8, 4096);
}

test "bump arena alignment page rollover reuse and all allocation failures" {
    try std.testing.checkAllAllocationFailures(std.testing.allocator, exercise, .{});
}

test "bump arena failed page allocation can be retried" {
    var failing = std.testing.FailingAllocator.init(std.testing.allocator, .{});
    var arena = try BumpArena.init(failing.allocator(), std.testing.io);
    defer arena.deinit();

    const a = arena.allocator();
    for (0..4) |_| _ = try a.alloc(u8, 4096);

    const before = arena.usage();
    failing.fail_index = failing.alloc_index;
    try std.testing.expectError(error.OutOfMemory, a.alloc(u8, 4096));
    try std.testing.expectEqual(before, arena.usage());
    failing.fail_index = std.math.maxInt(usize);

    const memory = try a.alloc(u8, 4096);
    @memset(memory, 7);
    try std.testing.expectEqual(before + 4096, arena.usage());
}
