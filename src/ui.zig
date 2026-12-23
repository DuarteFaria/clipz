const std = @import("std");
const manager = @import("manager.zig");
const Command = @import("command.zig").Command;

const clear_screen = "\x1B[2J\x1B[H";

const help =
    \\  get           Show the clipboard history
    \\  get <n>       Copy entry n
    \\  pin <n>       Pin or unpin entry n
    \\  remove <n>    Remove entry n
    \\  clean         Remove every entry, including pins
    \\  clear         Clear the screen
    \\  path          Show where the history is saved
    \\  exit          Quit
    \\
;

pub fn run(clipboard_manager: *manager.ClipboardManager) !void {
    clipboard_manager.entries_changed_callback = onEntriesChanged;
    try clipboard_manager.startMonitoring();

    var buffer: [1024]u8 = undefined;
    var stdin = std.fs.File.stdin().readerStreaming(&buffer);
    std.debug.print(clear_screen ++ "Clipz\n" ++ help, .{});
    while (true) {
        std.debug.print("> ", .{});
        const line = try stdin.interface.takeDelimiter('\n') orelse return;
        if (std.mem.trim(u8, line, " \t\r").len == 0) continue;
        const command = Command.parse(line);
        if (command == .exit) return;
        runCommand(clipboard_manager, command) catch |err| std.debug.print("Failed: {s}\n", .{@errorName(err)});
    }
}

fn runCommand(clipboard_manager: *manager.ClipboardManager, command: Command) !void {
    switch (command) {
        .get => {},
        .copy => |index| try clipboard_manager.selectEntryById(try entryId(clipboard_manager, index), .formatted),
        .pin => |index| _ = try clipboard_manager.togglePinnedById(try entryId(clipboard_manager, index)),
        .remove => |index| try clipboard_manager.removeEntryById(try entryId(clipboard_manager, index)),
        .clean => try clipboard_manager.clean(),
        .clear => return std.debug.print(clear_screen, .{}),
        .path => return std.debug.print("{s}\n", .{clipboard_manager.getPersistencePath()}),
        .help, .unknown => return std.debug.print(help, .{}),
        .exit => unreachable,
    }
    try printEntries(clipboard_manager);
}

/// Entries are numbered from 1 in the order they are printed.
fn entryId(clipboard_manager: *manager.ClipboardManager, index: usize) !u64 {
    var entries = try clipboard_manager.snapshotDisplayEntries(clipboard_manager.allocator);
    defer manager.ClipboardManager.freeDisplayEntriesSnapshot(clipboard_manager.allocator, &entries);
    if (index == 0 or index > entries.items.len) return error.UnknownEntry;
    return entries.items[index - 1].id;
}

fn onEntriesChanged(clipboard_manager: *manager.ClipboardManager) void {
    printEntries(clipboard_manager) catch return;
    std.debug.print("> ", .{});
}

fn printEntries(clipboard_manager: *manager.ClipboardManager) !void {
    var entries = try clipboard_manager.snapshotDisplayEntries(clipboard_manager.allocator);
    defer manager.ClipboardManager.freeDisplayEntriesSnapshot(clipboard_manager.allocator, &entries);

    std.debug.print(clear_screen ++ "Clipboard history ({d} entries)\n", .{entries.items.len});
    const now = std.time.timestamp();
    for (entries.items, 1..) |entry, number| {
        std.debug.print("\n{d}{s} ({d}s ago)\n{s}\n", .{ number, if (entry.pinned) " [pinned]" else "", now - entry.timestamp, entry.content });
    }
}
