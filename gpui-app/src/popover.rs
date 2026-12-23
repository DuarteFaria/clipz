use crate::{
    app::{Clipz, Event},
    entry::{age, parse_color, search, shorten_home, Entry, EntryKind},
    preview::Preview,
    thumbnail::{AppIcon, LoadedThumbnail, Thumbnail},
};
use futures::{channel::mpsc::UnboundedSender, FutureExt};
use gpui::{
    actions, canvas, div, img, linear_color_stop, linear_gradient, prelude::*, px, rgb, rgba, svg,
    uniform_list, AnyElement, AnyView, App, Bounds, ClickEvent, Context, ElementInputHandler, Entity,
    EntityInputHandler, FocusHandle, Focusable, FontWeight, Hsla, KeyBinding, ObjectFit, Pixels, Point,
    Render, ScrollHandle, ScrollStrategy, SharedString, Subscription, UTF16Selection,
    UniformListScrollHandle, Window,
};
use std::{ops::Range, path::PathBuf, rc::Rc};

actions!(
    clipz,
    [
        Previous,
        Next,
        PageUp,
        PageDown,
        First,
        Last,
        Copy,
        CopyPlain,
        Undo,
        TogglePin,
        Delete,
        OpenOriginal,
        TogglePreview,
        Backspace,
        DeleteWord,
        ClearQuery,
        PasteQuery,
        Cancel,
        ToggleSettings,
        Quit
    ]
);

#[derive(Clone, PartialEq, gpui::Action)]
#[action(namespace = clipz, no_json)]
struct CopyNth(usize);

const CONTEXT: &str = "Popover";
const PAGE_ROWS: isize = 7;
const ROW_HEIGHT: f32 = 48.0;
/// Previewing is for recognising an entry; laying out a megabyte is not.
const PREVIEW_CHARS: usize = 20_000;
const PREVIEW_HEIGHT: f32 = 310.0;

// A dark tray holding paper slips: the selected clip is the slip pulled out.
pub const PAPER: u32 = 0xf4ecdc;
pub const INK: u32 = 0x1b1710;
pub const INK_SOFT: u32 = 0x6b5f49;
pub const TEXT: u32 = 0xf1ebdf;
pub const TEXT_SOFT: u32 = 0xaaa08d;
pub const AMBER: u32 = 0xf0a830;
pub const RED: u32 = 0xff7a66;
const TRAY: u32 = 0x17130ce6;
/// Opaque, so the buttons of a hovered row can cover the end of its label unnoticed.
const HOVERED: u32 = 0x3b362d;
pub const WELL: u32 = 0xffffff12;
pub const HAIRLINE: u32 = 0xffffff1a;

pub fn bind_keys(cx: &mut App) {
    let context = Some(CONTEXT);
    cx.bind_keys([
        KeyBinding::new("up", Previous, context),
        KeyBinding::new("down", Next, context),
        KeyBinding::new("pageup", PageUp, context),
        KeyBinding::new("pagedown", PageDown, context),
        KeyBinding::new("cmd-up", First, context),
        KeyBinding::new("cmd-down", Last, context),
        KeyBinding::new("enter", Copy, context),
        KeyBinding::new("shift-enter", CopyPlain, context),
        KeyBinding::new("cmd-z", Undo, context),
        KeyBinding::new("cmd-p", TogglePin, context),
        KeyBinding::new("cmd-backspace", Delete, context),
        KeyBinding::new("cmd-o", OpenOriginal, context),
        KeyBinding::new("cmd-y", TogglePreview, context),
        KeyBinding::new("backspace", Backspace, context),
        KeyBinding::new("alt-backspace", DeleteWord, context),
        KeyBinding::new("cmd-a", ClearQuery, context),
        KeyBinding::new("cmd-v", PasteQuery, context),
        KeyBinding::new("escape", Cancel, context),
        KeyBinding::new("cmd-,", ToggleSettings, context),
        KeyBinding::new("cmd-q", Quit, context),
    ]);
    cx.bind_keys((1..=9).map(|n| KeyBinding::new(&format!("cmd-{n}"), CopyNth(n - 1), context)));
    cx.on_action(|_: &Quit, cx| cx.quit());
}

#[derive(Clone, Copy, PartialEq)]
pub enum Page {
    History,
    Preview,
    Settings,
}

