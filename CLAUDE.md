# CLAUDE.md

This file provides guidance to Claude Code (claude.ai/code) when working with code in this repository.

## Project Overview

Clipz is a macOS clipboard manager with two components:
- **Zig backend** (`src/`) — monitors the clipboard, persists history, and exposes a JSON API over stdin/stdout
- **Rust gpui frontend** (`gpui-app/`) — native GUI using Zed's gpui framework, spawns the Zig backend as a subprocess

## Commands

### Zig backend
```bash
zig build                        # Build backend binary to zig-out/bin/clipz
zig build run                    # Build and run in CLI mode
zig build run -- --json-api      # Run in JSON API mode
zig build run -- --low-power     # Check every 250ms, save every 30s
zig build run -- --responsive    # Check every 50ms, save every 2s
zig build test --summary all     # Run module tests through src/tests.zig
python3 scripts/test-json-api.py # Protocol tests; build the backend first
```

Dependencies: Zig 0.15.2, macOS AppKit, and Xcode Command Line Tools. No SDL dependency.

### Rust gpui frontend
```bash
cargo run -p clipz-gpui          # Run the gpui frontend (auto-starts the Zig backend)
cargo build -p clipz-gpui        # Build only
cargo test --locked -p clipz-gpui # Run tests
```

The gpui frontend expects the backend binary at `zig-out/bin/clipz` (dev) or `Resources/bin/clipz` (packaged). Always build the Zig backend first before running the Rust frontend.

## Architecture

### Communication Protocol (JSON API)
The frontend spawns `clipz --json-api --low-power --max-entries=N --expire-days=N
[--paused]` and exchanges newline-delimited frames over stdin/stdout.

**Commands (plain text):**
- `get-entries`, `clear` (keeps pins and the current entry), `quit`
- `undo` — brings back what the last `remove-entry-id` or `clear` took, for five minutes
- `select-entry-id:<id>`, `remove-entry-id:<id>`, `toggle-pin-id:<id>`
- `select-plain-id:<id>` — like `select-entry-id`, without the formatting
- `source-app:<bundle id> <name>` — the app in front, where the next copies come from;
  empty when unknown. Anything not captured yet is attributed to the previous app
- `capture` — check the clipboard now instead of at the next poll
- `pause` / `resume` — copies made while paused are never captured, even after resuming
- `max-entries:<n>`, `expire-days:<n>` (0 keeps entries forever)

**Messages (JSON):**
- `{"type":"ready"}`, always first, then an `entries` frame
- `{"type":"entries","undoable":n,"data":[{id,content,timestamp,type,isCurrent,pinned,rich,app}]}`
  — the whole history, sent once per change. `undoable` is how many entries `undo` would
  bring back, `rich` says whether there is formatting, `app` is as in `source-app` or null
- `select-success`, `remove-success` (`id`), `pin-toggled` (`id`, `pinned`), each
  followed by one `entries` frame
- `{"type":"error","source":"startup|persistence|recovery|restore|command|capture","message":"..."}`
- `{"type":"error-resolved","source":"capture"}`

IDs are stable across promotion, pinning and reload. `isCurrent` is explicit; it is
absent while the clipboard is empty, private, unreadable, or was changed during a pause.
File entries hold every copied path separated by NUL. Closing stdin shuts the backend
down cleanly. Diagnostics belong on stderr, and must never include clipboard content.

### Zig backend (`src/`)
- `main.zig` — arguments, JSON API frames and commands
- `manager.zig` — history identity and order, eviction, pause, capture retries, batched saves
- `pasteboard.zig` — all NSPasteboard access: capture, restore, change count
- `clipboard.zig` — entry types and text classification
- `persistence.zig` — JSON v4 history, atomic saves, single-process lock, quarantine
- `image_storage.zig` — private image and formatting files, full-content comparison,
  scoped deletion
- `ui.zig`, `command.zig` — interactive terminal mode

Capture order is: private markers (skipped), files, text, images. Text beats an
attached image unless it is only the image's address, because spreadsheets attach a
rendering of the copied cells. The RTF and HTML versions of a text are saved together in
one property list file. Copying the same content again keeps the entry and takes the
formatting and app of the latest copy. Restoring records the change count of Clipz's own
write so the monitor does not capture it again. Oversized content is reported once;
other read failures retry a bounded number of times. `capture_mutex` is taken before
`state_mutex`.

### Rust frontend (`gpui-app/src/`)
- `app.rs` — `Clipz`, the state that outlives the popover. Everything that happens
  outside it (backend frames, hotkey, icon clicks, app switches) arrives as an `Event`
  on one channel; there is no polling
- `backend.rs` — backend process and message parsing; drop a `Backend` off the UI thread
- `popover.rs`, `settings_page.rs` — the view. The list is virtualized, so row height
  is fixed (`ROW_HEIGHT`)
- `entry.rs` — labels, search text and colors, derived once on the reader thread
- `preview.rs` — what ⌘Y shows for images and files: the text itself, or Quick Look
- `thumbnail.rs` — scaled images and app icons; never pass a file path to `img()`, gpui would keep the
  full-size decode for the life of the app
- `macos.rs` — status item, placement, frontmost app, ⌘V, login item

Errors are kept per source and the most important one is shown. They change the menu
bar icon (except capture errors) and never open the popover, apart from a shortcut
that cannot be registered at launch.

### Persistence
History uses `~/.clipz_history.json` v4 (`version`, `next_id`, `entries[]` with `id`,
`content`, `timestamp` in seconds, `type`, `pinned`, and optionally `rich`, the path of
the formatting file, and `app`). Versions 1–3 are accepted; newer
ones are left alone. Malformed history is renamed to `.corrupt-*`. Images live in
`~/Library/Application Support/Clipz/images`; legacy `/tmp` images are copied on load.
Images and formatting are deleted after the deletion can no longer be undone and the
history has been saved.

Tests must not use the real clipboard or HOME history. Use `ClipboardAccess`,
`initWithPersistencePath`, unique pasteboards, or `HOME` plus `CLIPZ_PASTEBOARD`.
