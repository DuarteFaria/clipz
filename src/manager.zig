const std = @import("std");
const clipboard = @import("clipboard.zig");
const persistence = @import("persistence.zig");
const config = @import("config.zig");
const image_storage = @import("image_storage.zig");
const pasteboard = @import("pasteboard.zig");

pub const ClipboardEntry = struct {
    id: u64,
    content: []const u8,
    timestamp: i64,
    entry_type: clipboard.ClipboardType,
    pinned: bool = false,
    /// File holding the formatted versions of the text.
    rich: ?[]const u8 = null,
    /// Bundle ID and name of the app it was copied in, separated by a space.
    app: ?[]const u8 = null,

    pub fn free(self: ClipboardEntry, allocator: std.mem.Allocator) void {
        allocator.free(self.content);
        if (self.rich) |path| allocator.free(path);
        if (self.app) |app| allocator.free(app);
    }
};

/// What one deletion took out of the history. The saved file no longer has it.
const Removal = struct {
    entries: std.ArrayList(ClipboardEntry) = .empty,
    time: i64,
};

pub const DisplayEntrySnapshot = struct {
    id: u64,
    content: []const u8,
    timestamp: i64,
    entry_type: clipboard.ClipboardType,
    pinned: bool,
    is_current: bool,
    is_rich: bool,
    app: ?[]const u8,

    pub fn free(self: DisplayEntrySnapshot, allocator: std.mem.Allocator) void {
        allocator.free(self.content);
        if (self.app) |app| allocator.free(app);
    }
};

/// The OS boundary is replaceable so capture/restore behavior can be tested
/// without reading or changing the user's real clipboard.
pub const ClipboardAccess = struct {
    context: ?*anyopaque = null,
    revision: *const fn (?*anyopaque) ?i64 = systemRevision,
    read: *const fn (?*anyopaque, std.mem.Allocator, config.Config) anyerror!clipboard.ClipboardContent = systemRead,
    write: *const fn (?*anyopaque, std.mem.Allocator, []const u8, clipboard.ClipboardType, ?[]const u8) anyerror!i64 = systemWrite,

    fn systemRevision(_: ?*anyopaque) ?i64 {
        return pasteboard.getChangeCount();
    }

    fn systemRead(_: ?*anyopaque, allocator: std.mem.Allocator, cfg: config.Config) !clipboard.ClipboardContent {
        const root = try image_storage.imageDir(allocator);
        defer allocator.free(root);
        return pasteboard.read(allocator, cfg, .{ .root = root });
    }

    fn systemWrite(_: ?*anyopaque, allocator: std.mem.Allocator, content: []const u8, entry_type: clipboard.ClipboardType, rich: ?[]const u8) !i64 {
        return pasteboard.write(allocator, content, entry_type, rich);
    }
};

const CaptureState = struct {
    acknowledged_revision: ?i64 = null,
    failed_revision: ?i64 = null,
    failures: u32 = 0,

    fn acknowledge(self: *CaptureState, revision: ?i64) void {
        self.acknowledged_revision = revision;
        self.failures = 0;
    }
};

/// Apps that promise clipboard data lazily can fail briefly; a source that is
/// still failing after this many polls is not going to recover.
const max_capture_attempts = 10;
const expiry_check_interval = 60;
const undo_seconds = 5 * 60;