pub struct Popover {
    pub clipz: Entity<Clipz>,
    pub focus: FocusHandle,
    pub page: Page,
    /// Settings: listening for a new shortcut, and what was wrong with the last one.
    pub recording: bool,
    pub recording_hint: Option<SharedString>,
    entries: Rc<[Entry]>,
    query: String,
    // Uncommitted input, such as a dead key waiting for its letter.
    marked: Option<Range<usize>>,
    results: Vec<usize>,
    // None until the user moves, so new copies do not strand the default.
    selected: Option<u64>,
    list: UniformListScrollHandle,
    preview_scroll: ScrollHandle,
    previewed: Option<(PathBuf, EntryKind)>,
    _subscriptions: [Subscription; 3],
}

impl Focusable for Popover {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

/// The clip before the current one is what reopening the history is for.
fn default_selection(entries: &[Entry], results: &[usize], searching: bool) -> usize {
    if searching {
        return 0;
    }
    let find = |wanted: fn(&Entry) -> bool| results.iter().position(|index| wanted(&entries[*index]));
    find(|entry| !entry.is_current && !entry.pinned)
        .or_else(|| find(|entry| !entry.is_current))
        .unwrap_or(0)
}

impl Popover {
    pub fn new(
        clipz: Entity<Clipz>,
        events: UnboundedSender<Event>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        window.focus(&focus);
        let entries = clipz.read(cx).entries.clone();
        let subscriptions = [
            cx.observe(&clipz, |this, clipz, cx| {
                let entries = clipz.read(cx).entries.clone();
                if !Rc::ptr_eq(&entries, &this.entries) {
                    this.entries = entries;
                    this.results = search(&this.entries, &this.query);
                }
                cx.notify();
            }),
            cx.observe_window_activation(window, move |_, window, _| {
                if !window.is_window_active() {
                    let _ = events.unbounded_send(Event::PopoverBlurred);
                }
            }),
            cx.on_release(|this, cx| this.keep_only_preview(None, None, cx)),
        ];
        Self {
            clipz,
            focus,
            page: Page::History,
            recording: false,
            recording_hint: None,
            results: search(&entries, ""),
            entries,
            query: String::new(),
            marked: None,
            selected: None,
            list: UniformListScrollHandle::new(),
            preview_scroll: ScrollHandle::new(),
            previewed: None,
            _subscriptions: subscriptions,
        }
    }

    // ---------- Selection ----------

    fn position(&self) -> usize {
        self.selected
            .and_then(|id| {
                self.results
                    .iter()
                    .position(|index| self.entries[*index].id == id)
            })
            .unwrap_or_else(|| default_selection(&self.entries, &self.results, !self.query.is_empty()))
    }

    fn entry_at(&self, position: usize) -> Option<&Entry> {
        self.results.get(position).map(|index| &self.entries[*index])
    }

    fn select_position(&mut self, position: usize, cx: &mut Context<Self>) {
        self.selected = self.entry_at(position).map(|entry| entry.id);
        self.list.scroll_to_item(position, ScrollStrategy::Nearest);
        self.preview_scroll.set_offset(Point::default());
        cx.notify();
    }

    fn step(&mut self, delta: isize, cx: &mut Context<Self>) {
        if !self.results.is_empty() {
            let next = (self.position() as isize + delta).rem_euclid(self.results.len() as isize);
            self.select_position(next as usize, cx);
        }
    }

    fn page(&mut self, delta: isize, cx: &mut Context<Self>) {
        let last = self.results.len().saturating_sub(1);
        let next = self.position().saturating_add_signed(delta).min(last);
        self.select_position(next, cx);
    }

    fn copy(&mut self, position: usize, plain: bool, cx: &mut Context<Self>) {
        if let Some(id) = self.entry_at(position).map(|entry| entry.id) {
            self.clipz.update(cx, |clipz, cx| clipz.select(id, plain, cx));
        }
    }

    fn delete(&mut self, position: usize, cx: &mut Context<Self>) {
        let Some(id) = self.entry_at(position).map(|entry| entry.id) else {
            return;
        };
        // Keep the selection where it is on screen rather than jumping to the top.
        if position == self.position() {
            let neighbour = self
                .entry_at(position + 1)
                .or_else(|| self.entry_at(position.checked_sub(1)?));
            self.selected = neighbour.map(|entry| entry.id);
        }
        self.clipz.update(cx, |clipz, cx| clipz.remove(id, cx));
    }

    fn undo(&mut self, cx: &mut Context<Self>) {
        self.clipz.update(cx, |clipz, cx| clipz.undo(cx));
    }

