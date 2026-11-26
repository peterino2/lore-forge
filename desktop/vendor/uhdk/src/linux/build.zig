const std = @import("std");

pub fn configure(b: *std.Build, module: *std.Build.Module, target: std.Build.ResolvedTarget, optimize: std.lang.Optimize) void {
    const bindings = b.addTranslateC(.{
        .root_source_file = b.path("src/linux/bindings.h"),
        .target = target,
        .optimize = optimize,
    });

    for ([_][]const u8{
        "src/linux",
        "src/linux/vendor/wayland",
        "src/linux/vendor",
        "src/linux/vendor/dbus",
        "src/linux/vendor/khronos",
        "src/linux/protocols/generated",
    }) |path| {
        bindings.addIncludePath(b.path(path));
        module.addIncludePath(b.path(path));
    }

    module.addImport("linux_c", bindings.createModule());
    module.addCSourceFile(.{
        .file = b.path("src/linux/libraries.c"),
        .flags = &.{ "-std=gnu11", "-Wall", "-Wextra", "-Werror", "-fvisibility=hidden" },
    });

    for ([_][]const u8{
        "wayland",
        "xdg-shell",
        "xdg-decoration-unstable-v1",
        "viewporter",
        "fractional-scale-v1",
        "cursor-shape-v1",
        "pointer-constraints-unstable-v1",
        "tablet-v2",
        "text-input-unstable-v3",
        "xdg-activation-v1",
        "xdg-foreign-unstable-v2",
        "xdg-toplevel-icon-v1",
        "appmenu",
    }) |name| {
        module.addCSourceFile(.{
            .file = b.path(b.fmt("src/linux/protocols/generated/{s}.c", .{name})),
            .flags = &.{
                "-std=c99",
                "-fdata-sections",
            },
        });
    }

    module.linkSystemLibrary("dl", .{});
}
