const std = @import("std");
const manager = @import("manager.zig");
const ui = @import("ui.zig");
const config = @import("config.zig");
const clipboard = @import("clipboard.zig");

pub fn main() !void {
    var gpa = std.heap.GeneralPurposeAllocator(.{}){};
    // The OS reclaims memory on exit; clipboard_manager.deinit() saves and joins.
    const allocator = gpa.allocator();

    const args = try std.process.argsAlloc(allocator);
    defer std.process.argsFree(allocator, args);

    const options = parseArguments(args[1..]) catch |err| {
        std.debug.print("{s}\n\n{s}", .{ @errorName(err), usage });
        std.process.exit(2);
    };
    if (options.mode == .help) return std.fs.File.stdout().writeAll(usage);

    var clipboard_manager = manager.ClipboardManager.initLocked(allocator, options.config) catch |err| {
        if (options.mode == .json_api) try sendError(err, .startup);
        std.debug.print("Clipz could not start: {s}\n", .{errorMessage(err)});
        std.process.exit(1);
    };
    defer clipboard_manager.deinit();

    switch (options.mode) {
        .cli => try ui.run(&clipboard_manager),
        .json_api => try runJsonApi(&clipboard_manager),
        .help => unreachable,
    }
    try clipboard_manager.shutdown();
}

const Options = struct {
    mode: enum { cli, json_api, help } = .cli,
    config: config.Config = .{},
};

fn parseArguments(args: []const []const u8) !Options {
    var options = Options{};
    for (args) |flag| {
        if (isFlag(flag, "--json-api", "-j")) {
            options.mode = .json_api;
        } else if (isFlag(flag, "--cli", "-c")) {
            options.mode = .cli;
        } else if (isFlag(flag, "--low-power", "-l")) {
            options.config.lowPower();
        } else if (isFlag(flag, "--responsive", "-r")) {
            options.config.responsive();
        } else if (isFlag(flag, "--help", "-h")) {
            return .{ .mode = .help };
        } else if (std.mem.eql(u8, flag, "--paused")) {
            options.config.paused = true;
        } else if (argument(flag, "--max-entries=")) |value| {
            options.config.max_entries = try std.fmt.parseInt(usize, value, 10);
        } else if (argument(flag, "--expire-days=")) |value| {
            options.config.expire_seconds = try parseDays(value);
        } else {
            return error.UnknownOption;
        }
    }
    return options;
}

fn isFlag(flag: []const u8, long: []const u8, short: []const u8) bool {
    return std.mem.eql(u8, flag, long) or std.mem.eql(u8, flag, short);
}

fn argument(text: []const u8, prefix: []const u8) ?[]const u8 {
    return if (std.mem.startsWith(u8, text, prefix)) text[prefix.len..] else null;
}

fn parseDays(value: []const u8) !i64 {
    return @as(i64, try std.fmt.parseInt(u16, value, 10)) * std.time.s_per_day;
}

const usage =
    \\Clipz - Clipboard Manager
    \\
    \\Usage: clipz [OPTIONS]
    \\
    \\  -c, --cli             Interactive terminal mode (default)
    \\  -j, --json-api        JSON API over stdin/stdout, used by the app
    \\  -l, --low-power       Check every 250ms, save every 30s
    \\  -r, --responsive      Check every 50ms, save every 2s
    \\                        (default: check every 150ms, save every 5s)
    \\      --max-entries=N   Unpinned entries to keep (default 200)
    \\      --expire-days=N   Drop unpinned entries after N days (default 0, never)
    \\      --paused          Start without capturing
    \\  -h, --help            Show this help message
    \\
;

const ErrorSource = enum { startup, capture, restore, persistence, recovery, command };

fn errorMessage(err: anyerror) []const u8 {
    return switch (err) {
        error.AlreadyRunning => "Another copy of Clipz is already using this history.",
        error.UnsupportedHistoryVersion => "The history was saved by a newer version of Clipz. Update Clipz to use it.",
        error.UnknownEntry => "This entry is no longer in the history.",
        error.UnknownCommand => "Unknown command.",
        error.InvalidCommand => "Invalid command argument.",
        error.CommandTooLong => "Command too long.",
        error.HistorySaveFailed => "History could not be saved. Clipz will keep trying; check disk space and permissions.",
        error.CorruptHistoryRecovered => "Damaged history was preserved in a .corrupt backup next to the history file. A new history has been started.",
        error.ContentTooLarge => "The last copy was too large to keep.",
        error.FileNotFound => "The original file or image is missing.",
        error.ClipboardWriteFailed => "macOS rejected the clipboard write.",
        error.AccessDenied => "Access was denied. Check Privacy & Security settings.",
        else => "The clipboard could not be read.",
    };
}

// Serializes frames from the command loop and the monitor thread. Held while
// taking a snapshot too, so an older history can never follow a newer one.
var stdout_mutex: std.Thread.Mutex = .{};

fn writeFrame(frame: anytype) !void {
    var buffer: [16 * 1024]u8 = undefined;
    var writer = std.fs.File.stdout().writerStreaming(&buffer);
    try std.json.Stringify.value(frame, .{}, &writer.interface);
    try writer.interface.writeByte('\n');
    try writer.interface.flush();
}

fn send(frame: anytype) !void {
    stdout_mutex.lock();
    defer stdout_mutex.unlock();
    try writeFrame(frame);
}

/// Messages are fixed literals, never clipboard content or OS text.
fn sendError(err: anyerror, source: ErrorSource) !void {
    try send(.{ .type = "error", .source = source, .message = errorMessage(err) });
}