    fn toggle_pin(&mut self, position: usize, cx: &mut Context<Self>) {
        if let Some(id) = self.entry_at(position).map(|entry| entry.id) {
            // Pinning moves the row; follow it.
            self.selected = Some(id);
            self.clipz.update(cx, |clipz, cx| clipz.toggle_pin(id, cx));
        }
    }

    fn open_original(&mut self, cx: &mut Context<Self>) {
        let Some(entry) = self.entry_at(self.position()) else {
            return;
        };
        match entry.kind {
            EntryKind::Url => cx.open_url(&entry.content),
            EntryKind::File | EntryKind::Image => {
                if let Some(path) = entry.paths().next() {
                    cx.reveal_path(path);
                }
            }
            EntryKind::Text | EntryKind::Color => return,
        }
        self.clipz.update(cx, |clipz, cx| clipz.close(cx));
    }

    pub fn show(&mut self, page: Page, cx: &mut Context<Self>) {
        self.page = page;
        self.recording = false;
        self.recording_hint = None;
        cx.notify();
    }

    fn toggle_page(&mut self, page: Page, cx: &mut Context<Self>) {
        self.show(if self.page == page { Page::History } else { page }, cx);
    }

    fn cancel(&mut self, cx: &mut Context<Self>) {
        if self.page != Page::History {
            self.show(Page::History, cx);
        } else if !self.query.is_empty() {
            self.edit(0..self.query.len(), "", cx);
        } else {
            self.clipz.update(cx, |clipz, cx| clipz.close(cx));
        }
    }

    // ---------- Search field ----------

    fn edit(&mut self, range: Range<usize>, text: &str, cx: &mut Context<Self>) {
        self.query.replace_range(range, text);
        self.marked = None;
        self.results = search(&self.entries, &self.query);
        self.selected = None;
        self.list.scroll_to_item(0, ScrollStrategy::Top);
        cx.notify();
    }

    fn delete_back_to(&mut self, boundary: impl Fn(&str) -> usize, cx: &mut Context<Self>) {
        if self.page == Page::History {
            self.edit(boundary(&self.query)..self.query.len(), "", cx);
        }
    }

    /// The caret always sits at the end; arrows belong to the list.
    fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let (input, focus) = (cx.entity(), self.focus.clone());
        let empty = self.query.is_empty();
        let count = match (empty, self.results.len()) {
            (true, total) => total.to_string(),
            (false, found) => format!("{found} of {}", self.entries.len()),
        };
        let caret = div()
            .w(px(1.5))
            .h(px(16.0))
            .mx(px(1.0))
            .flex_shrink_0()
            .bg(rgb(AMBER));
        div()
            .flex()
            .items_center()
            .gap(px(10.0))
            .h(px(46.0))
            .px(px(16.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgba(HAIRLINE))
            .child(icon("search", TEXT_SOFT))
            .child(
                div()
                    .relative()
                    .flex()
                    .flex_1()
                    .min_w_0()
                    .items_center()
                    // Overflow to the left, so the end being typed stays visible.
                    .when(self.query.chars().count() > 34, |el| el.justify_end())
                    .overflow_hidden()
                    .whitespace_nowrap()
                    .text_size(px(14.0))
                    .child(div().flex_shrink_0().child(SharedString::from(&self.query)))
                    .child(caret)
                    .when(empty, |el| {
                        el.child(div().text_color(rgb(TEXT_SOFT)).child("Search your clipboard"))
                    })
                    .child(
                        canvas(
                            |_, _, _| (),
                            move |bounds, _, window, cx| {
                                window.handle_input(&focus, ElementInputHandler::new(bounds, input), cx)
                            },
                        )
                        .absolute()
                        .size_full(),
                    ),
            )
            .child(div().text_size(px(11.0)).text_color(rgb(TEXT_SOFT)).child(count))
    }

    // ---------- History ----------

    fn render_list(&self, cx: &mut Context<Self>) -> AnyElement {
        if self.results.is_empty() {
            let (title, hint) = if self.query.is_empty() {
                ("Nothing copied yet", "Copy something and it will show up here.")
            } else {
                ("No matches", "Press Esc to clear the search.")
            };
            return div()
                .flex()
                .flex_col()
                .flex_1()
                .items_center()
                .justify_center()
                .gap(px(4.0))
                .child(div().text_size(px(14.0)).child(title))
                .child(div().text_size(px(12.0)).text_color(rgb(TEXT_SOFT)).child(hint))
                .into_any_element();
        }
        uniform_list(
            "history",
            self.results.len(),
            cx.processor(|this, range: Range<usize>, window, cx| {
                let selected = this.position();
                range
                    .map(|position| this.render_row(position, position == selected, window, cx))
                    .collect::<Vec<_>>()
            }),
        )
        .track_scroll(&self.list)
        .flex_1()
        .min_h_0()
        .py(px(6.0))
        .into_any_element()
    }