pub const ClipboardManager = struct {
    entries: std.ArrayList(ClipboardEntry),
    allocator: std.mem.Allocator,
    next_entry_id: u64,
    current_entry_id: ?u64 = null,
    /// Change count of Clipz's own last write, which needs no capture.
    own_revision: ?i64 = null,
    last_expiry_check: i64 = 0,
    capture_state: CaptureState = .{},
    // Held for a whole capture; always taken before state_mutex.
    capture_mutex: std.Thread.Mutex = .{},
    clipboard_access: ClipboardAccess = .{},
    image_store: image_storage.ImageStore,
    /// The app in front, which is where the next copy comes from.
    source_app: ?[]const u8 = null,
    /// Deletions that can still be undone, oldest first.
    removals: std.ArrayList(Removal) = .empty,
    // Deleting files must follow a successful save, never precede it.
    pending_deletions: std.ArrayList([]const u8) = .empty,
    pending_error: ?anyerror = null,
    state_mutex: std.Thread.Mutex = .{},
    monitor_thread: ?std.Thread = null,
    should_monitor: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    persistence: persistence.Persistence,
    history_lock: ?std.fs.File = null,
    // Batched persistence fields
    dirty_flag: std.atomic.Value(bool) = std.atomic.Value(bool).init(false),
    last_save_time: std.atomic.Value(i64) = std.atomic.Value(i64).init(0),
    last_save_attempt: i64 = 0,
    // Configuration
    config: config.Config,
    // Callback for notifying when entries change (for JSON API)
    entries_changed_callback: ?*const fn (*ClipboardManager) void = null,
    error_callback: ?*const fn (*ClipboardManager, anyerror) void = null,
    capture_recovered_callback: ?*const fn (*ClipboardManager) void = null,

    /// Opens the user's history, refusing to share it with another process.
    pub fn initLocked(allocator: std.mem.Allocator, cfg: config.Config) !ClipboardManager {
        const pers = try persistence.Persistence.init(allocator);
        const lock = try pers.acquireLock(allocator);
        errdefer lock.close();
        var manager = try initWithConfigAndPersistence(allocator, cfg, pers);
        manager.history_lock = lock;
        return manager;
    }

    pub fn initWithPersistencePath(allocator: std.mem.Allocator, cfg: config.Config, persistence_path: []const u8) !ClipboardManager {
        const pers = try persistence.Persistence.initWithPath(persistence_path);
        return initWithConfigAndPersistence(allocator, cfg, pers);
    }

    fn initWithConfigAndPersistence(allocator: std.mem.Allocator, cfg: config.Config, pers: persistence.Persistence) !ClipboardManager {
        const image_root = try pers.imageRoot(allocator);
        errdefer allocator.free(image_root);
        var manager = ClipboardManager{
            .entries = .empty,
            .allocator = allocator,
            .next_entry_id = 1,
            .persistence = pers,
            .image_store = .{ .root = image_root },
            .config = cfg,
        };
        errdefer {
            for (manager.entries.items) |entry| entry.free(allocator);
            manager.entries.deinit(allocator);
            for (manager.pending_deletions.items) |path| allocator.free(path);
            manager.pending_deletions.deinit(allocator);
        }

        try manager.loadFromPersistence();

        return manager;
    }

    pub fn deinit(self: *ClipboardManager) void {
        self.stopMonitoring();

        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        self.forgetRemovalsLocked(std.math.maxInt(i64));
        self.forceSavePersistenceLocked();

        for (self.entries.items) |entry| {
            entry.free(self.allocator);
        }
        self.entries.deinit(self.allocator);
        for (self.pending_deletions.items) |path| self.allocator.free(path);
        self.pending_deletions.deinit(self.allocator);
        self.removals.deinit(self.allocator);
        if (self.source_app) |app| self.allocator.free(app);
        self.allocator.free(self.image_store.root);
        if (self.history_lock) |lock| lock.close();
    }

    fn loadFromPersistence(self: *ClipboardManager) !void {
        const loaded_result = try self.persistence.loadEntries(self.allocator);
        self.entries = loaded_result.entries;
        self.next_entry_id = loaded_result.next_entry_id;
        if (self.next_entry_id == 0) self.next_entry_id = 1;
        if (self.evictLocked()) self.dirty_flag.store(true, .release);
        if (loaded_result.needs_save) self.dirty_flag.store(true, .release);
        if (loaded_result.recovered_corrupt_history) self.pending_error = error.CorruptHistoryRecovered;
    }

    fn saveToPersistenceLocked(self: *ClipboardManager) !void {
        try self.persistence.saveEntries(self.allocator, self.entries.items, self.next_entry_id);
        for (self.pending_deletions.items) |path| {
            // Files copied from Clipz's own folder are listed by path in file entries.
            const referenced = search: for (self.entries.items) |entry| {
                var paths = std.mem.splitScalar(u8, entry.content, clipboard.path_separator);
                while (paths.next()) |candidate| {
                    if (std.mem.eql(u8, candidate, path)) break :search true;
                }
            } else false;
            if (!referenced) self.image_store.delete(path) catch {};
            self.allocator.free(path);
        }
        self.pending_deletions.clearRetainingCapacity();
    }

    fn retireEntryLocked(self: *ClipboardManager, entry: ClipboardEntry) void {
        if (entry.app) |app| self.allocator.free(app);
        if (entry.rich) |path| self.retireFileLocked(path);
        if (entry.entry_type == .image) self.retireFileLocked(entry.content) else self.allocator.free(entry.content);
    }

    fn retireFileLocked(self: *ClipboardManager, path: []const u8) void {
        // Prefer an orphaned file over deleting one still referenced on disk.
        self.pending_deletions.append(self.allocator, path) catch self.allocator.free(path);
    }

    /// Makes deletions up to `cutoff` permanent.
    fn forgetRemovalsLocked(self: *ClipboardManager, cutoff: i64) void {
        while (self.removals.items.len > 0 and self.removals.items[0].time <= cutoff) {
            var removal = self.removals.orderedRemove(0);
            for (removal.entries.items) |entry| self.retireEntryLocked(entry);
            removal.entries.deinit(self.allocator);
            self.dirty_flag.store(true, .release);
        }
    }

    pub fn addEntry(self: *ClipboardManager, clipboard_content: clipboard.ClipboardContent) !void {
        {
            self.state_mutex.lock();
            defer self.state_mutex.unlock();
            try self.addEntryLocked(clipboard_content);
        }

        self.notifyEntriesChanged();
        self.notifyPendingError();
    }

    fn notifyEntriesChanged(self: *ClipboardManager) void {
        if (self.entries_changed_callback) |callback| {
            callback(self);
        }
    }

    /// Takes ownership of the content on both success and failure.
    fn addEntryLocked(self: *ClipboardManager, copied: clipboard.ClipboardContent) !void {
        var entry = ClipboardEntry{
            .id = self.next_entry_id,
            .content = copied.content,
            .timestamp = std.time.timestamp(),
            .entry_type = copied.type,
            .rich = copied.rich,
        };
        errdefer entry.free(self.allocator);
        if (self.source_app) |app| {
            if (!copied.remote) entry.app = try self.allocator.dupe(u8, app);
        }
        try self.entries.ensureUnusedCapacity(self.allocator, 1);

        if (self.findSameContentLocked(entry)) |index| {
            // The same content copied again keeps its identity, but takes the
            // formatting and the app of the latest copy.
            const existing = &self.entries.items[index];
            std.mem.swap(?[]const u8, &existing.rich, &entry.rich);
            if (entry.app != null or copied.remote) std.mem.swap(?[]const u8, &existing.app, &entry.app);
            self.retireEntryLocked(entry);
            self.promoteEntryLocked(index);
            return;
        }

        self.entries.appendAssumeCapacity(entry);
        self.next_entry_id +%= 1;
        if (self.next_entry_id == 0) self.next_entry_id = 1;
        self.current_entry_id = entry.id;
        _ = self.evictLocked();

        // Mark as dirty for batched persistence
        self.dirty_flag.store(true, .release);
        self.trySavePersistenceLocked();
    }

    fn findSameContentLocked(self: *ClipboardManager, entry: ClipboardEntry) ?usize {
        for (self.entries.items, 0..) |existing, index| {
            if (existing.entry_type != entry.entry_type) continue;
            if (std.mem.eql(u8, existing.content, entry.content)) return index;
            // Every captured image gets its own path, so compare the files.
            if (entry.entry_type == .image and
                image_storage.compareImageFiles(existing.content, entry.content) catch false) return index;
        }
        return null;
    }

    fn promoteEntryLocked(self: *ClipboardManager, index: usize) void {
        var entry = self.entries.orderedRemove(index);
        entry.timestamp = std.time.timestamp();
        self.entries.appendAssumeCapacity(entry);
        self.current_entry_id = entry.id;
        self.dirty_flag.store(true, .release);
        self.trySavePersistenceLocked();
    }

    /// Pins are retained separately from the rolling history budget, and the
    /// actual clipboard entry is never evicted.
    fn evictLocked(self: *ClipboardManager) bool {
        var excess = countUnpinned(self.entries.items) -| @max(1, self.config.max_entries);
        const cutoff = if (self.config.expire_seconds > 0) std.time.timestamp() - self.config.expire_seconds else std.math.minInt(i64);
        var kept: usize = 0;
        for (self.entries.items) |entry| {
            const evictable = !entry.pinned and self.current_entry_id != entry.id;
            if (evictable and (excess > 0 or entry.timestamp < cutoff)) {
                excess -|= 1;
                self.retireEntryLocked(entry);
            } else {
                self.entries.items[kept] = entry;
                kept += 1;
            }
        }
        defer self.entries.items.len = kept;
        return kept != self.entries.items.len;
    }

    fn evictAndNotify(self: *ClipboardManager) void {
        self.state_mutex.lock();
        const undoable = self.removals.items.len;
        self.forgetRemovalsLocked(std.time.timestamp() - undo_seconds);
        const changed = self.evictLocked() or self.removals.items.len != undoable;
        if (changed) {
            self.dirty_flag.store(true, .release);
            self.forceSavePersistenceLocked();
        }
        self.state_mutex.unlock();
        if (changed) self.notifyEntriesChanged();
    }

    pub fn setMaxEntries(self: *ClipboardManager, max_entries: usize) void {
        self.state_mutex.lock();
        self.config.max_entries = max_entries;
        self.state_mutex.unlock();
        self.evictAndNotify();
    }

    pub fn setExpiry(self: *ClipboardManager, seconds: i64) void {
        self.state_mutex.lock();
        self.config.expire_seconds = seconds;
        self.state_mutex.unlock();
        self.evictAndNotify();
    }

    /// Whatever was copied before pausing is still captured; whatever is copied
    /// while paused never is, even after resuming.
    pub fn setPaused(self: *ClipboardManager, paused: bool) void {
        if (paused) self.captureNow();
        self.capture_mutex.lock();
        defer self.capture_mutex.unlock();
        if (self.config.paused and !paused) {
            const revision = self.clipboard_access.revision(self.clipboard_access.context);
            if (revision != self.capture_state.acknowledged_revision) {
                self.capture_state.acknowledge(revision);
                _ = self.clearCurrent(revision);
            }
        }
        self.config.paused = paused;
    }

    /// Anything not captured yet was copied in the previous app.
    pub fn setSourceApp(self: *ClipboardManager, app: []const u8) !void {
        const copy = if (app.len > 0) try self.allocator.dupe(u8, app) else null;
        self.captureNow();
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        if (self.source_app) |previous| self.allocator.free(previous);
        self.source_app = copy;
    }

    fn countUnpinned(entries: []const ClipboardEntry) usize {
        var count: usize = 0;
        for (entries) |entry| {
            if (!entry.pinned) count += 1;
        }
        return count;
    }

    pub fn takePendingError(self: *ClipboardManager) ?anyerror {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        const err = self.pending_error;
        self.pending_error = null;
        return err;
    }

    fn reportError(self: *ClipboardManager, err: anyerror) void {
        if (self.error_callback) |callback| {
            callback(self, err);
        } else {
            std.debug.print("Clipboard error: {s}\n", .{@errorName(err)});
        }
    }

    fn notifyPendingError(self: *ClipboardManager) void {
        if (self.takePendingError()) |err| self.reportError(err);
    }

    // Batched persistence - only save if dirty and enough time has passed
    fn trySavePersistenceLocked(self: *ClipboardManager) void {
        const now = std.time.timestamp();
        const last_save = @max(self.last_save_time.load(.acquire), self.last_save_attempt);

        // Save if dirty and enough time has passed (configurable interval)
        if (self.dirty_flag.load(.acquire) and (now - last_save >= self.config.batch_save_interval)) {
            self.forceSavePersistenceLocked();
        }
    }

    fn trySavePersistence(self: *ClipboardManager) void {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        self.trySavePersistenceLocked();
    }

    // Force save (for shutdown)
    fn forceSavePersistenceLocked(self: *ClipboardManager) void {
        if (self.dirty_flag.load(.acquire)) {
            self.last_save_attempt = std.time.timestamp();
            self.saveToPersistenceLocked() catch |err| {
                std.debug.print("Failed to save clipboard history: {}\n", .{err});
                self.pending_error = error.HistorySaveFailed;
                return;
            };
            self.dirty_flag.store(false, .release);
            self.last_save_time.store(std.time.timestamp(), .release);
        }
    }

    /// A successful exit means pending history is durable. Callers can report
    /// failure rather than treating an unsuccessful save as a clean shutdown.
    pub fn shutdown(self: *ClipboardManager) !void {
        self.stopMonitoring();
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        self.forgetRemovalsLocked(std.math.maxInt(i64));
        self.forceSavePersistenceLocked();
        if (self.dirty_flag.load(.acquire)) return error.HistorySaveFailed;
    }

    pub fn snapshotDisplayEntries(self: *ClipboardManager, allocator: std.mem.Allocator) !std.ArrayList(DisplayEntrySnapshot) {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        return self.snapshotDisplayEntriesLocked(allocator);
    }

    fn snapshotDisplayEntriesLocked(self: *ClipboardManager, allocator: std.mem.Allocator) !std.ArrayList(DisplayEntrySnapshot) {
        var snapshot = std.ArrayList(DisplayEntrySnapshot){};
        errdefer freeDisplayEntriesSnapshot(allocator, &snapshot);

        // Most recent first, then pins, then the rest.
        const entries = self.entries.items;
        try snapshot.ensureTotalCapacity(allocator, entries.len);
        if (entries.len == 0) return snapshot;
        try self.appendSnapshot(allocator, &snapshot, entries[entries.len - 1]);
        for ([_]bool{ true, false }) |pinned| {
            var index = entries.len - 1;
            while (index > 0) {
                index -= 1;
                if (entries[index].pinned == pinned) try self.appendSnapshot(allocator, &snapshot, entries[index]);
            }
        }

        return snapshot;
    }

    fn appendSnapshot(self: *ClipboardManager, allocator: std.mem.Allocator, snapshot: *std.ArrayList(DisplayEntrySnapshot), entry: ClipboardEntry) !void {
        const content = try allocator.dupe(u8, entry.content);
        errdefer allocator.free(content);
        snapshot.appendAssumeCapacity(.{
            .id = entry.id,
            .content = content,
            .timestamp = entry.timestamp,
            .entry_type = entry.entry_type,
            .pinned = entry.pinned,
            .is_current = self.current_entry_id == entry.id,
            .is_rich = entry.rich != null,
            .app = if (entry.app) |app| try allocator.dupe(u8, app) else null,
        });
    }

    pub fn freeDisplayEntriesSnapshot(allocator: std.mem.Allocator, snapshot: *std.ArrayList(DisplayEntrySnapshot)) void {
        for (snapshot.items) |entry| {
            entry.free(allocator);
        }
        snapshot.deinit(allocator);
    }

    fn findRealIndexByIdLocked(self: *ClipboardManager, entry_id: u64) ?usize {
        for (self.entries.items, 0..) |entry, index| {
            if (entry.id == entry_id) {
                return index;
            }
        }
        return null;
    }

    fn clearCurrent(self: *ClipboardManager, revision: ?i64) bool {
        self.state_mutex.lock();
        const access = self.clipboard_access;
        if (access.revision(access.context) != revision) {
            self.state_mutex.unlock();
            return false;
        }
        const changed = self.current_entry_id != null;
        self.current_entry_id = null;
        self.state_mutex.unlock();
        if (changed) self.notifyEntriesChanged();
        return true;
    }

    /// One monitor iteration, also exercised by tests with a fake clipboard.
    /// No revision is acknowledged until capture completes successfully.
    fn captureOnce(self: *ClipboardManager, state: *CaptureState) !void {
        const access = self.clipboard_access;
        const revision = access.revision(access.context);
        if (revision != null and revision == state.acknowledged_revision) return;
        if (revision != state.failed_revision) {
            state.failed_revision = revision;
            state.failures = 0;
        }
        if (self.isOwnRevision(revision)) return state.acknowledge(revision);

        const content = access.read(access.context, self.allocator, self.config) catch |err| {
            if (!self.clearCurrent(revision)) return;
            switch (err) {
                error.NoClipboardContent, error.PrivateContent => return state.acknowledge(revision),
                // Reading again cannot help, so report it once and move on.
                error.ContentTooLarge => state.acknowledged_revision = revision,
                else => if (state.failures + 1 >= max_capture_attempts) {
                    state.acknowledged_revision = revision;
                },
            }
            return err;
        };

        // Serialize the final revision check with selectEntry, which may have
        // changed the clipboard while this read was running.
        self.state_mutex.lock();
        if (access.revision(access.context) != revision) {
            self.state_mutex.unlock();
            if (content.type == .image) self.image_store.delete(content.content) catch {};
            self.allocator.free(content.content);
            if (content.rich) |path| {
                self.image_store.delete(path) catch {};
                self.allocator.free(path);
            }
            return;
        }
        self.addEntryLocked(content) catch |err| {
            self.state_mutex.unlock();
            return err;
        };
        self.state_mutex.unlock();
        state.acknowledge(revision);
        self.notifyEntriesChanged();
    }

    fn isOwnRevision(self: *ClipboardManager, revision: ?i64) bool {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        return revision != null and revision == self.own_revision;
    }

    /// Checks the clipboard immediately instead of waiting for the next poll.
    pub fn captureNow(self: *ClipboardManager) void {
        self.capture_mutex.lock();
        defer self.capture_mutex.unlock();
        if (self.config.paused) return;

        const state = &self.capture_state;
        const was_failing = state.failures != 0;
        self.captureOnce(state) catch |err| {
            if (state.failures == 0) self.reportError(err);
            state.failures += 1;
        };
        if (was_failing and state.failures == 0) {
            if (self.capture_recovered_callback) |callback| callback(self);
        }
    }

    fn monitorThread(self: *ClipboardManager) void {
        while (self.should_monitor.load(.acquire)) {
            self.captureNow();
            const now = std.time.timestamp();
            if (now - self.last_expiry_check >= expiry_check_interval) {
                self.last_expiry_check = now;
                self.evictAndNotify();
            }
            // Check the save deadline even when the clipboard is idle or failing.
            self.trySavePersistence();
            self.notifyPendingError();
            std.Thread.sleep(self.config.poll_interval * std.time.ns_per_ms);
        }
    }

    pub fn startMonitoring(self: *ClipboardManager) !void {
        if (self.monitor_thread != null) return;

        self.should_monitor.store(true, .release);
        errdefer self.should_monitor.store(false, .release);
        self.monitor_thread = try std.Thread.spawn(.{}, monitorThread, .{self});
    }

    pub fn stopMonitoring(self: *ClipboardManager) void {
        if (self.monitor_thread) |thread| {
            self.should_monitor.store(false, .release);
            thread.join();
            self.monitor_thread = null;
        }
    }

    pub fn selectEntryById(self: *ClipboardManager, entry_id: u64, style: enum { formatted, plain }) !void {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();

        const real_index = self.findRealIndexByIdLocked(entry_id) orelse {
            return error.UnknownEntry;
        };
        const entry = self.entries.items[real_index];
        const access = self.clipboard_access;
        self.own_revision = try access.write(access.context, self.allocator, entry.content, entry.entry_type, if (style == .plain) null else entry.rich);
        self.promoteEntryLocked(real_index);
    }

    pub fn removeEntryById(self: *ClipboardManager, entry_id: u64) !void {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();

        const real_index = self.findRealIndexByIdLocked(entry_id) orelse {
            return error.UnknownEntry;
        };
        var removal = Removal{ .time = std.time.timestamp() };
        errdefer removal.entries.deinit(self.allocator);
        try removal.entries.append(self.allocator, self.entries.items[real_index]);
        try self.removals.append(self.allocator, removal);
        _ = self.entries.orderedRemove(real_index);

        // Force-save immediately for user-initiated deletions
        self.dirty_flag.store(true, .release);
        self.forceSavePersistenceLocked();
    }

    /// Puts back what the last deletion took, where it was.
    pub fn undoRemoval(self: *ClipboardManager) !void {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();

        const removal = self.removals.getLastOrNull() orelse return;
        try self.entries.ensureUnusedCapacity(self.allocator, removal.entries.items.len);
        var entries = self.removals.pop().?.entries;
        defer entries.deinit(self.allocator);
        for (entries.items) |entry| {
            if (self.findSameContentLocked(entry) != null) {
                // Copied again in the meantime.
                self.retireEntryLocked(entry);
                continue;
            }
            var index = self.entries.items.len;
            while (index > 0 and self.entries.items[index - 1].timestamp > entry.timestamp) index -= 1;
            self.entries.insertAssumeCapacity(index, entry);
        }
        _ = self.evictLocked();
        self.dirty_flag.store(true, .release);
        self.forceSavePersistenceLocked();
    }

    /// How many entries undoing would put back.
    pub fn undoableCount(self: *ClipboardManager) usize {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();
        const removal = self.removals.getLastOrNull() orelse return 0;
        return removal.entries.items.len;
    }

    pub fn togglePinnedById(self: *ClipboardManager, entry_id: u64) !bool {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();

        const real_index = self.findRealIndexByIdLocked(entry_id) orelse {
            return error.UnknownEntry;
        };
        const pinned = !self.entries.items[real_index].pinned;
        self.entries.items[real_index].pinned = pinned;
        // Unpinning returns an item to the rolling history budget.
        _ = self.evictLocked();

        self.dirty_flag.store(true, .release);
        self.forceSavePersistenceLocked();

        return pinned;
    }

    /// Keeps the current clipboard entry and any pinned entries.
    pub fn clearHistory(self: *ClipboardManager) !void {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();

        var removal = Removal{ .time = std.time.timestamp() };
        errdefer removal.entries.deinit(self.allocator);
        try removal.entries.ensureTotalCapacity(self.allocator, self.entries.items.len);
        try self.removals.ensureUnusedCapacity(self.allocator, 1);
        var kept: usize = 0;
        for (self.entries.items) |entry| {
            if (entry.pinned or self.current_entry_id == entry.id) {
                self.entries.items[kept] = entry;
                kept += 1;
            } else {
                removal.entries.appendAssumeCapacity(entry);
            }
        }
        if (removal.entries.items.len == 0) return removal.entries.deinit(self.allocator);
        self.removals.appendAssumeCapacity(removal);
        self.entries.items.len = kept;
        self.dirty_flag.store(true, .release);
        self.forceSavePersistenceLocked();
    }

    pub fn clean(self: *ClipboardManager) !void {
        self.state_mutex.lock();
        defer self.state_mutex.unlock();

        for (self.entries.items) |entry| {
            self.retireEntryLocked(entry);
        }

        self.entries.clearRetainingCapacity();
        self.current_entry_id = null;
        self.forgetRemovalsLocked(std.math.maxInt(i64));
        self.dirty_flag.store(true, .release);
        self.forceSavePersistenceLocked();
        if (self.dirty_flag.load(.acquire)) return error.HistorySaveFailed;
    }

    pub fn getPersistencePath(self: *const ClipboardManager) []const u8 {
        return self.persistence.getFilePath();
    }
};

