<div align="center">

<img src="gpui-app/AppIcon.iconset/icon_128x128@2x.png" width="128" alt="">

# Clipz

**Everything you copied, one shortcut away.**

A fast, native clipboard manager for macOS.

[Download](https://github.com/DuarteFaria/clipz/releases/latest) ·
[Install with Homebrew](#install) ·
[Shortcuts](#shortcuts) ·
[What's new](CHANGELOG.md) ·
[Privacy](#privacy)

<a href="https://github.com/DuarteFaria/clipz/releases/download/v1.1.0/clipz-showcase.mp4">
  <img src="docs/media/showcase.webp" width="800" alt="Clipz in use: opening the history with ⇧⌘V, searching, previewing images, pinning and settings">
</a>

<sub>Click for the full video with sound.</sub>

</div>

Press **⇧⌘V** anywhere and your clipboard history drops from the menu bar. The clip
before the current one is already selected, so getting it back is **⇧⌘V**, **Return**.

## Install

```bash
brew install --cask duartefaria/clipz/clipz
```

Or download `Clipz.dmg` from the
[latest release](https://github.com/DuarteFaria/clipz/releases/latest) and drag Clipz
to Applications. It needs an Apple silicon Mac with macOS 13 or later.

> [!NOTE]
> Clipz is not notarized. If macOS blocks it, open **System Settings > Privacy &
> Security** and click **Open Anyway**, or run `xattr -cr /Applications/Clipz.app`.

## What it does

<img src="docs/media/screens.webp" alt="The history with a pinned entry, an image preview, and the settings page">

- **Keeps everything you copy:** text, links, colors, images and files, including
  several files at once.
- **Finds it as you type.** Accents are optional: "sao paulo" finds "São Paulo".
- **Keeps formatting**, and pastes as plain text when you ask with **⇧Return**.
- **Remembers where it came from:** every entry shows the app it was copied in, and
  typing the app's name finds it.
- **Previews** long text, images and files, including PDFs and documents.
- **Undoes** deletions, even clearing the whole history.
- **Pins** the things you reuse. Pins never leave the history.
- **Remembers as much as you want:** 50 to 1000 entries, for a day, a week, a month
  or for good.
- **Pastes for you**, if you turn on Paste on select.
- **Stays out of the way:** about 38 MB of memory and next to no CPU while idle.

## Shortcuts

| Key          | Action                                           |
| ------------ | ------------------------------------------------ |
| **⇧⌘V**      | Open or close Clipz; change it in Settings       |
| Type         | Search; every word must match                    |
| **↑** **↓**  | Move, with **⌘** to jump to the first or last    |
| **Return**   | Copy, or paste if Paste on select is on          |
| **⇧Return**  | The same, as plain text                          |
| **⌘1**–**⌘9** | Copy one of the first nine entries              |
| **⌘Y**       | Preview                                          |
| **⌘P**       | Pin or unpin                                     |
| **⌘O**       | Open a link, or show a file or image in Finder   |
| **⌘⌫**       | Delete                                           |
| **⌘Z**       | Undo a deletion, for about five minutes          |
| **⌘,**       | Settings                                         |
| **Esc**      | Go back, clear the search, then close            |
| **⌘Q**       | Quit                                             |

## Privacy

Your clipboard stays on your Mac. Clipz has no account, no analytics and makes no
network requests.

- Anything a password manager marks as private is skipped.
- You can pause capturing, or list apps that Clipz should never capture from. A copy
  made in the instant you switch to one of those apps can still be captured.
- History is readable only by your user account, but it is **not encrypted**:

| What                         | Where                                 |
| ---------------------------- | ------------------------------------- |
| History                      | `~/.clipz_history.json`               |
| Images, formatting, settings | `~/Library/Application Support/Clipz` |

- A deleted entry leaves the history file at once, but its image or formatting stays on
  disk until it can no longer be undone: about five minutes, or until you quit.

To remove Clipz and its data, run `brew uninstall --zap --cask clipz`, or delete the app
and both of these.

## Questions

<details><summary><b>Paste on select stopped working after an update</b></summary>

Clipz is not signed with an Apple developer certificate, so macOS sees each version as
a new app. In **System Settings > Privacy & Security > Accessibility**, remove Clipz
and add it again.

</details>

<details><summary><b>The menu bar icon changed</b></summary>

A dimmed icon means capturing is paused, by you or because the app you are in is on
the ignored list. A warning triangle means something needs attention; open Clipz to
see what.

</details>

<details><summary><b>Something I copied is missing</b></summary>

Text over 1 MB, images over 256 MB and content marked as private are not kept.
Formatting over 8 MB, and images inside formatted text, are left out. Files are stored
as references, so an entry stops working if its file is moved or deleted.

</details>

<details><summary><b>My history was damaged</b></summary>

Clipz starts a new history and keeps the old one next to it as
`~/.clipz_history.json.corrupt-…`.

</details>

## Contributing

Clipz is a [Zig](https://ziglang.org) backend that watches the clipboard and a Rust
frontend built with [gpui](https://www.gpui.rs), the UI framework behind Zed.
[CONTRIBUTING.md](CONTRIBUTING.md) covers building, testing and releasing.

## License

[MIT](LICENSE)
