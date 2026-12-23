const std = @import("std");
const manager = @import("manager.zig");
const clipboard = @import("clipboard.zig");
const image_storage = @import("image_storage.zig");

pub const LoadResult = struct {
    entries: std.ArrayList(manager.ClipboardEntry),
    next_entry_id: u64,
    recovered_corrupt_history: bool = false,
    needs_save: bool = false,
};

const StoredEntry = struct {
    id: u64 = 0,
    content: []const u8,
    timestamp: i64,
    type: clipboard.ClipboardType = .text,
    pinned: bool = false,
    rich: ?[]const u8 = null,
    app: ?[]const u8 = null,
};

const StoredHistory = struct {
    version: u32 = current_version,
    next_id: u64 = 1,
    entries: []const StoredEntry,
};

const current_version = 4;

fn hasEntryId(entries: []const manager.ClipboardEntry, entry_id: u64) bool {
    for (entries) |entry| {
        if (entry.id == entry_id) return true;
    }
    return false;
}

pub const Persistence = struct {
    file_path: [256]u8,
    file_path_len: usize,
    production_images: bool = false,
    legacy_image_root: []const u8 = "/tmp/clipz_images",
    save_blocked: bool = false,

    pub fn init(allocator: std.mem.Allocator) !Persistence {
        const home_dir = try std.process.getEnvVarOwned(allocator, "HOME");
        defer allocator.free(home_dir);

        var file_path: [256]u8 = undefined;
        const file_path_slice = try std.fmt.bufPrint(&file_path, "{s}/.clipz_history.json", .{home_dir});

        return Persistence{
            .file_path = file_path,
            .file_path_len = file_path_slice.len,
            .production_images = true,
        };
    }

    pub fn initWithPath(path: []const u8) !Persistence {
        if (path.len > 256) return error.PathTooLong;

        var file_path: [256]u8 = undefined;
        std.mem.copyForwards(u8, file_path[0..path.len], path);

        return Persistence{
            .file_path = file_path,
            .file_path_len = path.len,
        };
    }

    pub fn saveEntries(self: *Persistence, allocator: std.mem.Allocator, entries: []const manager.ClipboardEntry, next_entry_id: u64) !void {
        if (self.save_blocked) return error.HistoryRecoveryRequired;
        var arena = std.heap.ArenaAllocator.init(allocator);
        defer arena.deinit();
        const arena_allocator = arena.allocator();

        const stored = try arena_allocator.alloc(StoredEntry, entries.len);
        for (entries, stored) |entry, *out| out.* = .{
            .id = entry.id,
            .content = entry.content,
            .timestamp = entry.timestamp,
            .type = entry.entry_type,
            .pinned = entry.pinned,
            .rich = entry.rich,
            .app = entry.app,
        };
        const history = StoredHistory{ .next_id = next_entry_id, .entries = stored };
        const json = try std.json.Stringify.valueAlloc(arena_allocator, history, .{ .whitespace = .indent_2, .emit_null_optional_fields = false });

        const temp_path = try std.fmt.allocPrint(allocator, "{s}.tmp-{x}", .{ self.getFilePath(), std.crypto.random.int(u64) });
        defer allocator.free(temp_path);
        errdefer std.fs.cwd().deleteFile(temp_path) catch {};

        {
            const file = try std.fs.cwd().createFile(temp_path, .{ .exclusive = true, .mode = 0o600 });
            defer file.close();

            try std.posix.fchmod(file.handle, 0o600);

            try file.writeAll(json);
            try file.sync();
        }

        try std.posix.rename(temp_path, self.getFilePath());
        var parent = try std.fs.cwd().openDir(std.fs.path.dirname(self.getFilePath()) orelse ".", .{});
        defer parent.close();
        try std.posix.fsync(parent.fd);
    }

    fn quarantine(self: *Persistence, allocator: std.mem.Allocator) !LoadResult {
        const path = try std.fmt.allocPrint(allocator, "{s}.corrupt-{x}", .{ self.getFilePath(), std.crypto.random.int(u64) });
        defer allocator.free(path);
        try std.posix.rename(self.getFilePath(), path);
        var parent = try std.fs.cwd().openDir(std.fs.path.dirname(self.getFilePath()) orelse ".", .{});
        defer parent.close();
        try std.posix.fsync(parent.fd);
        std.debug.print("Clipz: corrupt history preserved at {s}; starting with empty history.\n", .{path});
        return .{ .entries = .{}, .next_entry_id = 1, .recovered_corrupt_history = true };
    }

    pub fn loadEntries(self: *Persistence, allocator: std.mem.Allocator) !LoadResult {
        // If loading fails, preserve the on-disk history even if a caller keeps running.
        errdefer self.save_blocked = true;
        var entries = std.ArrayList(manager.ClipboardEntry){};
        errdefer {
            for (entries.items) |entry| {
                entry.free(allocator);
            }
            entries.deinit(allocator);
        }
        var next_entry_id: u64 = 1;
        var needs_save = false;

        const file = std.fs.cwd().openFile(self.getFilePath(), .{}) catch |err| switch (err) {
            error.FileNotFound => return .{ .entries = entries, .next_entry_id = next_entry_id },
            else => return err,
        };
        defer file.close();

        var arena = std.heap.ArenaAllocator.init(allocator);
        defer arena.deinit();
        const arena_allocator = arena.allocator();

        const content = try file.readToEndAlloc(arena_allocator, std.math.maxInt(usize));
        const options: std.json.ParseOptions = .{ .ignore_unknown_fields = true };
        const header = std.json.parseFromSliceLeaky(struct { version: u32 = 1 }, arena_allocator, content, options) catch |err| {
            if (err == error.OutOfMemory) return err;
            return try self.quarantine(allocator);
        };
        if (header.version < 1 or header.version > current_version) return error.UnsupportedHistoryVersion;
        // All or nothing: a malformed record must not be silently discarded.
        const history = std.json.parseFromSliceLeaky(StoredHistory, arena_allocator, content, options) catch |err| {
            if (err == error.OutOfMemory) return err;
            return try self.quarantine(allocator);
        };

        for (history.entries) |item| {
            var entry_id = if (item.id == 0) next_entry_id else item.id;
            while (hasEntryId(entries.items, entry_id)) {
                entry_id = next_entry_id;
                next_entry_id +%= 1;
                if (next_entry_id == 0) next_entry_id = 1;
            }

            var content_copy = try allocator.dupe(u8, item.content);
            errdefer allocator.free(content_copy);
            if (item.type == .image and (image_storage.ImageStore{ .root = self.legacy_image_root }).owns(item.content)) {
                const root_path = try self.imageRoot(allocator);
                defer allocator.free(root_path);
                const migrated = (image_storage.ImageStore{ .root = root_path }).migrateFrom(allocator, self.legacy_image_root, item.content) catch |err| blk: {
                    if (err == error.OutOfMemory) return err;
                    std.debug.print("Clipz: could not migrate the image of entry {d}: {}\n", .{ entry_id, err });
                    break :blk null;
                };
                if (migrated) |path| {
                    allocator.free(content_copy);
                    content_copy = path;
                    needs_save = true;
                }
            }
            const rich = if (item.rich) |path| try allocator.dupe(u8, path) else null;
            errdefer if (rich) |path| allocator.free(path);
            const app = if (item.app) |app| try allocator.dupe(u8, app) else null;
            errdefer if (app) |copy| allocator.free(copy);
            const entry = manager.ClipboardEntry{
                .id = entry_id,
                .content = content_copy,
                .timestamp = item.timestamp,
                .entry_type = item.type,
                .pinned = item.pinned,
                .rich = rich,
                .app = app,
            };
            try entries.append(allocator, entry);

            if (entry_id >= next_entry_id) {
                next_entry_id = entry_id +% 1;
                if (next_entry_id == 0) next_entry_id = 1;
            }
        }

        next_entry_id = @max(next_entry_id, history.next_id);

        return .{
            .entries = entries,
            .next_entry_id = next_entry_id,
            .needs_save = needs_save,
        };
    }

    /// Two processes sharing one history would overwrite each other's saves.
    /// The lock lasts as long as the returned file stays open.
    pub fn acquireLock(self: *const Persistence, allocator: std.mem.Allocator) !std.fs.File {
        const path = try std.fmt.allocPrint(allocator, "{s}.lock", .{self.getFilePath()});
        defer allocator.free(path);
        return std.fs.cwd().createFile(path, .{ .lock = .exclusive, .lock_nonblocking = true, .mode = 0o600 }) catch |err| switch (err) {
            error.WouldBlock => error.AlreadyRunning,
            else => err,
        };
    }

    pub fn getFilePath(self: *const Persistence) []const u8 {
        return self.file_path[0..self.file_path_len];
    }

    pub fn imageRoot(self: *const Persistence, allocator: std.mem.Allocator) ![]u8 {
        return if (self.production_images)
            image_storage.imageDir(allocator)
        else
            std.fs.path.join(allocator, &.{ std.fs.path.dirname(self.getFilePath()) orelse ".", "images" });
    }
};

