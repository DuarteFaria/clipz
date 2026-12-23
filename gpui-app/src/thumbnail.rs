#![allow(unexpected_cfgs)] // Raised inside objc's macros.

use cocoa::{
    base::{id, nil, YES},
    foundation::{NSPoint, NSRect, NSSize, NSString},
};
use gpui::{App, Asset, RenderImage};
use image::{Frame, RgbaImage};
use objc::{class, msg_send, rc::autoreleasepool, sel, sel_impl};
use std::{ffi::c_void, future::Future, path::PathBuf, sync::Arc};

/// Images scaled by ImageIO, which never holds the full-size pixels. gpui would
/// keep them for as long as the app runs, about 100 MB for one 5K image.
pub struct Thumbnail;

#[derive(Clone, Copy)]
pub enum ThumbnailSize {
    /// Cropped to a square, in device pixels.
    Square(u32),
    /// Scaled down to fit a square, in device pixels.
    Within(u32),
}

#[derive(Clone)]
pub struct LoadedThumbnail {
    pub image: Arc<RenderImage>,
    pub original_size: (u32, u32),
}

impl Asset for Thumbnail {
    type Source = PathBuf;
    type Output = Option<LoadedThumbnail>;

    #[allow(clippy::manual_async_fn)] // An async fn would hold on to App, which is not Send.
    fn load(path: Self::Source, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let (pixels, original_size) =
                autoreleasepool(|| unsafe { decode(path.to_str()?, ThumbnailSize::Square(64)) })?;
            Some(LoadedThumbnail {
                image: Arc::new(RenderImage::new(vec![Frame::new(pixels)])),
                original_size,
            })
        }
    }
}

/// The icon of an installed app, by bundle ID.
pub struct AppIcon;

impl Asset for AppIcon {
    type Source = String;
    type Output = Option<Arc<RenderImage>>;

    #[allow(clippy::manual_async_fn)]
    fn load(bundle_id: String, _: &mut App) -> impl Future<Output = Self::Output> + Send + 'static {
        async move {
            let pixels = autoreleasepool(|| unsafe { app_icon(&bundle_id) })?;
            Some(Arc::new(RenderImage::new(vec![Frame::new(pixels)])))
        }
    }
}

unsafe fn app_icon(bundle_id: &str) -> Option<RgbaImage> {
    const EDGE: u32 = 24;
    let bundle_id: id = msg_send![NSString::alloc(nil).init_str(bundle_id), autorelease];
    let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
    let url: id = msg_send![workspace, URLForApplicationWithBundleIdentifier: bundle_id];
    if url == nil {
        return None;
    }
    let path: id = msg_send![url, path];
    let icon: id = msg_send![workspace, iconForFile: path];
    let mut bounds = NSRect::new(NSPoint::new(0.0, 0.0), NSSize::new(EDGE.into(), EDGE.into()));
    let image: id = msg_send![icon, CGImageForProposedRect: &mut bounds context: nil hints: nil];
    Some(draw(image, ThumbnailSize::Square(EDGE)))
}

/// The scaled pixels in the BGRA order gpui renders, and the original size.
pub unsafe fn decode(path: &str, size: ThumbnailSize) -> Option<(RgbaImage, (u32, u32))> {
    let path: id = msg_send![NSString::alloc(nil).init_str(path), autorelease];
    let url: id = msg_send![class!(NSURL), fileURLWithPath: path];
    let source = autoreleased(CGImageSourceCreateWithURL(url, nil))?;
    let properties = autoreleased(CGImageSourceCopyPropertiesAtIndex(source, 0, nil))?;
    let property = |key: id| -> u32 {
        let number: id = msg_send![properties, objectForKey: key];
        msg_send![number, unsignedIntValue]
    };
    let original = (
        property(kCGImagePropertyPixelWidth),
        property(kCGImagePropertyPixelHeight),
    );
    let (long, short) = (original.0.max(original.1), original.0.min(original.1));

    if short == 0 {
        return None;
    }

    let longest_edge = match size {
        ThumbnailSize::Square(edge) => (edge * long).div_ceil(short),
        ThumbnailSize::Within(edge) => edge,
    };
    let options: id = msg_send![class!(NSMutableDictionary), dictionary];
    let yes: id = msg_send![class!(NSNumber), numberWithBool: YES];
    let longest_edge: id = msg_send![class!(NSNumber), numberWithUnsignedInt: longest_edge];
    let _: () = msg_send![options, setObject: yes forKey: kCGImageSourceCreateThumbnailFromImageAlways];
    let _: () = msg_send![options, setObject: yes forKey: kCGImageSourceCreateThumbnailWithTransform];
    let _: () = msg_send![options, setObject: longest_edge forKey: kCGImageSourceThumbnailMaxPixelSize];
    let scaled = autoreleased(CGImageSourceCreateThumbnailAtIndex(source, 0, options))?;
    Some((draw(scaled, size), original))
}

