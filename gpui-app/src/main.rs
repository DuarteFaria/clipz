mod app;
mod backend;
mod entry;
mod macos;
mod popover;
mod preview;
mod settings;
mod settings_page;
mod thumbnail;

use app::{Clipz, Event};
use futures::{channel::mpsc, StreamExt};
use global_hotkey::{GlobalHotKeyEvent, HotKeyState};
use gpui::{App, AppContext, Application, AssetSource, SharedString};
use std::borrow::Cow;

struct Icons;

macro_rules! icons {
    ($($name:literal),* $(,)?) => {
        impl AssetSource for Icons {
            fn load(&self, path: &str) -> gpui::Result<Option<Cow<'static, [u8]>>> {
                Ok(match path {
                    $($name => Some(Cow::Borrowed(include_bytes!(concat!("../icons/", $name, ".svg")))),)*
                    _ => None,
                })
            }

            fn list(&self, _: &str) -> gpui::Result<Vec<SharedString>> {
                Ok(vec![$($name.into()),*])
            }
        }
    };
}
icons!("back", "close", "file", "gear", "image", "link", "pause", "pin", "play", "search", "text", "trash");

fn main() {
    let (events, mut received) = mpsc::unbounded();
    let application = Application::new().with_assets(Icons);

    let reopened = events.clone();
    // Opening Clipz again, for example from Spotlight, shows the popover.
    application.on_reopen(move |_| {
        let _ = reopened.unbounded_send(Event::Hotkey);
    });

    application.run(move |cx: &mut App| {
        macos::configure_app();
        popover::bind_keys(cx);

        let hotkey_events = events.clone();
        GlobalHotKeyEvent::set_event_handler(Some(move |event: GlobalHotKeyEvent| {
            if event.state == HotKeyState::Pressed {
                let _ = hotkey_events.unbounded_send(Event::Hotkey);
            }
        }));

        let clipz = cx.new(|cx| Clipz::new(events, cx));
        cx.spawn(async move |cx| {
            while let Some(event) = received.next().await {
                if clipz.update(cx, |clipz, cx| clipz.handle(event, cx)).is_err() {
                    break;
                }
            }
        })
        .detach();
    });
}
