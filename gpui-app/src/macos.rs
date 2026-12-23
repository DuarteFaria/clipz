//! The parts of AppKit and friends that gpui does not cover.
#![allow(unexpected_cfgs)] // Raised inside objc's macros.

use crate::{app::Event, settings::IgnoredApp};
use cocoa::{
    appkit::{NSSquareStatusItemLength, NSStatusBar, NSStatusItem},
    base::{id, nil, NO, YES},
    foundation::{NSRect, NSString},
};
use futures::channel::mpsc::UnboundedSender;
use gpui::{point, px, Pixels, Point};
use objc::{
    class,
    declare::ClassDecl,
    msg_send,
    runtime::{Object, Sel},
    sel, sel_impl,
};
use std::{
    ffi::{c_void, CStr},
    sync::OnceLock,
};

static EVENTS: OnceLock<UnboundedSender<Event>> = OnceLock::new();

#[link(name = "ServiceManagement", kind = "framework")]
extern "C" {}

#[link(name = "ApplicationServices", kind = "framework")]
extern "C" {
    fn CGPreflightPostEventAccess() -> bool;
    fn CGRequestPostEventAccess() -> bool;
    fn CGEventCreateKeyboardEvent(source: *const c_void, key: u16, down: bool) -> *const c_void;
    fn CGEventSetFlags(event: *const c_void, flags: u64);
    fn CGEventPost(tap: u32, event: *const c_void);
    fn CFRelease(object: *const c_void);
}

fn emit(event: Event) {
    if let Some(events) = EVENTS.get() {
        let _ = events.unbounded_send(event);
    }
}

unsafe fn string(value: &str) -> id {
    let string = NSString::alloc(nil).init_str(value);
    msg_send![string, autorelease]
}

unsafe fn rust_string(value: id) -> Option<String> {
    if value == nil {
        return None;
    }
    let utf8 = NSString::UTF8String(value);
    Some(CStr::from_ptr(utf8).to_string_lossy().into_owned())
}

unsafe fn describe_app(app: id) -> Option<IgnoredApp> {
    if app == nil {
        return None;
    }
    Some(IgnoredApp {
        bundle_id: rust_string(msg_send![app, bundleIdentifier])?,
        name: rust_string(msg_send![app, localizedName])?,
    })
}

extern "C" fn status_item_clicked(_: &Object, _: Sel, _: id) {
    emit(Event::StatusItemClicked);
}

extern "C" fn app_activated(_: &Object, _: Sel, notification: id) {
    unsafe {
        let info: id = msg_send![notification, userInfo];
        let app: id = msg_send![info, objectForKey: string("NSWorkspaceApplicationKey")];
        emit(Event::AppActivated(describe_app(app)));
    }
}