fn addTextEntry(allocator: std.mem.Allocator, clipboard_manager: *ClipboardManager, value: []const u8) !void {
    const content = try allocator.dupe(u8, value);
    try clipboard_manager.addEntry(.{
        .content = content,
        .type = .text,
    });
}

fn findSnapshotEntryByContent(entries: []const DisplayEntrySnapshot, value: []const u8) ?DisplayEntrySnapshot {
    for (entries) |entry| {
        if (std.mem.eql(u8, entry.content, value)) return entry;
    }
    return null;
}

const WriterContext = struct {
    allocator: std.mem.Allocator,
    clipboard_manager: *ClipboardManager,
};

fn writerThread(ctx: *WriterContext) void {
    var i: usize = 0;
    while (i < 200) : (i += 1) {
        const text = std.fmt.allocPrint(ctx.allocator, "thread-entry-{d}", .{i}) catch continue;
        defer ctx.allocator.free(text);
        addTextEntry(ctx.allocator, ctx.clipboard_manager, text) catch continue;
    }
}

test "removeEntryById removes the same entry after list reorders" {
    const allocator = std.testing.allocator;
    const persistence_path = try std.fmt.allocPrint(allocator, "/tmp/clipz-test-remove-{d}.json", .{std.time.nanoTimestamp()});
    defer allocator.free(persistence_path);
    std.fs.deleteFileAbsolute(persistence_path) catch {};
    defer std.fs.deleteFileAbsolute(persistence_path) catch {};

    var cfg = config.Config{};
    cfg.batch_save_interval = 3600;
    cfg.max_entries = 20;

    var clipboard_manager = try ClipboardManager.initWithPersistencePath(allocator, cfg, persistence_path);
    defer clipboard_manager.deinit();

    try addTextEntry(allocator, &clipboard_manager, "a");
    try addTextEntry(allocator, &clipboard_manager, "b");
    try addTextEntry(allocator, &clipboard_manager, "c");

    var before = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &before);

    const b_entry = findSnapshotEntryByContent(before.items, "b") orelse {
        try std.testing.expect(false);
        return;
    };
    const c_entry = findSnapshotEntryByContent(before.items, "c") orelse {
        try std.testing.expect(false);
        return;
    };

    // Reorder display positions by adding a newer entry.
    try addTextEntry(allocator, &clipboard_manager, "d");

    try clipboard_manager.removeEntryById(b_entry.id);

    var after = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &after);

    try std.testing.expect(findSnapshotEntryByContent(after.items, "b") == null);
    try std.testing.expect(findSnapshotEntryByContent(after.items, "c") != null);
    try std.testing.expect(findSnapshotEntryByContent(after.items, "d") != null);

    // Existing IDs stay stable.
    const c_after = findSnapshotEntryByContent(after.items, "c") orelse {
        try std.testing.expect(false);
        return;
    };
    try std.testing.expectEqual(c_entry.id, c_after.id);
}