test "control bytes round trip and atomic history is private" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const a = std.testing.allocator;
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const path = try std.fs.path.join(a, &.{ root, "history.json" });
    defer a.free(path);
    var p = try Persistence.initWithPath(path);
    var controls: [32]u8 = undefined;
    for (&controls, 0..) |*c, i| c.* = @intCast(i);
    const entries = [_]manager.ClipboardEntry{.{
        .id = 42,
        .content = &controls,
        .timestamp = 1234,
        .entry_type = .text,
        .pinned = true,
        .rich = "/images/clipz_1_a.plist",
        .app = "com.example.app Example",
    }};
    try p.saveEntries(a, &entries, 43);
    var loaded = try p.loadEntries(a);
    defer {
        for (loaded.entries.items) |e| e.free(a);
        loaded.entries.deinit(a);
    }
    try std.testing.expectEqualSlices(u8, &controls, loaded.entries.items[0].content);
    try std.testing.expectEqual(@as(u64, 42), loaded.entries.items[0].id);
    try std.testing.expectEqualStrings(entries[0].rich.?, loaded.entries.items[0].rich.?);
    try std.testing.expectEqualStrings(entries[0].app.?, loaded.entries.items[0].app.?);
    const stat = try tmp.dir.statFile("history.json");
    try std.testing.expectEqual(@as(std.fs.File.Mode, 0o600), stat.mode & 0o777);
}