/// Hides the Dock icon and keeps the blur behind the popover dark in any theme.
pub fn configure_app() {
    unsafe {
        let app: id = msg_send![class!(NSApplication), sharedApplication];
        let _: () = msg_send![app, setActivationPolicy: 1i64]; // Accessory
        let appearance: id =
            msg_send![class!(NSAppearance), appearanceNamed: string("NSAppearanceNameVibrantDark")];
        let _: () = msg_send![app, setAppearance: appearance];
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum StatusIcon {
    Normal,
    Paused,
    Attention,
}

pub struct StatusItem(id);

impl StatusItem {
    /// Also starts reporting which app is in front.
    pub fn install(events: UnboundedSender<Event>) -> Self {
        let _ = EVENTS.set(events);
        unsafe {
            let mut class = ClassDecl::new("ClipzEventHandler", class!(NSObject)).expect("installed once");
            class.add_method(
                sel!(statusItemClicked:),
                status_item_clicked as extern "C" fn(&Object, Sel, id),
            );
            class.add_method(
                sel!(appActivated:),
                app_activated as extern "C" fn(&Object, Sel, id),
            );
            let handler: id = msg_send![class.register(), new];

            let item = NSStatusBar::systemStatusBar(nil).statusItemWithLength_(NSSquareStatusItemLength);
            let _: () = msg_send![item, retain];
            let button = item.button();
            let _: () = msg_send![button, setTarget: handler];
            let _: () = msg_send![button, setAction: sel!(statusItemClicked:)];

            let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
            let center: id = msg_send![workspace, notificationCenter];
            let _: () = msg_send![center, addObserver: handler
                                             selector: sel!(appActivated:)
                                                 name: string("NSWorkspaceDidActivateApplicationNotification")
                                               object: nil];
            let status_item = Self(item);
            status_item.set_icon(StatusIcon::Normal);
            status_item
        }
    }

    pub fn set_icon(&self, icon: StatusIcon) {
        let (symbol, description) = match icon {
            StatusIcon::Normal => ("clipboard", "Clipz"),
            StatusIcon::Paused => ("clipboard", "Clipz, paused"),
            StatusIcon::Attention => ("exclamationmark.triangle", "Clipz needs attention"),
        };
        unsafe {
            let button = self.0.button();
            let image: id = msg_send![class!(NSImage), imageWithSystemSymbolName: string(symbol)
                                                        accessibilityDescription: string(description)];
            let _: () = msg_send![button, setImage: image];
            let _: () =
                msg_send![button, setAppearsDisabled: if icon == StatusIcon::Paused { YES } else { NO }];
        }
    }

    /// Where a window of `width` hangs from the icon, on whichever display it is.
    pub fn popover_origin(&self, width: f64) -> Option<Point<Pixels>> {
        unsafe {
            let window: id = msg_send![self.0.button(), window];
            let screen: id = msg_send![window, screen];
            if screen == nil {
                return None;
            }
            let icon: NSRect = msg_send![window, frame];
            let visible: NSRect = msg_send![screen, visibleFrame];
            // AppKit measures up from the bottom of the first display, gpui down
            // from its top. `mainScreen` is the focused display, not that one.
            let screens: id = msg_send![class!(NSScreen), screens];
            let primary: id = msg_send![screens, objectAtIndex: 0usize];
            let primary: NSRect = msg_send![primary, frame];
            Some(popover_origin(icon, visible, primary, width))
        }
    }
}

fn popover_origin(icon: NSRect, visible: NSRect, primary: NSRect, width: f64) -> Point<Pixels> {
    const MARGIN: f64 = 8.0;
    let left = visible.origin.x + MARGIN;
    let right = visible.origin.x + visible.size.width - width - MARGIN;
    let x = (icon.origin.x + (icon.size.width - width) / 2.0)
        .min(right)
        .max(left);
    let y = primary.origin.y + primary.size.height - icon.origin.y + MARGIN / 2.0;
    point(px(x as f32), px(y as f32))
}

pub fn frontmost_app() -> Option<IgnoredApp> {
    unsafe {
        let workspace: id = msg_send![class!(NSWorkspace), sharedWorkspace];
        describe_app(msg_send![workspace, frontmostApplication])
    }
}

/// Asks for permission the first time; macOS only ever shows that prompt once.
pub fn can_paste() -> bool {
    unsafe { CGPreflightPostEventAccess() || CGRequestPostEventAccess() }
}

pub fn paste() {
    const KEY_V: u16 = 9;
    const COMMAND: u64 = 1 << 20;
    const SESSION_EVENT_TAP: u32 = 1;
    for down in [true, false] {
        unsafe {
            let event = CGEventCreateKeyboardEvent(std::ptr::null(), KEY_V, down);
            CGEventSetFlags(event, COMMAND);
            CGEventPost(SESSION_EVENT_TAP, event);
            CFRelease(event);
        }
    }
}

pub fn open_accessibility_settings(cx: &gpui::App) {
    cx.open_url("x-apple.systempreferences:com.apple.preference.security?Privacy_Accessibility");
}

unsafe fn login_item() -> id {
    msg_send![class!(SMAppService), mainAppService]
}

pub fn opens_at_login() -> bool {
    const ENABLED: i64 = 1;
    let status: i64 = unsafe { msg_send![login_item(), status] };
    status == ENABLED
}

pub fn set_opens_at_login(enabled: bool) -> Result<(), String> {
    unsafe {
        let mut error: id = nil;
        let done: bool = if enabled {
            msg_send![login_item(), registerAndReturnError: &mut error]
        } else {
            msg_send![login_item(), unregisterAndReturnError: &mut error]
        };
        if done || error == nil {
            return Ok(());
        }
        Err(rust_string(msg_send![error, localizedDescription]).unwrap_or_default())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cocoa::foundation::{NSPoint, NSSize};

    fn rect(x: f64, y: f64, width: f64, height: f64) -> NSRect {
        NSRect::new(NSPoint::new(x, y), NSSize::new(width, height))
    }

    #[test]
    fn popover_hangs_from_the_icon_on_every_display() {
        let primary = rect(0., 0., 1440., 900.);
        let origin = |icon, visible| popover_origin(icon, visible, primary, 360.);
        assert_eq!(
            origin(rect(700., 876., 24., 24.), rect(0., 0., 1440., 876.)),
            point(px(532.), px(28.))
        );
        // Clamped to the right edge.
        assert_eq!(
            origin(rect(1400., 876., 24., 24.), rect(0., 0., 1440., 876.)).x,
            px(1072.)
        );
        // A taller display to the left, whose top is above the primary's.
        let left = rect(-1920., 0., 1920., 1056.);
        assert_eq!(
            origin(rect(-1000., 1056., 24., 24.), left),
            point(px(-1168.), px(-152.))
        );
    }
}
