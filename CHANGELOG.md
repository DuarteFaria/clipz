# Changelog

## 1.2.0

[![Source apps, formatting, file previews and undo in Clipz](https://github.com/DuarteFaria/clipz/raw/main/docs/media/1.2.0.webp)](https://github.com/DuarteFaria/clipz/releases/download/v1.2.0/clipz-new-features.mp4)

[Watch the 30-second video, with sound](https://github.com/DuarteFaria/clipz/releases/download/v1.2.0/clipz-new-features.mp4)

### New

- Every entry shows the app it was copied in. Type the app's name to find it.
- Formatting is kept. Return pastes it as it was, ⇧Return pastes only the text.
- ⌘Y previews files too: PDFs, documents, images and text files.
- ⌘Z brings back what you deleted, even the whole history, for about five minutes.
- Settings links to what's new in your version.

### Better

- Pointing at an entry highlights the whole row evenly, and long labels fade out before
  its buttons.

### Good to know

- Entries copied before this version have no app or formatting.
- A deleted image or its formatting stays on disk until it can no longer be undone:
  about five minutes, or until you quit.
- macOS may ask for permission the first time you preview a file in Desktop, Documents
  or Downloads.
- Clipz is not notarized. macOS may ask you to grant Accessibility access again after an
  update.

## 1.1.0

[![Clipz in use: opening the history, searching, previewing images, pinning and settings](https://github.com/DuarteFaria/clipz/raw/main/docs/media/showcase.webp)](https://github.com/DuarteFaria/clipz/releases/download/v1.1.0/clipz-showcase.mp4)

[Watch the 35-second video, with sound](https://github.com/DuarteFaria/clipz/releases/download/v1.1.0/clipz-showcase.mp4)

Close to a full rewrite: faster, redesigned, and with a settings page.

### New

- A redesigned popover and a new app icon.
- Search ignores accents: typing "sao paulo" finds "São Paulo".
- ⌘1 to ⌘9 copy an entry directly, ⌘Y previews it, and ⌘O opens a link or shows a file
  in Finder.
- Settings (⌘,) for the shortcut, history size (50 to 1000 entries), how long entries
  are kept, and opening at login.
- Paste on select types ⌘V for you. It needs Accessibility access.
- Pause capturing, or list apps Clipz should never capture from.
- Several files copied together are kept as one entry.

### Better

- Clipboard capture no longer launches a separate process each time.
- Entries that password managers mark as private are skipped.
- About 38 MB of memory in total, and next to no CPU when idle.
- Large images no longer stay in memory at full size.

### Good to know

- The default shortcut is now ⇧⌘V. If you set your own, it is kept.
- Your history and pins carry over from earlier versions.
- Clipz is not notarized. macOS may ask you to grant Accessibility access again after an
  update.
- Requires an Apple silicon Mac with macOS 13 or later.

## Earlier versions

See the [releases page](https://github.com/DuarteFaria/clipz/releases).