test "corrupt history is quarantined and missing images retained" {
    var tmp = std.testing.tmpDir(.{ .iterate = true });
    defer tmp.cleanup();
    const a = std.testing.allocator;
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const path = try std.fs.path.join(a, &.{ root, "history.json" });
    defer a.free(path);
    var p = try Persistence.initWithPath(path);
    try tmp.dir.writeFile(.{ .sub_path = "history.json", .data = "{broken" });
    var recovered = try p.loadEntries(a);
    defer recovered.entries.deinit(a);
    try std.testing.expect(recovered.recovered_corrupt_history);
    var iterator = tmp.dir.iterate();
    var found = false;
    while (try iterator.next()) |entry| {
        if (std.mem.startsWith(u8, entry.name, "history.json.corrupt-")) {
            const content = try tmp.dir.readFileAlloc(a, entry.name, 100);
            defer a.free(content);
            try std.testing.expectEqualStrings("{broken", content);
            found = true;
        }
    }
    try std.testing.expect(found);
    const valid_history =
        \\{"version":4,"entries":[{"id":1,"content":"/missing/image.png","timestamp":1,"type":"image"}]}
    ;
    try tmp.dir.writeFile(.{ .sub_path = "history.json", .data = valid_history });
    var loaded = try p.loadEntries(a);
    defer {
        for (loaded.entries.items) |e| e.free(a);
        loaded.entries.deinit(a);
    }
    try std.testing.expectEqual(@as(usize, 1), loaded.entries.items.len);
    try std.testing.expectEqualStrings("/missing/image.png", loaded.entries.items[0].content);
}

