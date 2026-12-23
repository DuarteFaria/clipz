# Clipz

A native macOS clipboard manager. Keeps a persistent history of text, images, and files with a snappy GUI and minimal resource usage.

## Install

### Homebrew (recommended)

```bash
brew tap DuarteFaria/clipz
brew install --cask clipz
```

### Download DMG

Grab `Clipz.dmg` from the [latest release](https://github.com/DuarteFaria/clipz/releases/latest), open it, and drag Clipz to Applications.

Clipz needs macOS 13 or later on Apple Silicon.

> Clipz is not notarized. If macOS blocks the app on first launch, run `xattr -cr /Applications/Clipz.app` or go to **System Settings > Privacy & Security** and click **Open Anyway**.

## Usage

Clipz lives in the menu bar. Click the clipboard icon or press **⇧⌘V** to open the
history. The clip before the current one is already selected, so **Return** brings
it back. Change the shortcut in Settings by clicking it and pressing the new keys.

| Key               | Action                                            |
| ----------------- | ------------------------------------------------- |
| Type              | Search; every word must match, accents optional   |
| ↑ / ↓             | Move (⌘↑ / ⌘↓ for first and last)                 |
| Return            | Copy the entry, or paste it if that is enabled    |
| ⌘1 – ⌘9           | Copy one of the first nine entries                |
| ⌘Y                | Preview the full text or image                    |
| ⌘P                | Pin or unpin                                      |
| ⌘⌫                | Delete                                            |
| ⌘O                | Open a link, or show a file in Finder             |
| ⌘,                | Settings                                          |
| Esc               | Go back, clear the search, then close             |
| ⌘Q                | Quit                                              |

## Features

- **Text, links, colors, images and files**, including several files at once
- **Pins** that never leave the history
- **History of 50 to 1000 entries**, optionally forgotten after a day, week or month
- **Paste on select** types ⌘V into the previous app. It is off by default and needs
  Accessibility access. Clipz is ad-hoc signed, so macOS asks again after an update.
- **Private by default**: content that password managers mark as concealed or
  transient is never recorded. Capture can be paused, or disabled for chosen apps.
- **Light**: the clipboard is only read when its change count moves, and only
  thumbnails of images stay in memory

### History, images and recovery

- History is saved to `~/.clipz_history.json`; images live in
  `~/Library/Application Support/Clipz/images`. Both are readable only by you.
  They are **not encrypted**.
- TIFF clipboard images are stored as PNG. Text over 1 MB and images over 256 MB
  are not kept; Clipz says so the next time you open it.
- Formatting (bold, fonts, colors of text) is not kept; entries are plain text.
- Files stay where they are. Clipz stores references, not copies.
- Saves are atomic and batched every 30 seconds, and flushed when Clipz quits.
  Failed saves are retried.
- Damaged history is preserved as `~/.clipz_history.json.corrupt-<suffix>`. History
  from a newer version is left untouched.
- Only one copy of Clipz can use a history at a time.
- The menu bar icon dims while capture is paused and turns into a warning triangle
  when something needs attention.

## Build from Source

Requires macOS, [Zig 0.15.2](https://ziglang.org), [Rust](https://rustup.rs),
and the Xcode Command Line Tools. The backend links AppKit; SDL is not required.

```bash
zig build                     # build backend
cargo run -p clipz-gpui       # run frontend (starts backend automatically)
```

The frontend expects the backend binary at `zig-out/bin/clipz`.

### Tests

```bash
zig build test --summary all
zig build
python3 scripts/test-json-api.py
cargo test --locked -p clipz-gpui
```

Nothing in the tests touches your clipboard or history: Zig tests use unique
pasteboards and temporary folders, and the JSON API tests run the real backend with
its own `HOME` and `CLIPZ_PASTEBOARD`. The same variables run the whole app in
isolation:

```bash
HOME=$(mktemp -d) CLIPZ_PASTEBOARD=clipz-dev cargo run -p clipz-gpui
```

### CLI mode

```bash
zig build run                          # check every 150ms (default)
zig build run -- --low-power           # slower polling, better for battery
zig build run -- --responsive          # faster polling
zig build run -- --json-api            # JSON API over stdin/stdout
```

### Packaging

```bash
./scripts/build-app.sh
open Clipz.dmg
```

## Releasing

1. Set `version` in `gpui-app/Cargo.toml`; the app bundle and Settings show it
2. Tag and push:
   ```bash
   git tag -a v1.x.x -m "Description"
   git push --tags
   ```
3. GitHub Actions checks that the tag matches, tests, builds `Clipz.dmg` and
   publishes it as a release
4. Update `version` in [`homebrew-clipz/Casks/clipz.rb`](https://github.com/DuarteFaria/homebrew-clipz).
   Until then, Homebrew users stay on the previous version

## Project Structure

```
clipz/
├── src/            # Zig backend (clipboard monitoring, persistence, JSON API)
├── gpui-app/       # Rust frontend (gpui, menu bar, popover)
├── scripts/        # Build/packaging scripts
└── build.zig
```

## License

MIT — see [LICENSE](LICENSE).
