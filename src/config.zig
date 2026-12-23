pub const Config = struct {
    poll_interval: u64 = 150, // Milliseconds between change-count checks
    batch_save_interval: i64 = 5, // Seconds between saves
    max_content_size: usize = 1024 * 1024, // Bytes of text per entry
    max_image_size: usize = 256 * 1024 * 1024,
    max_entries: usize = 200, // Rolling unpinned history; pins are retained separately
    expire_seconds: i64 = 0, // Age at which unpinned entries are dropped; 0 keeps them
    paused: bool = false,

    pub fn lowPower(self: *Config) void {
        self.poll_interval = 250;
        self.batch_save_interval = 30;
    }

    pub fn responsive(self: *Config) void {
        self.poll_interval = 50;
        self.batch_save_interval = 2;
    }
};