test "legacy migration copies bytes retains source and persists durable path" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const a = std.testing.allocator;
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    try tmp.dir.makeDir("legacy");
    const legacy = try std.fs.path.join(a, &.{ root, "legacy" });
    defer a.free(legacy);
    const source = try std.fs.path.join(a, &.{ legacy, "clipz_123_ab.png" });
    defer a.free(source);
    try tmp.dir.writeFile(.{ .sub_path = "legacy/clipz_123_ab.png", .data = "image bytes" });
    const history = try std.fs.path.join(a, &.{ root, "history.json" });
    defer a.free(history);
    var p = try Persistence.initWithPath(history);
    p.legacy_image_root = legacy;
    const entries = [_]manager.ClipboardEntry{.{
        .id = 1,
        .content = source,
        .timestamp = 1,
        .entry_type = .image,
    }};
    try p.saveEntries(a, &entries, 2);
    var loaded = try p.loadEntries(a);
    defer {
        for (loaded.entries.items) |e| e.free(a);
        loaded.entries.deinit(a);
    }
    try std.testing.expect(loaded.needs_save);
    try std.testing.expect(try image_storage.compareImageFiles(source, loaded.entries.items[0].content));
    try tmp.dir.access("legacy/clipz_123_ab.png", .{});
    try p.saveEntries(a, loaded.entries.items, loaded.next_entry_id);
    var reloaded = try p.loadEntries(a);
    defer {
        for (reloaded.entries.items) |e| e.free(a);
        reloaded.entries.deinit(a);
    }
    try std.testing.expect(!reloaded.needs_save);
    try std.testing.expectEqualStrings(loaded.entries.items[0].content, reloaded.entries.items[0].content);
}

test "failed history load blocks saves rather than overwriting recovery data" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const a = std.testing.allocator;
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const path = try std.fs.path.join(a, &.{ root, "history.json" });
    defer a.free(path);
    const future = "{\"version\":99,\"entries\":[]}";
    try tmp.dir.writeFile(.{ .sub_path = "history.json", .data = future });
    var p = try Persistence.initWithPath(path);
    try std.testing.expectError(error.UnsupportedHistoryVersion, p.loadEntries(a));
    try std.testing.expectError(error.HistoryRecoveryRequired, p.saveEntries(a, &.{}, 1));
    const unchanged = try tmp.dir.readFileAlloc(a, "history.json", 1024);
    defer a.free(unchanged);
    try std.testing.expectEqualStrings(future, unchanged);
}

test "missing legacy images remain in history without marking migration complete" {
    var tmp = std.testing.tmpDir(.{});
    defer tmp.cleanup();
    const a = std.testing.allocator;
    const root = try tmp.dir.realpathAlloc(a, ".");
    defer a.free(root);
    const source = try std.fs.path.join(a, &.{ root, "clipz_123_ab.png" });
    defer a.free(source);
    const path = try std.fs.path.join(a, &.{ root, "history.json" });
    defer a.free(path);
    var p = try Persistence.initWithPath(path);
    p.legacy_image_root = root;
    const entries = [_]manager.ClipboardEntry{.{ .id = 1, .content = source, .timestamp = 1, .entry_type = .image }};
    try p.saveEntries(a, &entries, 2);
    var loaded = try p.loadEntries(a);
    defer {
        for (loaded.entries.items) |e| e.free(a);
        loaded.entries.deinit(a);
    }
    try std.testing.expect(!loaded.needs_save);
    try std.testing.expectEqualStrings(source, loaded.entries.items[0].content);
}