test "stable IDs survive pinning and new entries" {
    const allocator = std.testing.allocator;
    const persistence_path = try std.fmt.allocPrint(allocator, "/tmp/clipz-test-id-stability-{d}.json", .{std.time.nanoTimestamp()});
    defer allocator.free(persistence_path);
    std.fs.deleteFileAbsolute(persistence_path) catch {};
    defer std.fs.deleteFileAbsolute(persistence_path) catch {};

    var cfg = config.Config{};
    cfg.batch_save_interval = 3600;
    cfg.max_entries = 20;

    var clipboard_manager = try ClipboardManager.initWithPersistencePath(allocator, cfg, persistence_path);
    defer clipboard_manager.deinit();

    try addTextEntry(allocator, &clipboard_manager, "a");
    try addTextEntry(allocator, &clipboard_manager, "b");
    try addTextEntry(allocator, &clipboard_manager, "c");

    var before = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &before);

    const a_before = findSnapshotEntryByContent(before.items, "a") orelse {
        try std.testing.expect(false);
        return;
    };
    const b_before = findSnapshotEntryByContent(before.items, "b") orelse {
        try std.testing.expect(false);
        return;
    };
    const c_before = findSnapshotEntryByContent(before.items, "c") orelse {
        try std.testing.expect(false);
        return;
    };

    const pinned = try clipboard_manager.togglePinnedById(a_before.id);
    try std.testing.expect(pinned);

    try addTextEntry(allocator, &clipboard_manager, "d");

    var after = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &after);

    const a_after = findSnapshotEntryByContent(after.items, "a") orelse {
        try std.testing.expect(false);
        return;
    };
    const b_after = findSnapshotEntryByContent(after.items, "b") orelse {
        try std.testing.expect(false);
        return;
    };
    const c_after = findSnapshotEntryByContent(after.items, "c") orelse {
        try std.testing.expect(false);
        return;
    };

    try std.testing.expect(a_after.pinned);
    try std.testing.expectEqual(a_before.id, a_after.id);
    try std.testing.expectEqual(b_before.id, b_after.id);
    try std.testing.expectEqual(c_before.id, c_after.id);
}

