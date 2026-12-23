const std = @import("std");

pub const ClipboardType = enum { text, image, file, url, color };

pub const ClipboardContent = struct {
    content: []const u8,
    type: ClipboardType,
    /// File holding the formatted versions of the text.
    rich: ?[]const u8 = null,
    /// Copied on another device, through Universal Clipboard.
    remote: bool = false,
};

/// A file entry holds every copied path. NUL is the one byte a path cannot contain.
pub const path_separator = 0;

pub fn classify(content: []const u8) ClipboardType {
    return if (isUrl(content)) .url else if (isColorValue(content)) .color else .text;
}

pub fn isUrl(content: []const u8) bool {
    if (std.mem.indexOfAny(u8, content, " \t\r\n") != null) return false;
    for ([_][]const u8{ "http://", "https://", "ftp://", "ftps://" }) |prefix| {
        if (std.ascii.startsWithIgnoreCase(content, prefix)) return true;
    }
    return false;
}

fn isColorValue(content: []const u8) bool {
    const trimmed = std.mem.trim(u8, content, " \t\r\n");
    if (trimmed.len == 0) return false;
    if (trimmed[0] == '#') {
        const hex = trimmed[1..];
        if (hex.len != 3 and hex.len != 6 and hex.len != 8) return false;
        for (hex) |c| {
            if (!std.ascii.isHex(c)) return false;
        }
        return true;
    }
    if (std.mem.indexOfScalar(u8, trimmed, ')') != trimmed.len - 1) return false;
    for ([_][]const u8{ "rgb(", "rgba(", "hsl(", "hsla(" }) |prefix| {
        if (std.mem.startsWith(u8, trimmed, prefix)) return true;
    }
    return false;
}

test "content is classified by its whole value" {
    const cases = [_]struct { []const u8, ClipboardType }{
        .{ "https://example.com", .url },
        .{ "HTTPS://example.com", .url },
        .{ "https://example.com is down", .text },
        .{ "#ff00ff", .color },
        .{ "#nothex", .text },
        .{ "rgb(1, 2, 3)", .color },
        .{ "rgb(1, 2, 3) and hsl(1, 2%, 3%)", .text },
        .{ "text \n", .text },
    };
    for (cases) |case| try std.testing.expectEqual(case[1], classify(case[0]));
}