fn sendEntries(clipboard_manager: *manager.ClipboardManager) !void {
    const Entry = struct {
        id: u64,
        content: []const u8,
        timestamp: i64,
        type: clipboard.ClipboardType,
        isCurrent: bool,
        pinned: bool,
        rich: bool,
        app: ?[]const u8,
    };
    const allocator = clipboard_manager.allocator;

    stdout_mutex.lock();
    defer stdout_mutex.unlock();
    var snapshot = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer manager.ClipboardManager.freeDisplayEntriesSnapshot(allocator, &snapshot);
    const data = try allocator.alloc(Entry, snapshot.items.len);
    defer allocator.free(data);
    for (snapshot.items, data) |entry, *out| out.* = .{
        .id = entry.id,
        .content = entry.content,
        .timestamp = entry.timestamp *| std.time.ms_per_s,
        .type = entry.entry_type,
        .isCurrent = entry.is_current,
        .pinned = entry.pinned,
        .rich = entry.is_rich,
        .app = entry.app,
    };
    try writeFrame(.{ .type = "entries", .undoable = clipboard_manager.undoableCount(), .data = data });
}

fn onEntriesChanged(clipboard_manager: *manager.ClipboardManager) void {
    sendEntries(clipboard_manager) catch {};
}

fn onError(_: *manager.ClipboardManager, err: anyerror) void {
    sendError(err, switch (err) {
        error.HistorySaveFailed => .persistence,
        error.CorruptHistoryRecovered => .recovery,
        else => .capture,
    }) catch {};
}

fn onCaptureRecovered(_: *manager.ClipboardManager) void {
    send(.{ .type = "error-resolved", .source = ErrorSource.capture }) catch {};
}

fn runJsonApi(clipboard_manager: *manager.ClipboardManager) !void {
    clipboard_manager.entries_changed_callback = onEntriesChanged;
    clipboard_manager.error_callback = onError;
    clipboard_manager.capture_recovered_callback = onCaptureRecovered;

    // Ready must be the first frame, before the monitor can write to stdout.
    try send(.{ .type = "ready" });
    if (clipboard_manager.takePendingError()) |err| onError(clipboard_manager, err);
    try sendEntries(clipboard_manager);
    try clipboard_manager.startMonitoring();
    defer clipboard_manager.stopMonitoring();

    var buffer: [1024]u8 = undefined;
    var stdin = std.fs.File.stdin().readerStreaming(&buffer);
    while (true) {
        const line = stdin.interface.takeDelimiter('\n') catch |err| switch (err) {
            error.StreamTooLong => {
                _ = stdin.interface.discardDelimiterInclusive('\n') catch return;
                try sendError(error.CommandTooLong, .command);
                continue;
            },
            error.ReadFailed => return err,
        } orelse return;
        const command = std.mem.trim(u8, line, " \t\r");
        if (std.mem.eql(u8, command, "quit")) return;
        runCommand(clipboard_manager, command) catch |err| {
            const source: ErrorSource = if (std.mem.startsWith(u8, command, "select-")) .restore else .command;
            try sendError(err, source);
        };
    }
}

fn runCommand(clipboard_manager: *manager.ClipboardManager, command: []const u8) !void {
    if (std.mem.eql(u8, command, "get-entries")) {
        try sendEntries(clipboard_manager);
    } else if (std.mem.eql(u8, command, "capture")) {
        clipboard_manager.captureNow();
    } else if (std.mem.eql(u8, command, "pause")) {
        clipboard_manager.setPaused(true);
    } else if (std.mem.eql(u8, command, "resume")) {
        clipboard_manager.setPaused(false);
    } else if (std.mem.eql(u8, command, "clear")) {
        try clipboard_manager.clearHistory();
        try sendEntries(clipboard_manager);
    } else if (std.mem.eql(u8, command, "undo")) {
        try clipboard_manager.undoRemoval();
        try sendEntries(clipboard_manager);
    } else if (argument(command, "source-app:")) |value| {
        try clipboard_manager.setSourceApp(value);
    } else if (argument(command, "select-entry-id:") orelse argument(command, "select-plain-id:")) |value| {
        const id = try parseArgument(u64, value);
        const plain = std.mem.startsWith(u8, command, "select-plain-id:");
        try clipboard_manager.selectEntryById(id, if (plain) .plain else .formatted);
        try send(.{ .type = "select-success", .id = id });
        try sendEntries(clipboard_manager);
    } else if (argument(command, "remove-entry-id:")) |value| {
        const id = try parseArgument(u64, value);
        try clipboard_manager.removeEntryById(id);
        try send(.{ .type = "remove-success", .id = id });
        try sendEntries(clipboard_manager);
    } else if (argument(command, "toggle-pin-id:")) |value| {
        const id = try parseArgument(u64, value);
        const pinned = try clipboard_manager.togglePinnedById(id);
        try send(.{ .type = "pin-toggled", .id = id, .pinned = pinned });
        try sendEntries(clipboard_manager);
    } else if (argument(command, "max-entries:")) |value| {
        clipboard_manager.setMaxEntries(try parseArgument(usize, value));
    } else if (argument(command, "expire-days:")) |value| {
        clipboard_manager.setExpiry(parseDays(value) catch return error.InvalidCommand);
    } else {
        return error.UnknownCommand;
    }
}

fn parseArgument(comptime T: type, value: []const u8) !T {
    return std.fmt.parseInt(T, value, 10) catch error.InvalidCommand;
}