test "entry IDs are not reused after remove and re-add" {
    const allocator = std.testing.allocator;
    const persistence_path = try std.fmt.allocPrint(allocator, "/tmp/clipz-test-id-reuse-{d}.json", .{std.time.nanoTimestamp()});
    defer allocator.free(persistence_path);
    std.fs.deleteFileAbsolute(persistence_path) catch {};
    defer std.fs.deleteFileAbsolute(persistence_path) catch {};

    var cfg = config.Config{};
    cfg.batch_save_interval = 3600;
    cfg.max_entries = 20;

    var clipboard_manager = try ClipboardManager.initWithPersistencePath(allocator, cfg, persistence_path);
    defer clipboard_manager.deinit();

    try addTextEntry(allocator, &clipboard_manager, "same-content");

    var before = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &before);
    try std.testing.expectEqual(@as(usize, 1), before.items.len);
    const original_id = before.items[0].id;

    try clipboard_manager.removeEntryById(original_id);
    try addTextEntry(allocator, &clipboard_manager, "same-content");

    var after = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &after);
    try std.testing.expectEqual(@as(usize, 1), after.items.len);
    try std.testing.expect(after.items[0].id != original_id);
}

test "concurrent addEntry and snapshotDisplayEntries stay consistent" {
    const allocator = std.testing.allocator;
    const persistence_path = try std.fmt.allocPrint(allocator, "/tmp/clipz-test-concurrency-{d}.json", .{std.time.nanoTimestamp()});
    defer allocator.free(persistence_path);
    std.fs.deleteFileAbsolute(persistence_path) catch {};
    defer std.fs.deleteFileAbsolute(persistence_path) catch {};

    var cfg = config.Config{};
    cfg.batch_save_interval = 3600;
    cfg.max_entries = 50;

    var clipboard_manager = try ClipboardManager.initWithPersistencePath(allocator, cfg, persistence_path);
    defer clipboard_manager.deinit();

    var writer_ctx = WriterContext{
        .allocator = allocator,
        .clipboard_manager = &clipboard_manager,
    };
    const thread = try std.Thread.spawn(.{}, writerThread, .{&writer_ctx});

    var reads: usize = 0;
    while (reads < 120) : (reads += 1) {
        var snapshot = try clipboard_manager.snapshotDisplayEntries(allocator);
        ClipboardManager.freeDisplayEntriesSnapshot(allocator, &snapshot);
        std.Thread.sleep(1 * std.time.ns_per_ms);
    }

    thread.join();

    var final_snapshot = try clipboard_manager.snapshotDisplayEntries(allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(allocator, &final_snapshot);
    try std.testing.expect(final_snapshot.items.len <= cfg.max_entries);
    try std.testing.expect(final_snapshot.items.len > 0);
}

const TestHistory = struct {
    tmp: std.testing.TmpDir,
    path: []u8,
    manager: ClipboardManager,

    fn init(max_entries: usize) !TestHistory {
        const allocator = std.testing.allocator;
        var tmp = std.testing.tmpDir(.{});
        errdefer tmp.cleanup();
        const dir = try tmp.dir.realpathAlloc(allocator, ".");
        defer allocator.free(dir);
        const path = try std.fs.path.join(allocator, &.{ dir, "history.json" });
        errdefer allocator.free(path);
        var cfg = config.Config{};
        cfg.max_entries = max_entries;
        cfg.batch_save_interval = 3600;
        const history = try ClipboardManager.initWithPersistencePath(allocator, cfg, path);
        return .{ .tmp = tmp, .path = path, .manager = history };
    }

    fn deinit(self: *TestHistory) void {
        self.manager.deinit();
        std.testing.allocator.free(self.path);
        self.tmp.cleanup();
    }

    fn add(self: *TestHistory, content: []const u8) !void {
        try addTextEntry(std.testing.allocator, &self.manager, content);
    }
};

const FakeClipboard = struct {
    revision_value: i64 = 1,
    content: ?[]const u8 = "startup",
    read_error: ?anyerror = null,
    fail_write: bool = false,
    change_during_read: bool = false,
    reads: usize = 0,

    fn access(self: *FakeClipboard) ClipboardAccess {
        return .{ .context = self, .revision = revision, .read = read, .write = write };
    }

    fn from(context: ?*anyopaque) *FakeClipboard {
        return @ptrCast(@alignCast(context.?));
    }

    fn revision(context: ?*anyopaque) ?i64 {
        return from(context).revision_value;
    }

    fn read(context: ?*anyopaque, allocator: std.mem.Allocator, _: config.Config) !clipboard.ClipboardContent {
        const self = from(context);
        self.reads += 1;
        if (self.read_error) |err| return err;
        const content = self.content orelse return error.NoClipboardContent;
        if (self.change_during_read) self.revision_value += 1;
        return .{ .content = try allocator.dupe(u8, content), .type = .text };
    }

    fn write(context: ?*anyopaque, _: std.mem.Allocator, _: []const u8, _: clipboard.ClipboardType, _: ?[]const u8) !i64 {
        if (from(context).fail_write) return error.ClipboardWriteFailed;
        from(context).revision_value += 1;
        return from(context).revision_value;
    }
};

test "recopy promotes an existing pinned entry without changing its identity" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    try history.add("a");
    const id = history.manager.current_entry_id.?;
    _ = try history.manager.togglePinnedById(id);
    try history.add("b");
    try history.add("a");

    var snapshot = try history.manager.snapshotDisplayEntries(std.testing.allocator);
    defer ClipboardManager.freeDisplayEntriesSnapshot(std.testing.allocator, &snapshot);
    try std.testing.expectEqual(@as(usize, 2), snapshot.items.len);
    try std.testing.expectEqual(id, snapshot.items[0].id);
    try std.testing.expect(snapshot.items[0].is_current);
    try std.testing.expect(snapshot.items[0].pinned);
    try std.testing.expect(!snapshot.items[1].is_current);
}