    fn render_row(
        &self,
        position: usize,
        selected: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> impl IntoElement {
        let entry = &self.entries[self.results[position]];
        let (primary, secondary) = if selected {
            (INK, INK_SOFT)
        } else {
            (TEXT, TEXT_SOFT)
        };
        let thumbnail = (entry.kind == EntryKind::Image)
            .then(|| window.use_asset::<Thumbnail>(&entry.content.to_string().into(), cx));
        let app = entry.app.as_ref().map(|app| {
            let icon = window.use_asset::<AppIcon>(&app.bundle_id, cx).flatten();
            div()
                .flex()
                .flex_shrink_0()
                .items_center()
                .gap(px(4.0))
                .children(icon.map(|icon| img(icon).size(px(12.0))))
                .child(app.name.clone())
        });

        let detail = match &thumbnail {
            Some(Some(Some(LoadedThumbnail {
                original_size: (w, h),
                ..
            }))) => Some(format!("{w} × {h}").into()),
            Some(Some(None)) => Some("Missing file".into()),
            _ => entry.detail.clone(),
        };
        let when = if entry.is_current {
            "On the clipboard".into()
        } else {
            age(entry.timestamp, now_ms())
        };

        // Shown by visibility, not display: gpui panics when hovering changes the
        // layout between its layout and paint passes.
        let actions = div()
            .flex()
            .flex_shrink_0()
            .items_center()
            .gap(px(2.0))
            .when(!selected, |el| {
                el.absolute()
                    .right_0()
                    .h_full()
                    .pl(px(28.0))
                    .bg(linear_gradient(
                        90.0,
                        linear_color_stop(rgb(HOVERED), 0.0).opacity(0.0),
                        linear_color_stop(rgb(HOVERED), 0.3),
                    ))
                    .invisible()
                    .group_hover("row", |el| el.visible())
            })
            .child(self.row_button("pin", "Pin  ⌘P", position, secondary, cx, Self::toggle_pin))
            .child(self.row_button("trash", "Delete  ⌘⌫", position, secondary, cx, Self::delete));

        div()
            .id(("entry", entry.id))
            .group("row")
            .w_full()
            .h(px(ROW_HEIGHT))
            .px(px(6.0))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.0))
                    .size_full()
                    .px(px(10.0))
                    .rounded(px(8.0))
                    .text_color(rgb(primary))
                    .when(selected, |el| el.bg(rgb(PAPER)))
                    .when(!selected, |el| el.group_hover("row", |el| el.bg(rgb(HOVERED))))
                    .child(render_well(entry, thumbnail.flatten().flatten(), selected))
                    .child(
                        div()
                            .relative()
                            .flex()
                            .flex_1()
                            .min_w_0()
                            .h_full()
                            .items_center()
                            .child(
                                div()
                                    .flex()
                                    .flex_col()
                                    .flex_1()
                                    .min_w_0()
                                    .child(
                                        div()
                                            .text_size(px(13.0))
                                            .text_ellipsis()
                                            .line_clamp(1)
                                            .child(entry.label.clone()),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap(px(6.0))
                                            .text_size(px(11.0))
                                            .text_color(rgb(secondary))
                                            .child(div().flex_shrink_0().child(when))
                                            .children(app)
                                            .children(detail.map(|detail| {
                                                div().text_ellipsis().line_clamp(1).child(detail)
                                            })),
                                    ),
                            )
                            .child(actions),
                    )
                    .when(entry.pinned, |el| {
                        el.child(icon("pin", if selected { INK } else { AMBER }))
                    })
                    .when(position < 9, |el| {
                        el.child(
                            div()
                                .w(px(20.0))
                                .text_right()
                                .text_size(px(11.0))
                                .text_color(rgb(secondary))
                                .child(format!("⌘{}", position + 1)),
                        )
                    }),
            )
            .on_click(cx.listener(move |this, _, _, cx| this.copy(position, false, cx)))
    }

    fn row_button(
        &self,
        name: &'static str,
        hint: &'static str,
        position: usize,
        color: u32,
        cx: &mut Context<Self>,
        action: fn(&mut Self, usize, &mut Context<Self>),
    ) -> impl IntoElement {
        icon_button(name, hint, color).on_click(cx.listener(move |this, _: &ClickEvent, _, cx| {
            cx.stop_propagation();
            action(this, position, cx);
        }))
    }

    // ---------- Preview ----------

    fn render_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) -> AnyElement {
        let entries = self.entries.clone();
        let Some(entry) = self.results.get(self.position()).map(|index| &entries[*index]) else {
            return self.render_list(cx);
        };
        let single_file =
            matches!(entry.kind, EntryKind::Image | EntryKind::File) && entry.paths().count() == 1;
        let source = single_file.then(|| (PathBuf::from(entry.content.as_ref()), entry.kind));
        self.keep_only_preview(source.clone(), Some(window), cx);
        let content = match (source, entry.kind) {
            (Some(source), _) => {
                let preview = match window.use_asset::<Preview>(&source, cx) {
                    Some(Some(Preview::Image(image))) => {
                        let size = image.size(0).map(|pixels| pixels.0 as f32 / 2.0);
                        let scale = (PREVIEW_HEIGHT / size.height).min(1.0);
                        img(image)
                            .w(px(size.width * scale))
                            .h(px(size.height * scale))
                            .mx_auto()
                            .into_any_element()
                    }
                    Some(Some(Preview::Text(text))) => render_text(&text),
                    Some(None) => "This file is missing or cannot be read.".into_any_element(),
                    None => div().into_any_element(),
                };
                div()
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .when(entry.kind == EntryKind::File, |el| {
                        el.child(
                            div()
                                .text_color(rgb(TEXT_SOFT))
                                .children(entry.paths().map(shorten_home)),
                        )
                    })
                    .child(preview)
                    .into_any_element()
            }
            (None, EntryKind::File) => div()
                .flex()
                .flex_col()
                .gap(px(8.0))
                .children(entry.paths().map(shorten_home))
                .into_any_element(),
            _ => render_text(&entry.content),
        };
        div()
            .id("preview")
            .flex_1()
            .min_h_0()
            .overflow_y_scroll()
            .track_scroll(&self.preview_scroll)
            .p(px(16.0))
            .text_size(px(12.0))
            .child(content)
            .into_any_element()
    }

    /// Previews are large, so only the one on screen stays in memory.
    fn keep_only_preview(
        &mut self,
        source: Option<(PathBuf, EntryKind)>,
        window: Option<&mut Window>,
        cx: &mut App,
    ) {
        if self.previewed != source {
            if let Some(previous) = std::mem::replace(&mut self.previewed, source) {
                let (loading, _) = cx.fetch_asset::<Preview>(&previous);
                if let Some(Some(Preview::Image(image))) = loading.now_or_never() {
                    cx.drop_image(image, window);
                }
                cx.remove_asset::<Preview>(&previous);
            }
        }
    }

    // ---------- Frame ----------

    fn render_error(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let clipz = self.clipz.read(cx);
        let running = clipz.is_running();
        let (source, message) = clipz.error()?;
        let message = message.to_owned();
        Some(
            div()
                .flex()
                .items_start()
                .gap(px(10.0))
                .px(px(16.0))
                .py(px(10.0))
                .flex_shrink_0()
                .border_t_1()
                .border_color(rgba(HAIRLINE))
                .text_size(px(12.0))
                .child(div().flex_1().min_w_0().text_color(rgb(RED)).child(message))
                .when(!running, |el| {
                    el.child(
                        text_button("restart", "Restart").on_click(cx.listener(|this, _, _, cx| {
                            this.clipz.update(cx, |clipz, cx| clipz.restart(cx));
                        })),
                    )
                })
                .when(running, |el| {
                    el.child(icon_button("close", "Dismiss", TEXT_SOFT).on_click(cx.listener(
                        move |this, _, _, cx| {
                            this.clipz.update(cx, |clipz, cx| clipz.dismiss(source, cx));
                        },
                    )))
                }),
        )
    }

    fn render_footer(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let clipz = self.clipz.read(cx);
        let paused = clipz.paused;
        let verb = if clipz.settings.auto_paste {
            "Paste"
        } else {
            "Copy"
        };
        let rich = self.entry_at(self.position()).is_some_and(|entry| entry.rich);
        let undoable = self.page == Page::History && clipz.undoable > 0;
        let hints = [
            ("↵", verb, self.page != Page::Settings),
            ("⇧↵", "Plain", self.page != Page::Settings && rich),
            ("↑↓", "Browse", self.page == Page::Preview),
            ("esc", "Back", self.page != Page::History),
            ("⌘Y", "Preview", self.page == Page::History && !(rich && undoable)),
            ("⌘P", "Pin", self.page == Page::History && !undoable),
        ];
        let hints = hints.into_iter().filter(|(_, _, shown)| *shown);
        let hints: Vec<_> = hints.map(|(key, label, _)| hint(key, label)).collect();
        div()
            .flex()
            .items_center()
            .gap(px(14.0))
            .h(px(38.0))
            .pl(px(16.0))
            .pr(px(10.0))
            .flex_shrink_0()
            .border_t_1()
            .border_color(rgba(HAIRLINE))
            .text_size(px(11.0))
            .text_color(rgb(TEXT_SOFT))
            .children(hints)
            .when(undoable, |el| {
                el.child(
                    hint("⌘Z", "Undo")
                        .id("undo")
                        .text_color(rgb(AMBER))
                        .cursor_pointer()
                        .on_click(cx.listener(|this, _, _, cx| this.undo(cx))),
                )
            })
            .child(div().flex_1())
            .when(paused, |el| {
                el.child(div().text_color(rgb(AMBER)).child("Paused"))
            })
            .child(
                div()
                    .flex()
                    .gap(px(2.0))
                    .child(
                        icon_button(
                            if paused { "play" } else { "pause" },
                            if paused {
                                "Resume capturing"
                            } else {
                                "Pause capturing"
                            },
                            if paused { AMBER } else { TEXT_SOFT },
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.clipz.update(cx, |clipz, cx| clipz.toggle_pause(cx));
                        })),
                    )
                    .child(
                        icon_button(
                            "gear",
                            "Settings  ⌘,",
                            if self.page == Page::Settings {
                                TEXT
                            } else {
                                TEXT_SOFT
                            },
                        )
                        .on_click(cx.listener(|this, _, _, cx| this.toggle_page(Page::Settings, cx))),
                    ),
            )
    }
}

