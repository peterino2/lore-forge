//! Fixed 16px menu font and a clipped, opaque software canvas. The packed glyphs
//! decode directly from embedded data without allocation, GPU work, or a parser.
const std = @import("std");
const data = @embedFile("font/roboto-16.fontatlas");
fn word(offset: usize) u16 {
    return std.mem.readInt(u16, data[offset..][0..2], .little);
}

const count = word(4);
const fallback = word(6);
const Glyph = struct {
    offset: usize,
    packed_size: usize,
    width: u8,
    height: u8,
    x: i8,
    y: i8,
    advance: u8,
};

fn record(index: usize) Glyph {
    const offset = 8 + index * 12;
    return .{
        .offset = word(offset + 2),
        .packed_size = word(offset + 4),
        .width = data[offset + 6],
        .height = data[offset + 7],
        .x = @bitCast(data[offset + 8]),
        .y = @bitCast(data[offset + 9]),
        .advance = data[offset + 10],
    };
}

fn glyph(codepoint: u21) Glyph {
    var lo: usize = 0;
    var hi: usize = count;
    if (codepoint <= std.math.maxInt(u16)) {
        while (lo < hi) {
            const mid = (lo + hi) / 2;
            const key = word(8 + mid * 12);
            if (key < codepoint) lo = mid + 1 else hi = mid;
        }

        if (lo < count and word(8 + lo * 12) == codepoint) return record(lo);
    }

    return record(fallback);
}

pub fn width(text: []const u8) i32 {
    var it = std.unicode.Utf8View.initUnchecked(text).iterator();
    var result: i32 = 0;
    while (it.nextCodepoint()) |cp| {
        result += glyph(cp).advance;
        if (result >= 1024) break; // Menus constrain/ellipsize long labels.
    }

    return result;
}

pub const Canvas = struct {
    pixels: []u32,
    width: i32,
    height: i32,
    scale: i32,
    pub fn rect(self: Canvas, x: i32, y: i32, w: i32, h: i32, color: u32) void {
        const x0 = std.math.clamp(x, 0, self.width) * self.scale;
        const y0 = std.math.clamp(y, 0, self.height) * self.scale;
        const x1 = std.math.clamp(x + w, 0, self.width) * self.scale;
        const y1 = std.math.clamp(y + h, 0, self.height) * self.scale;
        if (x1 <= x0 or y1 <= y0) return;

        var row = y0;
        while (row < y1) : (row += 1) {
            const offset: usize = @intCast(row * self.width * self.scale);
            @memset(self.pixels[offset + @as(usize, @intCast(x0)) .. offset + @as(usize, @intCast(x1))], color | 0xff000000);
        }
    }

    fn pixel(self: Canvas, x: i32, y: i32, color: u32, alpha: u32) void {
        if (x < 0 or y < 0 or x >= self.width or y >= self.height or alpha == 0) return;

        const index: usize = @intCast((y * self.width * self.scale + x) * self.scale);
        const background = self.pixels[index];
        var blended: u32 = 0xff000000;
        inline for (.{ 0, 8, 16 }) |shift| {
            blended |= ((((color >> shift) & 255) * alpha + ((background >> shift) & 255) * (255 - alpha) + 127) / 255) << shift;
        }

        self.rect(x, y, 1, 1, blended);
    }

    fn drawGlyph(self: Canvas, value: Glyph, x: i32, baseline: i32, color: u32) void {
        if (value.width == 0) return;

        const encoded = data[value.offset..][0..value.packed_size];
        const pixel_count: usize = @as(usize, value.width) * value.height;
        var byte_index: usize = 0;
        var pixel_index: usize = 0;
        while (byte_index < encoded.len and pixel_index < pixel_count) {
            const control = encoded[byte_index];
            byte_index += 1;

            const run: usize = @as(usize, control & 0x7f) + 1;
            if (control & 0x80 != 0) {
                pixel_index += run * 2;
                continue;
            }

            for (encoded[byte_index..][0..run]) |pair| {
                inline for (.{ pair & 0x0f, pair >> 4 }) |coverage| {
                    if (pixel_index < pixel_count and coverage != 0) {
                        const column = pixel_index % value.width;
                        const row = pixel_index / value.width;
                        self.pixel(x + value.x + @as(i32, @intCast(column)), baseline + value.y + @as(i32, @intCast(row)), color, @as(u32, coverage) * 17);
                    }

                    pixel_index += 1;
                }
            }

            byte_index += run;
        }
    }

    pub fn text(self: Canvas, value: []const u8, x: i32, baseline: i32, limit: i32, color: u32) void {
        var it = std.unicode.Utf8View.initUnchecked(value).iterator();
        var cursor = x;
        const ellipsis = glyph(0x2026);
        const clipped = width(value) > limit;
        while (it.nextCodepoint()) |cp| {
            const g = glyph(cp);
            if (cursor + g.advance > x + limit - (if (clipped) @as(i32, ellipsis.advance) else 0)) {
                if (limit >= ellipsis.advance) self.drawGlyph(ellipsis, cursor, baseline, color);
                return;
            }

            self.drawGlyph(g, cursor, baseline, color);
            cursor += g.advance;
        }
    }
};

test "bitmap bounds, coverage and clipping" {
    try std.testing.expectEqualStrings("FAP1", data[0..4]);
    try std.testing.expect(fallback < count);

    var previous: u16 = 0;
    for (0..count) |i| {
        const cp = word(8 + i * 12);
        try std.testing.expect(cp > previous);
        previous = cp;

        const g = glyph(@intCast(cp));
        try std.testing.expect(g.offset + g.packed_size <= data.len);

        var input: usize = 0;
        var decoded_bytes: usize = 0;
        while (input < g.packed_size) {
            const control = data[g.offset + input];
            input += 1;

            const run: usize = @as(usize, control & 0x7f) + 1;
            decoded_bytes += run;
            if (control & 0x80 == 0) input += run;
            try std.testing.expect(input <= g.packed_size);
        }

        try std.testing.expectEqual((@as(usize, g.width) * g.height + 1) / 2, decoded_bytes);
    }

    try std.testing.expectEqual(@as(u16, '~'), previous);
    try std.testing.expectEqual(width("?"), width("漢"));

    var pixels: [64 * 32]u32 = @splat(0xff000000);
    const canvas: Canvas = .{ .pixels = &pixels, .width = 64, .height = 32, .scale = 1 };
    canvas.text("Roboto café", -2, 17, 60, 0xffffff);
    try std.testing.expect(!std.mem.allEqual(u32, &pixels, 0xff000000));
    canvas.rect(-100, -100, 500, 500, 0x123456);
    try std.testing.expect(std.mem.allEqual(u32, &pixels, 0xff123456));
}