test "startup capture reads the existing clipboard and idle capture is skipped" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var fake = FakeClipboard{};
    history.manager.clipboard_access = fake.access();
    var state = CaptureState{};
    try history.manager.captureOnce(&state);
    try history.manager.captureOnce(&state);
    try std.testing.expectEqual(@as(usize, 1), fake.reads);
    try std.testing.expectEqualStrings("startup", history.manager.entries.items[0].content);
    try std.testing.expectEqual(@as(?i64, 1), state.acknowledged_revision);
}

test "failed capture retries the same revision and empty clipboard clears current" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var fake = FakeClipboard{ .read_error = error.ClipboardReadFailed };
    history.manager.clipboard_access = fake.access();
    var state = CaptureState{};
    try std.testing.expectError(error.ClipboardReadFailed, history.manager.captureOnce(&state));
    try std.testing.expectEqual(@as(?i64, null), state.acknowledged_revision);
    fake.read_error = null;
    try history.manager.captureOnce(&state);
    try std.testing.expectEqual(@as(usize, 2), fake.reads);
    try std.testing.expect(history.manager.current_entry_id != null);

    fake.content = null;
    fake.revision_value += 1;
    try history.manager.captureOnce(&state);
    try std.testing.expectEqual(@as(?u64, null), history.manager.current_entry_id);
    try std.testing.expectEqual(@as(usize, 1), history.manager.entries.items.len);
}