/// The pixels of a CGImage that is already about the right size.
pub unsafe fn draw(scaled: id, size: ThumbnailSize) -> RgbaImage {
    let (scaled_width, scaled_height) = (CGImageGetWidth(scaled) as f64, CGImageGetHeight(scaled) as f64);
    let (width, height, zoom) = match size {
        ThumbnailSize::Square(edge) => (edge, edge, edge as f64 / scaled_width.min(scaled_height)),
        ThumbnailSize::Within(_) => (scaled_width as u32, scaled_height as u32, 1.0),
    };
    let drawn = NSSize::new(scaled_width * zoom, scaled_height * zoom);
    let origin = NSPoint::new(
        (width as f64 - drawn.width) / 2.0,
        (height as f64 - drawn.height) / 2.0,
    );

    let mut pixels = RgbaImage::new(width, height);
    let colors = CGColorSpaceCreateDeviceRGB();
    let context = CGBitmapContextCreate(
        pixels.as_mut_ptr().cast(),
        width as usize,
        height as usize,
        8,
        width as usize * 4,
        colors,
        BGRA_PREMULTIPLIED,
    );
    CGContextDrawImage(context, NSRect::new(origin, drawn), scaled);
    CGContextRelease(context);
    CGColorSpaceRelease(colors);

    // Core Graphics multiplies the colors by alpha, gpui expects them without.
    for pixel in pixels.pixels_mut() {
        let [colors @ .., alpha] = &mut pixel.0;
        if *alpha > 0 {
            for color in colors {
                *color = (*color as u32 * 255 / *alpha as u32).min(255) as u8;
            }
        }
    }
    pixels
}

unsafe fn autoreleased(object: id) -> Option<id> {
    (!object.is_null()).then(|| msg_send![object, autorelease])
}

/// kCGImageAlphaPremultipliedFirst | kCGBitmapByteOrder32Little
const BGRA_PREMULTIPLIED: u32 = 2 | 2 << 12;

#[link(name = "ImageIO", kind = "framework")]
extern "C" {
    static kCGImagePropertyPixelWidth: id;
    static kCGImagePropertyPixelHeight: id;
    static kCGImageSourceCreateThumbnailFromImageAlways: id;
    static kCGImageSourceCreateThumbnailWithTransform: id;
    static kCGImageSourceThumbnailMaxPixelSize: id;

    fn CGImageSourceCreateWithURL(url: id, options: id) -> id;
    fn CGImageSourceCopyPropertiesAtIndex(source: id, index: usize, options: id) -> id;
    fn CGImageSourceCreateThumbnailAtIndex(source: id, index: usize, options: id) -> id;
    fn CGImageGetWidth(image: id) -> usize;
    fn CGImageGetHeight(image: id) -> usize;
    fn CGColorSpaceCreateDeviceRGB() -> *mut c_void;
    fn CGColorSpaceRelease(colors: *mut c_void);
    fn CGBitmapContextCreate(
        data: *mut c_void,
        width: usize,
        height: usize,
        bits_per_component: usize,
        bytes_per_row: usize,
        colors: *mut c_void,
        bitmap_info: u32,
    ) -> *mut c_void;
    fn CGContextDrawImage(context: *mut c_void, rect: NSRect, image: id);
    fn CGContextRelease(context: *mut c_void);
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::Rgba;

    #[test]
    fn thumbnails_are_small_never_enlarged_and_keep_their_colors() {
        let path = std::env::temp_dir().join(format!("clipz-thumbnail-{}.png", std::process::id()));
        let load = |width, height, size| {
            RgbaImage::from_pixel(width, height, Rgba([200, 100, 0, 128]))
                .save(&path)
                .unwrap();
            let (pixels, original) = unsafe { decode(path.to_str().unwrap(), size) }.unwrap();
            assert_eq!(original, (width, height));
            let center = pixels.get_pixel(pixels.width() / 2, pixels.height() / 2).0;
            for (actual, expected) in center.into_iter().zip([0u8, 100, 200, 128]) {
                assert!(actual.abs_diff(expected) <= 3, "{center:?}");
            }
            pixels.dimensions()
        };
        assert_eq!(load(4000, 100, ThumbnailSize::Square(56)), (56, 56));
        assert_eq!(load(2000, 1000, ThumbnailSize::Within(700)), (700, 350));
        assert_eq!(load(20, 10, ThumbnailSize::Within(700)), (20, 10));

        std::fs::write(&path, "not an image").unwrap();
        assert!(unsafe { decode(path.to_str().unwrap(), ThumbnailSize::Square(56)) }.is_none());
        std::fs::remove_file(path).unwrap();
    }
}
