# Contributing

## Build

You need an Apple silicon Mac, [Zig 0.15.2](https://ziglang.org/download/),
[Rust](https://rustup.rs) and the Xcode Command Line Tools (`xcode-select --install`).

```bash
zig build                  # backend, at zig-out/bin/clipz
cargo run -p clipz-gpui    # frontend, which starts the backend
```

Only one copy of Clipz can use a history at a time, so quit the installed app first, or
run in isolation with an empty history and a separate clipboard:

```bash
HOME=$(mktemp -d) CLIPZ_PASTEBOARD=clipz-dev cargo run -p clipz-gpui
```

## Test

```bash
zig build test --summary all
zig build && python3 scripts/test-json-api.py
cargo test --locked -p clipz-gpui
```

The tests never touch your clipboard or history. CI also runs:

```bash
zig fmt --check build.zig src/
cargo fmt --all -- --check
cargo clippy --locked -p clipz-gpui --all-targets -- -D warnings
```

## How it fits together

| Path        | What                                                           |
| ----------- | -------------------------------------------------------------- |
| `src/`      | Zig backend: clipboard capture, history, JSON API              |
| `gpui-app/` | Rust frontend: menu bar icon, popover, settings                |
| `scripts/`  | Packaging and the JSON API tests                               |

The frontend runs the backend as a child process and exchanges JSON lines with it.
[CLAUDE.md](CLAUDE.md) documents the protocol, the modules and the history format.

The backend also runs on its own:

```bash
zig build run                    # interactive, checks every 150 ms
zig build run -- --low-power     # checks every 250 ms, saves every 30 s
zig build run -- --responsive    # checks every 50 ms, saves every 2 s
zig build run -- --json-api      # JSON API over stdin and stdout
```

## Release

1. Set `version` in `gpui-app/Cargo.toml`, write that version's section in
   [CHANGELOG.md](CHANGELOG.md), and merge them. The section becomes the release notes,
   so link to images by their full address.
2. Tag it: `git tag -a v1.x.x -m "Clipz v1.x.x" && git push origin v1.x.x`.
   GitHub Actions tests, builds `Clipz.dmg` and publishes the release.
3. If no macOS runner is available, publish from your Mac instead:
   `./scripts/build-app.sh && ./scripts/release-notes.sh 1.x.x | gh release create v1.x.x Clipz.dmg --verify-tag --notes-file -`.
4. If the section links to a video, attach it: `gh release upload v1.x.x video.mp4`. Keep
   only a small `.webp` preview in `docs/media`.
5. Set `version` in `Casks/clipz.rb`, here and in
   [homebrew-clipz](https://github.com/DuarteFaria/homebrew-clipz). Homebrew users stay
   on the previous version until then.