test "a clipboard changing during capture is not acknowledged or stored" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var fake = FakeClipboard{ .change_during_read = true };
    history.manager.clipboard_access = fake.access();
    var state = CaptureState{};
    try history.manager.captureOnce(&state);
    try std.testing.expectEqual(@as(usize, 0), history.manager.entries.items.len);
    try std.testing.expectEqual(@as(?i64, null), state.acknowledged_revision);
    fake.change_during_read = false;
    try history.manager.captureOnce(&state);
    try std.testing.expectEqual(@as(usize, 1), history.manager.entries.items.len);
}

test "pins do not consume the rolling history budget and survive reload" {
    var history = try TestHistory.init(2);
    defer history.deinit();
    try history.add("pinned-a");
    _ = try history.manager.togglePinnedById(history.manager.current_entry_id.?);
    try history.add("pinned-b");
    _ = try history.manager.togglePinnedById(history.manager.current_entry_id.?);
    try history.add("c");
    try history.add("d");
    try history.add("e");
    try history.manager.shutdown();

    var reloaded = try ClipboardManager.initWithPersistencePath(std.testing.allocator, history.manager.config, history.path);
    defer reloaded.deinit();
    try std.testing.expectEqual(@as(usize, 4), reloaded.entries.items.len);
    try std.testing.expectEqual(@as(usize, 2), ClipboardManager.countUnpinned(reloaded.entries.items));
    // Persisted order is not proof of the current OS clipboard after a restart.
    try std.testing.expectEqual(@as(?u64, null), reloaded.current_entry_id);
    try std.testing.expectEqualStrings("e", reloaded.entries.items[3].content);
}

test "failed restore leaves current entry and order unchanged" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    try history.add("a");
    const a_id = history.manager.current_entry_id.?;
    try history.add("b");
    const b_id = history.manager.current_entry_id.?;
    var fake = FakeClipboard{ .fail_write = true };
    history.manager.clipboard_access = fake.access();
    try std.testing.expectError(error.ClipboardWriteFailed, history.manager.selectEntryById(a_id, .formatted));
    try std.testing.expectEqual(b_id, history.manager.current_entry_id.?);
    try std.testing.expectEqualStrings("b", history.manager.entries.items[1].content);
    fake.fail_write = false;
    try history.manager.selectEntryById(a_id, .formatted);
    try std.testing.expectEqual(a_id, history.manager.current_entry_id.?);
}

test "failed save remains pending and successful shutdown persists the latest history" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    try history.add("a");
    try history.add("b");
    try std.testing.expect(history.manager.dirty_flag.load(.acquire));
    const working_persistence = history.manager.persistence;
    // A missing parent guarantees failure even when tests run with broad privileges.
    const broken_path = try std.fmt.allocPrint(std.testing.allocator, "{s}/missing/history.json", .{history.path});
    defer std.testing.allocator.free(broken_path);
    history.manager.persistence = try persistence.Persistence.initWithPath(broken_path);
    try std.testing.expectError(error.HistorySaveFailed, history.manager.shutdown());
    try std.testing.expect(history.manager.dirty_flag.load(.acquire));
    try std.testing.expectEqual(error.HistorySaveFailed, history.manager.takePendingError().?);
    history.manager.persistence = working_persistence;
    try history.manager.shutdown();
    try std.testing.expect(!history.manager.dirty_flag.load(.acquire));

    var reloaded = try ClipboardManager.initWithPersistencePath(std.testing.allocator, history.manager.config, history.path);
    defer reloaded.deinit();
    try std.testing.expectEqual(@as(usize, 2), reloaded.entries.items.len);
    try std.testing.expectEqualStrings("b", reloaded.entries.items[1].content);
}

test "removed images stay available until the history deletion is durable" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var dir = try history.manager.image_store.open();
    defer dir.close();
    const filename = "clipz_123_ab.png";
    try dir.writeFile(.{ .sub_path = filename, .data = "retained image" });
    const path = try std.fs.path.join(std.testing.allocator, &.{ history.manager.image_store.root, filename });
    defer std.testing.allocator.free(path);
    try history.manager.addEntry(.{
        .content = try std.testing.allocator.dupe(u8, path),
        .type = .image,
    });
    const id = history.manager.current_entry_id.?;
    const working_persistence = history.manager.persistence;
    const broken_path = try std.fmt.allocPrint(std.testing.allocator, "{s}/missing/history.json", .{history.path});
    defer std.testing.allocator.free(broken_path);
    history.manager.persistence = try persistence.Persistence.initWithPath(broken_path);
    try history.manager.removeEntryById(id);
    try std.testing.expectEqual(@as(usize, 0), history.manager.pending_deletions.items.len);
    try std.testing.expectError(error.HistorySaveFailed, history.manager.shutdown());
    try dir.access(filename, .{});
    try std.testing.expectEqual(@as(usize, 1), history.manager.pending_deletions.items.len);

    history.manager.persistence = working_persistence;
    try history.manager.shutdown();
    try std.testing.expectError(error.FileNotFound, dir.access(filename, .{}));
    var reloaded = try ClipboardManager.initWithPersistencePath(std.testing.allocator, history.manager.config, history.path);
    defer reloaded.deinit();
    try std.testing.expectEqual(@as(usize, 0), reloaded.entries.items.len);
}

test "an image copied as a file along with others outlives its own entry" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var dir = try history.manager.image_store.open();
    defer dir.close();
    const filename = "clipz_123_ab.png";
    try dir.writeFile(.{ .sub_path = filename, .data = "image" });
    const path = try std.fs.path.join(std.testing.allocator, &.{ history.manager.image_store.root, filename });
    defer std.testing.allocator.free(path);
    try history.manager.addEntry(.{ .content = try std.testing.allocator.dupe(u8, path), .type = .image });
    const image_id = history.manager.current_entry_id.?;
    try history.manager.addEntry(.{
        .content = try std.fmt.allocPrint(std.testing.allocator, "/other\x00{s}", .{path}),
        .type = .file,
    });
    try history.manager.removeEntryById(image_id);
    try history.manager.shutdown();
    try dir.access(filename, .{});
}

