use crate::{
    macos,
    popover::{icon_button, text_button, Page, Popover, AMBER, HAIRLINE, INK, PAPER, TEXT_SOFT, WELL},
    settings::{hotkey_from, shortcut_label},
};
use gpui::{div, prelude::*, px, rgb, rgba, Context, KeyDownEvent, SharedString, Window};

const HISTORY_SIZES: [(usize, &str); 4] = [(50, "50"), (200, "200"), (500, "500"), (1000, "1000")];
const EXPIRY_DAYS: [(u16, &str); 4] = [(1, "Day"), (7, "Week"), (30, "Month"), (0, "Forever")];

impl Popover {
    pub fn record_shortcut(&mut self, event: &KeyDownEvent, _: &mut Window, cx: &mut Context<Self>) {
        cx.stop_propagation();
        cx.notify();
        if event.keystroke.key == "escape" {
            self.recording = false;
            self.recording_hint = None;
            return;
        }
        let Some(hotkey) = hotkey_from(&event.keystroke) else {
            self.recording_hint = Some("Use ⌘, ⌥ or ⌃ with another key.".into());
            return;
        };
        if self.clipz.update(cx, |clipz, cx| clipz.set_shortcut(hotkey, cx)) {
            self.recording = false;
            self.recording_hint = None;
        } else {
            let label = shortcut_label(&hotkey.into_string());
            self.recording_hint = Some(format!("{label} is taken by another app.").into());
        }
    }

    pub fn render_settings(&mut self, cx: &mut Context<Self>) -> impl IntoElement {
        let clipz = self.clipz.read(cx);
        let settings = clipz.settings.clone();
        // Clipz never comes to the front itself, so this is the app behind it.
        let candidate = clipz
            .frontmost
            .clone()
            .filter(|app| !settings.ignores(&app.bundle_id));
        let at_login = macos::opens_at_login();

        let shortcut = if self.recording {
            SharedString::from("Press keys…")
        } else {
            shortcut_label(&settings.shortcut).into()
        };
        let shortcut = text_button("shortcut", shortcut)
            .when(self.recording, |el| el.text_color(rgb(AMBER)))
            .on_click(cx.listener(|this, _, _, cx| {
                this.recording = !this.recording;
                this.recording_hint = None;
                cx.notify();
            }));

        let ignored = settings.ignored_apps.iter().enumerate().map(|(index, app)| {
            row(app.name.clone(), None).child(div().id(index).child(
                icon_button("close", "Stop ignoring", TEXT_SOFT).on_click(cx.listener(
                    move |this, _, _, cx| {
                        this.clipz.update(cx, |clipz, cx| {
                            clipz.update_settings(|settings| drop(settings.ignored_apps.remove(index)), cx)
                        });
                    },
                )),
            ))
        });
        let ignored: Vec<_> = ignored.collect();

        div()
            .id("settings")
            .flex()
            .flex_col()
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .px(px(16.0))
            .py(px(6.0))
            .text_size(px(13.0))
            .child(row("Shortcut", self.recording_hint.clone()).child(shortcut))
            .child(
                row(
                    "Paste on select",
                    Some("Types ⌘V for you. Needs Accessibility access.".into()),
                )
                .child(toggle(
                    "auto-paste",
                    settings.auto_paste,
                    cx,
                    |this, enabled, cx| {
                        if enabled && !macos::can_paste() {
                            macos::open_accessibility_settings(cx);
                        }
                        this.clipz.update(cx, |clipz, cx| {
                            clipz.update_settings(|settings| settings.auto_paste = enabled, cx)
                        });
                    },
                )),
            )
            .child(
                row("Open at login", None).child(toggle("at-login", at_login, cx, |this, enabled, cx| {
                    if let Err(error) = macos::set_opens_at_login(enabled) {
                        this.clipz.update(cx, |clipz, cx| {
                            let message = format!("Open at login could not be changed: {error}");
                            clipz.report(crate::backend::ErrorSource::Command, message, cx)
                        });
                    }
                })),
            )
            .child(heading("History"))
            .child(row("Keep", None).child(choices(
                HISTORY_SIZES,
                settings.max_entries,
                cx,
                |this, value, cx| {
                    this.clipz.update(cx, |clipz, cx| {
                        clipz.update_settings(|settings| settings.max_entries = value, cx)
                    });
                },
            )))
            .child(row("Keep for", None).child(choices(
                EXPIRY_DAYS,
                settings.expire_days,
                cx,
                |this, value, cx| {
                    this.clipz.update(cx, |clipz, cx| {
                        clipz.update_settings(|settings| settings.expire_days = value, cx)
                    });
                },
            )))
            .child(
                row(
                    "Clear history",
                    Some("Keeps pins and the current entry. ⌘Z undoes it.".into()),
                )
                .child(text_button("clear", "Clear").on_click(cx.listener(
                    |this, _, _, cx| {
                        this.clipz.update(cx, |clipz, cx| clipz.clear(cx));
                        this.show(Page::History, cx);
                    },
                ))),
            )
            .child(heading("Never capture from"))
            .children(ignored)
            .children(candidate.map(|app| {
                row(app.name.clone(), Some("The app you are in now".into())).child(
                    text_button("ignore", "Ignore").on_click(cx.listener(move |this, _, _, cx| {
                        let app = app.clone();
                        this.clipz.update(cx, |clipz, cx| {
                            clipz.update_settings(|settings| settings.ignored_apps.push(app), cx)
                        });
                    })),
                )
            }))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mt(px(14.0))
                    .py(px(10.0))
                    .border_t_1()
                    .border_color(rgba(HAIRLINE))
                    .text_color(rgb(TEXT_SOFT))
                    .child(concat!("Clipz ", env!("CARGO_PKG_VERSION")))
                    .child(
                        div()
                            .flex()
                            .gap(px(8.0))
                            .child(text_button("whats-new", "What's new").on_click(cx.listener(
                                |this, _, _, cx| {
                                    cx.open_url(concat!(
                                        "https://github.com/DuarteFaria/clipz/releases/tag/v",
                                        env!("CARGO_PKG_VERSION")
                                    ));
                                    this.clipz.update(cx, |clipz, cx| clipz.close(cx));
                                },
                            )))
                            .child(text_button("quit", "Quit  ⌘Q").on_click(|_, _, cx| cx.quit())),
                    ),
            )
    }
}