impl Render for Popover {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let body = match self.page {
            Page::History => self.render_list(cx),
            Page::Preview => self.render_preview(window, cx),
            Page::Settings => self.render_settings(cx).into_any_element(),
        };
        if self.page != Page::Preview {
            self.keep_only_preview(None, Some(window), cx);
        }
        div()
            .track_focus(&self.focus)
            // Without its context no shortcut matches, so the recorder sees them all.
            .when(!self.recording, |el| el.key_context(CONTEXT))
            .when(self.recording, |el| {
                el.on_key_down(cx.listener(Self::record_shortcut))
            })
            .on_action(cx.listener(|this, _: &Previous, _, cx| this.step(-1, cx)))
            .on_action(cx.listener(|this, _: &Next, _, cx| this.step(1, cx)))
            .on_action(cx.listener(|this, _: &PageUp, _, cx| this.page(-PAGE_ROWS, cx)))
            .on_action(cx.listener(|this, _: &PageDown, _, cx| this.page(PAGE_ROWS, cx)))
            .on_action(cx.listener(|this, _: &First, _, cx| this.page(isize::MIN, cx)))
            .on_action(cx.listener(|this, _: &Last, _, cx| this.page(isize::MAX, cx)))
            .when(self.page != Page::Settings, |el| {
                el.on_action(cx.listener(|this, _: &Copy, _, cx| this.copy(this.position(), false, cx)))
                    .on_action(cx.listener(|this, _: &CopyPlain, _, cx| this.copy(this.position(), true, cx)))
                    .on_action(cx.listener(|this, _: &Undo, _, cx| this.undo(cx)))
                    .on_action(
                        cx.listener(|this, CopyNth(position): &CopyNth, _, cx| {
                            this.copy(*position, false, cx)
                        }),
                    )
                    .on_action(cx.listener(|this, _: &TogglePin, _, cx| this.toggle_pin(this.position(), cx)))
                    .on_action(cx.listener(|this, _: &Delete, _, cx| this.delete(this.position(), cx)))
                    .on_action(cx.listener(|this, _: &OpenOriginal, _, cx| this.open_original(cx)))
                    .on_action(
                        cx.listener(|this, _: &TogglePreview, _, cx| this.toggle_page(Page::Preview, cx)),
                    )
            })
            .on_action(cx.listener(|this, _: &Backspace, _, cx| this.delete_back_to(last_character, cx)))
            .on_action(cx.listener(|this, _: &DeleteWord, _, cx| this.delete_back_to(last_word, cx)))
            .on_action(cx.listener(|this, _: &ClearQuery, _, cx| this.delete_back_to(|_| 0, cx)))
            .on_action(cx.listener(|this, _: &PasteQuery, _, cx| {
                let text = cx.read_from_clipboard().and_then(|item| item.text());
                if let (Page::History, Some(text)) = (this.page, text) {
                    let line = text.lines().next().unwrap_or_default();
                    this.edit(this.query.len()..this.query.len(), line, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &Cancel, _, cx| this.cancel(cx)))
            .on_action(cx.listener(|this, _: &ToggleSettings, _, cx| this.toggle_page(Page::Settings, cx)))
            .flex()
            .flex_col()
            .size_full()
            .bg(rgba(TRAY))
            .text_color(rgb(TEXT))
            .when(self.page == Page::History, |el| el.child(self.render_search(cx)))
            .when(self.page != Page::History, |el| el.child(self.render_title(cx)))
            .child(body)
            .children(self.render_error(cx))
            .child(self.render_footer(cx))
    }
}

impl Popover {
    fn render_title(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let title = match self.page {
            Page::Settings => "Settings".into(),
            _ => self
                .entry_at(self.position())
                .map(|entry| entry.label.clone())
                .unwrap_or_default(),
        };
        div()
            .flex()
            .items_center()
            .gap(px(8.0))
            .h(px(46.0))
            .px(px(10.0))
            .flex_shrink_0()
            .border_b_1()
            .border_color(rgba(HAIRLINE))
            .child(
                icon_button("back", "Back  esc", TEXT_SOFT)
                    .on_click(cx.listener(|this, _, _, cx| this.show(Page::History, cx))),
            )
            .child(
                div()
                    .flex_1()
                    .min_w_0()
                    .text_ellipsis()
                    .line_clamp(1)
                    .text_size(px(14.0))
                    .font_weight(FontWeight::MEDIUM)
                    .child(title),
            )
    }
}

fn render_text(text: &str) -> AnyElement {
    let end = text
        .char_indices()
        .nth(PREVIEW_CHARS)
        .map_or(text.len(), |(index, _)| index);
    div()
        .font_family("Menlo")
        .text_size(px(11.5))
        .line_height(px(17.0))
        .child(SharedString::from(
            text[..end].replace("\r\n", "\n").replace('\r', "\n"),
        ))
        .when(end < text.len(), |el| {
            el.child(
                div()
                    .pt(px(10.0))
                    .text_color(rgb(TEXT_SOFT))
                    .child("Only the beginning is shown."),
            )
        })
        .into_any_element()
}

fn last_character(text: &str) -> usize {
    text.char_indices().next_back().map_or(0, |(index, _)| index)
}

fn last_word(text: &str) -> usize {
    let word = text
        .trim_end()
        .rsplit(char::is_whitespace)
        .next()
        .unwrap_or_default();
    text.trim_end().len() - word.len()
}

fn now_ms() -> i64 {
    let now = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH);
    now.map_or(0, |now| now.as_millis() as i64)
}

/// The square that identifies an entry at a glance: the image, the color, or its type.
fn render_well(entry: &Entry, thumbnail: Option<LoadedThumbnail>, selected: bool) -> impl IntoElement {
    let color = (entry.kind == EntryKind::Color)
        .then(|| parse_color(&entry.content))
        .flatten();
    let border: Hsla = if selected {
        rgba(0x00000026).into()
    } else {
        rgba(HAIRLINE).into()
    };
    div()
        .flex()
        .items_center()
        .justify_center()
        .size(px(32.0))
        .flex_shrink_0()
        .rounded(px(6.0))
        .border_1()
        .border_color(border)
        .overflow_hidden()
        .when(selected, |el| el.bg(rgba(0x0000000f)))
        .when(!selected, |el| el.bg(rgba(WELL)))
        .map(|el| match (thumbnail, color) {
            (Some(loaded), _) => el.child(
                img(loaded.image)
                    .size_full()
                    .rounded(px(5.0))
                    .object_fit(ObjectFit::Cover),
            ),
            (None, Some(color)) => el.bg(color),
            _ => {
                let name = match entry.kind {
                    EntryKind::Image => "image",
                    EntryKind::File => "file",
                    EntryKind::Url => "link",
                    EntryKind::Text | EntryKind::Color => "text",
                };
                el.child(icon(name, if selected { INK_SOFT } else { TEXT_SOFT }))
            }
        })
}

pub fn icon(name: &'static str, color: u32) -> gpui::Svg {
    svg()
        .path(name)
        .size(px(16.0))
        .flex_shrink_0()
        .text_color(rgb(color))
}

pub fn icon_button(name: &'static str, hint: &'static str, color: u32) -> gpui::Stateful<gpui::Div> {
    div()
        .id(name)
        .flex()
        .items_center()
        .justify_center()
        .size(px(26.0))
        .flex_shrink_0()
        .rounded(px(6.0))
        .cursor_pointer()
        .hover(|el| el.bg(rgba(0x80808040)))
        .active(|el| el.bg(rgba(0x80808066)))
        .child(icon(name, color))
        .tooltip(move |_, cx| -> AnyView { cx.new(|_| Tooltip(hint)).into() })
}

pub fn text_button(id: &'static str, label: impl Into<SharedString>) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex_shrink_0()
        .px(px(9.0))
        .py(px(3.0))
        .rounded(px(6.0))
        .bg(rgba(WELL))
        .cursor_pointer()
        .hover(|el| el.bg(rgba(0xffffff24)))
        .child(label.into())
}

fn hint(key: &str, label: &str) -> gpui::Div {
    div()
        .flex()
        .gap(px(5.0))
        .child(div().text_color(rgb(TEXT)).child(key.to_owned()))
        .child(label.to_owned())
}

struct Tooltip(&'static str);

impl Render for Tooltip {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div()
            .px(px(8.0))
            .py(px(4.0))
            .rounded(px(6.0))
            .bg(rgb(0x2b251b))
            .border_1()
            .border_color(rgba(HAIRLINE))
            .text_size(px(11.0))
            .text_color(rgb(TEXT))
            .child(self.0)
    }
}

/// Byte offset of a UTF-16 offset, which is what macOS text input speaks.
fn byte_offset(text: &str, utf16: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units >= utf16 {
            return index;
        }
        units += c.len_utf16();
    }
    text.len()
}