test "image dedup preserves distinct suffixes and promotes true duplicates" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var dir = try history.manager.image_store.open();
    defer dir.close();
    var bytes = [_]u8{42} ** 4096;
    const names = [_][]const u8{ "clipz_123_aa.png", "clipz_123_bb.png", "clipz_123_cc.png" };
    var first_id: u64 = 0;
    for (names, 0..) |name, index| {
        bytes[4095] = if (index == 1) 43 else 42;
        try dir.writeFile(.{ .sub_path = name, .data = &bytes });
        try history.manager.addEntry(.{
            .content = try std.fs.path.join(std.testing.allocator, &.{ history.manager.image_store.root, name }),
            .type = .image,
        });
        if (index == 0) first_id = history.manager.current_entry_id.?;
    }
    try std.testing.expectEqual(@as(usize, 2), history.manager.entries.items.len);
    try std.testing.expectEqual(first_id, history.manager.current_entry_id.?);
    try dir.access(names[0], .{});
    try dir.access(names[1], .{});
    try history.manager.shutdown();
    try std.testing.expectError(error.FileNotFound, dir.access(names[2], .{}));
    var reloaded = try ClipboardManager.initWithPersistencePath(std.testing.allocator, history.manager.config, history.path);
    defer reloaded.deinit();
    try std.testing.expectEqual(@as(usize, 2), reloaded.entries.items.len);
}

test "hopeless captures stop retrying and recover on the next copy" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var fake = FakeClipboard{ .read_error = error.ContentTooLarge };
    history.manager.clipboard_access = fake.access();
    for (0..5) |_| history.manager.captureNow();
    try std.testing.expectEqual(@as(usize, 1), fake.reads);

    fake.read_error = error.ClipboardReadFailed;
    fake.revision_value += 1;
    for (0..max_capture_attempts * 2) |_| history.manager.captureNow();
    try std.testing.expectEqual(@as(usize, 1 + max_capture_attempts), fake.reads);

    // The next copy gets its own attempts.
    fake.revision_value += 1;
    history.manager.captureNow();
    fake.read_error = null;
    history.manager.captureNow();
    try std.testing.expectEqual(@as(u32, 0), history.manager.capture_state.failures);
    try std.testing.expectEqual(@as(usize, 1), history.manager.entries.items.len);
}

test "restoring an entry is not captured again" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    try history.add("a");
    const id = history.manager.current_entry_id.?;
    var fake = FakeClipboard{};
    history.manager.clipboard_access = fake.access();
    try history.manager.selectEntryById(id, .formatted);
    history.manager.captureNow();
    try std.testing.expectEqual(@as(usize, 0), fake.reads);
    try std.testing.expectEqual(@as(?u64, id), history.manager.current_entry_id);
}

test "copies made while paused are never captured" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    var fake = FakeClipboard{ .content = "before" };
    history.manager.clipboard_access = fake.access();
    history.manager.setPaused(true);
    fake.content = "secret";
    fake.revision_value += 1;
    history.manager.captureNow();
    history.manager.setPaused(false);
    history.manager.captureNow();
    try std.testing.expectEqual(@as(usize, 1), history.manager.entries.items.len);
    try std.testing.expectEqualStrings("before", history.manager.entries.items[0].content);
    try std.testing.expectEqual(@as(?u64, null), history.manager.current_entry_id);
}

test "limits and expiry spare pins and the current entry" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    for ([_][]const u8{ "pin", "b", "c", "d" }) |content| try history.add(content);
    _ = try history.manager.togglePinnedById(history.manager.entries.items[0].id);
    history.manager.setMaxEntries(2);
    try std.testing.expectEqual(@as(usize, 3), history.manager.entries.items.len);
    try std.testing.expectEqualStrings("c", history.manager.entries.items[1].content);

    for (history.manager.entries.items) |*entry| entry.timestamp = 1;
    history.manager.setExpiry(60);
    try std.testing.expectEqual(@as(usize, 2), history.manager.entries.items.len);
    try std.testing.expectEqualStrings("pin", history.manager.entries.items[0].content);
    try std.testing.expectEqualStrings("d", history.manager.entries.items[1].content);
}

test "deletions are undone one at a time, in place, until they expire" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    const manager = &history.manager;
    for ([_][]const u8{ "a", "b", "c", "d" }, 1..) |content, time| {
        try history.add(content);
        manager.entries.items[time - 1].timestamp = @intCast(time);
    }
    const current = manager.current_entry_id.?;
    try manager.removeEntryById(manager.entries.items[1].id);
    try manager.removeEntryById(current);
    try manager.clearHistory();
    try std.testing.expectEqual(@as(usize, 2), manager.undoableCount());

    // Copied again before undoing, so it must not come back twice.
    try history.add("a");
    manager.current_entry_id = current;
    for (0..4) |_| try manager.undoRemoval();
    for ([_][]const u8{ "b", "c", "d", "a" }, manager.entries.items) |expected, entry| {
        try std.testing.expectEqualStrings(expected, entry.content);
    }
    try std.testing.expectEqual(current, manager.entries.items[2].id);

    try manager.removeEntryById(current);
    manager.removals.items[0].time -= undo_seconds;
    manager.evictAndNotify();
    try std.testing.expectEqual(@as(usize, 0), manager.undoableCount());
}

test "copies belong to the app that was in front, and the latest copy wins" {
    var history = try TestHistory.init(10);
    defer history.deinit();
    const manager = &history.manager;
    var fake = FakeClipboard{};
    manager.clipboard_access = fake.access();
    // Copied before Clipz started, so nobody knows where.
    try manager.setSourceApp("com.example.one One");
    try std.testing.expectEqual(@as(?[]const u8, null), manager.entries.items[0].app);

    fake.revision_value += 1;
    try manager.setSourceApp("com.example.two Two");
    try std.testing.expectEqualStrings("com.example.one One", manager.entries.items[0].app.?);

    const copy = struct {
        fn of(rich: ?[]const u8, remote: bool) !clipboard.ClipboardContent {
            const allocator = std.testing.allocator;
            return .{
                .content = try allocator.dupe(u8, "startup"),
                .type = .text,
                .rich = if (rich) |path| try allocator.dupe(u8, path) else null,
                .remote = remote,
            };
        }
    };
    try manager.addEntry(try copy.of("/formatted", false));
    try std.testing.expectEqualStrings("com.example.two Two", manager.entries.items[0].app.?);
    try std.testing.expectEqualStrings("/formatted", manager.entries.items[0].rich.?);
    try manager.setSourceApp("com.example.three Three");
    try manager.addEntry(try copy.of(null, true));
    try std.testing.expectEqual(@as(?[]const u8, null), manager.entries.items[0].app);
    try std.testing.expectEqual(@as(?[]const u8, null), manager.entries.items[0].rich);
    try std.testing.expectEqual(@as(usize, 1), manager.entries.items.len);
}
