const std = @import("std");

pub const Command = union(enum) {
    get,
    copy: usize,
    pin: usize,
    remove: usize,
    clean,
    clear,
    help,
    path,
    exit,
    unknown,

    pub fn parse(input: []const u8) Command {
        var words = std.mem.tokenizeAny(u8, input, " \t");
        const name = words.next() orelse return .unknown;
        if (words.next()) |word| {
            const index = std.fmt.parseInt(usize, word, 10) catch return .unknown;
            if (std.mem.eql(u8, name, "get")) return .{ .copy = index };
            if (std.mem.eql(u8, name, "pin")) return .{ .pin = index };
            if (std.mem.eql(u8, name, "remove")) return .{ .remove = index };
            return .unknown;
        }
        inline for (.{ "get", "clean", "clear", "help", "path", "exit" }) |simple| {
            if (std.mem.eql(u8, name, simple)) return @field(Command, simple);
        }
        return .unknown;
    }
};