fn heading(title: &'static str) -> impl IntoElement {
    div()
        .pt(px(14.0))
        .pb(px(4.0))
        .text_size(px(11.0))
        .text_color(rgb(TEXT_SOFT))
        .child(title)
}

fn row(label: impl Into<SharedString>, hint: Option<SharedString>) -> gpui::Div {
    div().flex().items_center().gap(px(12.0)).min_h(px(38.0)).child(
        div()
            .flex_1()
            .min_w_0()
            .child(div().text_ellipsis().line_clamp(1).child(label.into()))
            .children(hint.map(|hint| div().text_size(px(11.0)).text_color(rgb(TEXT_SOFT)).child(hint))),
    )
}

fn toggle(
    id: &'static str,
    on: bool,
    cx: &mut Context<Popover>,
    change: impl Fn(&mut Popover, bool, &mut Context<Popover>) + 'static,
) -> impl IntoElement {
    div()
        .id(id)
        .flex()
        .flex_shrink_0()
        .items_center()
        .w(px(34.0))
        .h(px(20.0))
        .p(px(2.0))
        .rounded_full()
        .cursor_pointer()
        .bg(if on { rgb(AMBER) } else { rgba(0xffffff2e) })
        .when(on, |el| el.justify_end())
        .child(div().size(px(16.0)).rounded_full().bg(rgb(PAPER)))
        .on_click(cx.listener(move |this, _, _, cx| {
            change(this, !on, cx);
            cx.notify();
        }))
}

fn choices<T: Copy + PartialEq + 'static, const N: usize>(
    options: [(T, &'static str); N],
    current: T,
    cx: &mut Context<Popover>,
    change: impl Fn(&mut Popover, T, &mut Context<Popover>) + Copy + 'static,
) -> impl IntoElement {
    div()
        .flex()
        .flex_shrink_0()
        .p(px(2.0))
        .rounded(px(7.0))
        .bg(rgba(WELL))
        .children(options.map(|(value, label)| {
            div()
                .id(label)
                .px(px(8.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .text_size(px(12.0))
                .cursor_pointer()
                .when(value == current, |el| el.bg(rgb(PAPER)).text_color(rgb(INK)))
                .child(label)
                .on_click(cx.listener(move |this, _, _, cx| change(this, value, cx)))
        }))
}
