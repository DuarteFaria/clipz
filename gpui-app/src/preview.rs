#![allow(unexpected_cfgs)] // Raised inside objc's macros.

use crate::{
    entry::EntryKind,
    thumbnail::{decode, draw, ThumbnailSize},
};
use block::ConcreteBlock;
use cocoa::{
    base::{id, nil},
    foundation::{NSSize, NSString},
};
use futures::channel::oneshot;
use gpui::{App, Asset, RenderImage, SharedString};
use image::{Frame, RgbaImage};
use objc::{class, msg_send, rc::autoreleasepool, sel, sel_impl};
use std::{cell::Cell, fs::File, future::Future, io::Read, path::Path, path::PathBuf, sync::Arc};

/// In device pixels; what fits between the margins of the popover.
const LONGEST_EDGE: u32 = 696;
const TEXT_BYTES: u64 = 64 * 1024;

/// What an image or file entry shows when previewed.
#[derive(Clone)]
pub enum Preview {
    Text(SharedString),
    Image(Arc<RenderImage>),
}

impl Asset for Preview {
    type Source = (PathBuf, EntryKind);
    type Output = Option<Self>;

    #[allow(clippy::manual_async_fn)] // An async fn would hold on to App, which is not Send.
    fn load((path, kind): Self::Source, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            // Quick Look has an icon even for files that do not exist.
            let is_file = path.metadata().ok()?.is_file();
            let pixels = if kind == EntryKind::Image {
                autoreleasepool(|| unsafe { decode(path.to_str()?, ThumbnailSize::Within(LONGEST_EDGE)) })?.0
            } else if let Some(text) = is_file.then(|| read_text(&path)).flatten() {
                return Some(Self::Text(text.into()));
            } else {
                quick_look(path.to_str()?).await.ok()??
            };
            Some(Self::Image(Arc::new(RenderImage::new(vec![Frame::new(pixels)]))))
        }
    }
}

/// The start of a text file. Quick Look would draw it as a tiny page.
fn read_text(path: &Path) -> Option<String> {
    let drawn = |extension: &std::ffi::OsStr| {
        extension.eq_ignore_ascii_case("svg") || extension.eq_ignore_ascii_case("rtf")
    };
    if path.extension().is_some_and(drawn) {
        return None;
    }
    let mut bytes = Vec::new();
    File::open(path)
        .ok()?
        .take(TEXT_BYTES)
        .read_to_end(&mut bytes)
        .ok()?;
    if let Err(error) = std::str::from_utf8(&bytes) {
        // Only the last character may be incomplete, cut by the limit.
        if error.error_len().is_some() {
            return None;
        }
        bytes.truncate(error.valid_up_to());
    }
    let text = String::from_utf8(bytes).ok()?;
    (!text.is_empty() && !text.contains('\0')).then_some(text)
}

/// Falls back to the file's icon.
fn quick_look(path: &str) -> oneshot::Receiver<Option<RgbaImage>> {
    const ANY_REPRESENTATION: usize = usize::MAX;
    const SCALE: f64 = 2.0;
    let (sender, receiver) = oneshot::channel();
    let sender = Cell::new(Some(sender));
    let done = ConcreteBlock::new(move |representation: id, _error: id| {
        let pixels = (representation != nil).then(|| unsafe {
            draw(
                msg_send![representation, CGImage],
                ThumbnailSize::Within(LONGEST_EDGE),
            )
        });
        if let Some(sender) = sender.take() {
            let _ = sender.send(pixels);
        }
    })
    .copy();
    autoreleasepool(|| unsafe {
        let path: id = msg_send![NSString::alloc(nil).init_str(path), autorelease];
        let url: id = msg_send![class!(NSURL), fileURLWithPath: path];
        let edge = LONGEST_EDGE as f64 / SCALE;
        let request: id = msg_send![class!(QLThumbnailGenerationRequest), alloc];
        let request: id = msg_send![request, initWithFileAtURL: url
                                                          size: NSSize::new(edge, edge)
                                                         scale: SCALE
                                           representationTypes: ANY_REPRESENTATION];
        let request: id = msg_send![request, autorelease];
        let generator: id = msg_send![class!(QLThumbnailGenerator), sharedGenerator];
        let _: () = msg_send![generator, generateBestRepresentationForRequest: request
                                                            completionHandler: &*done];
    });
    receiver
}

#[link(name = "QuickLookThumbnailing", kind = "framework")]
extern "C" {}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_readable_text_is_previewed_as_text() {
        let folder = std::env::temp_dir().join(format!("clipz-preview-{}", std::process::id()));
        std::fs::create_dir_all(&folder).unwrap();
        let read = |name: &str, content: &[u8]| {
            let path = folder.join(name);
            std::fs::write(&path, content).unwrap();
            read_text(&path)
        };
        assert_eq!(read("notes", "olá\n".as_bytes()).as_deref(), Some("olá\n"));
        assert_eq!(read("photo.jpg", b"\xff\xd8\xff"), None);
        assert_eq!(read("data.bin", b"a\0b"), None);
        assert_eq!(read("logo.SVG", b"<svg/>"), None);
        // The limit falls inside the last character.
        let long = format!("x{}", "é".repeat(TEXT_BYTES as usize));
        assert_eq!(
            read("long.txt", long.as_bytes()).unwrap().len() as u64,
            TEXT_BYTES - 1
        );
        std::fs::remove_dir_all(folder).unwrap();
    }
}