fn utf16_len(text: &str) -> usize {
    text.encode_utf16().count()
}

impl Popover {
    /// What macOS asks to replace: an explicit range, the pending text, or the caret.
    fn input_range(&self, range: Option<Range<usize>>) -> Range<usize> {
        range
            .map(|range| byte_offset(&self.query, range.start)..byte_offset(&self.query, range.end))
            .or_else(|| self.marked.clone())
            .unwrap_or(self.query.len()..self.query.len())
    }
}

impl EntityInputHandler for Popover {
    fn text_for_range(
        &mut self,
        range: Range<usize>,
        _: &mut Option<Range<usize>>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<String> {
        Some(self.query[self.input_range(Some(range))].to_owned())
    }

    fn selected_text_range(
        &mut self,
        _: bool,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<UTF16Selection> {
        let end = utf16_len(&self.query);
        Some(UTF16Selection {
            range: end..end,
            reversed: false,
        })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        let marked = self.marked.clone()?;
        Some(utf16_len(&self.query[..marked.start])..utf16_len(&self.query[..marked.end]))
    }

    fn unmark_text(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.marked = None;
    }

    fn replace_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.edit(self.input_range(range), text, cx);
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        range: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let range = self.input_range(range);
        let start = range.start;
        self.edit(range, text, cx);
        self.marked = (!text.is_empty()).then(|| start..start + text.len());
    }

    fn bounds_for_range(
        &mut self,
        _: Range<usize>,
        element: Bounds<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<Bounds<Pixels>> {
        Some(element)
    }

    fn character_index_for_point(
        &mut self,
        _: Point<Pixels>,
        _: &mut Window,
        _: &mut Context<Self>,
    ) -> Option<usize> {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entry::tests::entry;

    #[test]
    fn the_previous_clip_is_selected_by_default() {
        let mut entries = [1, 2, 3].map(|id| entry(id, EntryKind::Text, "x"));
        entries[0].is_current = true;
        entries[1].pinned = true;
        assert_eq!(default_selection(&entries, &[0, 1, 2], false), 2);
        assert_eq!(
            default_selection(&entries, &[0, 1], false),
            1,
            "a pin beats the current clip"
        );
        assert_eq!(default_selection(&entries, &[0], false), 0);
        assert_eq!(
            default_selection(&entries, &[0, 1, 2], true),
            0,
            "searching picks the best match"
        );
    }

    #[test]
    fn search_editing_respects_character_boundaries() {
        assert_eq!(last_character("aé"), 1);
        assert_eq!(last_character(""), 0);
        assert_eq!(&"são paulo "[..last_word("são paulo ")], "são ");
        assert_eq!(last_word("one"), 0);
        assert_eq!(byte_offset("🎉ã!", 2), 4);
        assert_eq!(byte_offset("🎉ã!", 3), 6);
        assert_eq!(byte_offset("ab", 9), 2);
    }
}
