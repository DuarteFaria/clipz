use crate::{
    backend::{Backend, ErrorSource, Message},
    entry::Entry,
    macos::{self, StatusIcon, StatusItem},
    popover::Popover,
    settings::{shortcut_label, Settings, SourceApp},
};
use futures::channel::mpsc::UnboundedSender;
use global_hotkey::{hotkey::HotKey, GlobalHotKeyManager};
use gpui::{
    px, size, App, AppContext, Bounds, Context, Entity, WindowBackgroundAppearance, WindowBounds,
    WindowHandle, WindowKind, WindowOptions,
};
use std::{
    collections::BTreeMap,
    rc::Rc,
    time::{Duration, Instant},
};

pub const POPOVER_WIDTH: f32 = 380.0;
const POPOVER_HEIGHT: f32 = 480.0;
/// Pressing the icon blurs the popover before the click arrives; within this
/// time the click means "close", not "open again".
const REOPEN_GUARD: Duration = Duration::from_millis(300);
/// Lets the previous app take keyboard focus back before it receives ⌘V.
const PASTE_DELAY: Duration = Duration::from_millis(60);
const LAUNCH_DELAY: Duration = Duration::from_millis(500);

pub enum Event {
    Backend { generation: u64, message: Message },
    Hotkey,
    StatusItemClicked,
    AppActivated(Option<SourceApp>),
    PopoverBlurred,
}

/// Everything that outlives the popover.
pub struct Clipz {
    pub entries: Rc<[Entry]>,
    /// How many entries undoing the last deletion would bring back.
    pub undoable: usize,
    pub settings: Settings,
    pub paused: bool,
    pub frontmost: Option<SourceApp>,
    errors: BTreeMap<ErrorSource, String>,
    events: UnboundedSender<Event>,
    backend: Option<Backend>,
    // Messages from a backend that has since been replaced are ignored.
    generation: u64,
    suspended: bool,
    hotkeys: Option<GlobalHotKeyManager>,
    hotkey: Option<HotKey>,
    status_item: StatusItem,
    popover: Option<WindowHandle<Popover>>,
    blurred_at: Option<Instant>,
}

impl Clipz {
    pub fn new(events: UnboundedSender<Event>, cx: &mut Context<Self>) -> Self {
        let mut clipz = Self {
            entries: Rc::new([]),
            undoable: 0,
            settings: Settings::load(),
            paused: false,
            frontmost: macos::frontmost_app(),
            errors: BTreeMap::new(),
            status_item: StatusItem::install(events.clone()),
            events,
            backend: None,
            generation: 0,
            suspended: false,
            hotkeys: GlobalHotKeyManager::new().ok(),
            hotkey: None,
            popover: None,
            blurred_at: None,
        };
        clipz.start_backend(cx);
        let registered = clipz
            .settings
            .shortcut
            .parse()
            .map_err(|_| ())
            .and_then(|hotkey| clipz.register(hotkey).map_err(|_| ()));
        if registered.is_err() {
            let label = shortcut_label(&clipz.settings.shortcut);
            clipz.report(
                ErrorSource::Startup,
                format!("Could not register {label}. Another app may be using it. Choose another shortcut in Settings."),
                cx,
            );
            // Without a shortcut, this is the one time the popover opens itself.
            // The icon it hangs from only gets its position after launching.
            cx.spawn(async move |clipz, cx| {
                cx.background_executor().timer(LAUNCH_DELAY).await;
                clipz.update(cx, |clipz, cx| clipz.open(cx))
            })
            .detach();
        }
        clipz
    }

    pub fn handle(&mut self, event: Event, cx: &mut Context<Self>) {
        match event {
            Event::Backend { generation, message } if generation == self.generation => {
                self.receive(message, cx)
            }
            Event::Backend { .. } => {}
            Event::Hotkey => self.toggle(cx),
            Event::StatusItemClicked => {
                if self
                    .blurred_at
                    .take()
                    .is_none_or(|at| at.elapsed() > REOPEN_GUARD)
                {
                    self.toggle(cx);
                }
            }
            Event::AppActivated(app) => {
                self.frontmost = app;
                self.send_source_app(cx);
                self.update_suspension(cx);
            }
            Event::PopoverBlurred => {
                self.blurred_at = Some(Instant::now());
                self.close(cx);
            }
        }
    }

    fn receive(&mut self, message: Message, cx: &mut Context<Self>) {
        match message {
            Message::Entries { data, undoable } => {
                self.entries = data.into();
                self.undoable = undoable;
            }
            Message::SelectSuccess => {
                self.errors.remove(&ErrorSource::Restore);
                // Closed already means the user moved on to another app.
                if self.popover.is_some() && self.settings.auto_paste {
                    self.paste(cx);
                }
                self.close(cx);
            }
            Message::Error { source, message } => return self.report(source, message, cx),
            Message::ErrorResolved { source } => {
                self.errors.remove(&source);
            }
            Message::Disconnected => {
                self.backend = None;
                // Keep the reason if the backend explained itself before exiting.
                self.errors
                    .entry(ErrorSource::Startup)
                    .or_insert_with(|| "The clipboard service stopped.".into());
            }
            Message::Other => return,
        }
        self.changed(cx);
    }

    fn paste(&mut self, cx: &mut Context<Self>) {
        if !macos::can_paste() {
            let message =
                "Allow Clipz under Accessibility to paste automatically. The entry is on your clipboard.";
            return self.report(ErrorSource::Restore, message.into(), cx);
        }
        let target = macos::frontmost_app();
        cx.spawn(async move |_, cx| {
            cx.background_executor().timer(PASTE_DELAY).await;
            if macos::frontmost_app() == target {
                macos::paste();
            }
        })
        .detach();
    }

    pub fn report(&mut self, source: ErrorSource, message: String, cx: &mut Context<Self>) {
        self.errors.insert(source, message);
        self.changed(cx);
    }

    fn changed(&mut self, cx: &mut Context<Self>) {
        // A copy that could not be kept is not worth an alarm in the menu bar.
        let attention = self.errors.keys().any(|source| *source != ErrorSource::Capture);
        self.status_item.set_icon(match (attention, self.suspended) {
            (true, _) => StatusIcon::Attention,
            (_, true) => StatusIcon::Paused,
            _ => StatusIcon::Normal,
        });
        cx.notify();
    }

    pub fn error(&self) -> Option<(ErrorSource, &str)> {
        self.errors
            .first_key_value()
            .map(|(source, message)| (*source, message.as_str()))
    }

    pub fn dismiss(&mut self, source: ErrorSource, cx: &mut Context<Self>) {
        self.errors.remove(&source);
        self.changed(cx);
    }

    // ---------- Backend ----------

    fn send(&mut self, command: &str, cx: &mut Context<Self>) {
        // A closed pipe is also reported by the reader as Disconnected.
        if self
            .backend
            .as_mut()
            .is_some_and(|backend| backend.send(command).is_err())
        {
            self.receive(Message::Disconnected, cx);
        }
    }

    fn start_backend(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.suspended = self.should_suspend();
        match Backend::start(
            &self.settings,
            self.suspended,
            self.generation,
            self.events.clone(),
        ) {
            Ok(backend) => {
                self.backend = Some(backend);
                self.send_source_app(cx);
            }
            Err(error) => self.report(
                ErrorSource::Startup,
                format!("Clipz could not start: {error:#}."),
                cx,
            ),
        }
    }

    fn send_source_app(&mut self, cx: &mut Context<Self>) {
        let app = self.frontmost.as_ref();
        let app = app.map_or(String::new(), |app| format!("{} {}", app.bundle_id, app.name));
        // Apps choose their own name; a line break would start another command.
        self.send(&format!("source-app:{}", app.replace(['\r', '\n'], " ")), cx);
    }

    pub fn is_running(&self) -> bool {
        self.backend.is_some()
    }

    pub fn restart(&mut self, cx: &mut Context<Self>) {
        self.errors.clear();
        self.changed(cx);
        let previous = self.backend.take();
        self.generation += 1;
        let stopped = cx.background_executor().spawn(async move { drop(previous) });
        cx.spawn(async move |clipz, cx| {
            stopped.await;
            clipz.update(cx, |clipz, cx| clipz.start_backend(cx))
        })
        .detach_and_log_err(cx);
    }

    pub fn select(&mut self, id: u64, plain: bool, cx: &mut Context<Self>) {
        let command = if plain {
            "select-plain-id"
        } else {
            "select-entry-id"
        };
        self.send(&format!("{command}:{id}"), cx);
    }

    pub fn remove(&mut self, id: u64, cx: &mut Context<Self>) {
        self.send(&format!("remove-entry-id:{id}"), cx);
    }

    pub fn toggle_pin(&mut self, id: u64, cx: &mut Context<Self>) {
        self.send(&format!("toggle-pin-id:{id}"), cx);
    }

    pub fn clear(&mut self, cx: &mut Context<Self>) {
        self.send("clear", cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        self.send("undo", cx);
    }

    // ---------- Settings ----------

    pub fn update_settings(&mut self, change: impl FnOnce(&mut Settings), cx: &mut Context<Self>) {
        let before = self.settings.clone();
        change(&mut self.settings);
        if self.settings.max_entries != before.max_entries {
            self.send(&format!("max-entries:{}", self.settings.max_entries), cx);
        }
        if self.settings.expire_days != before.expire_days {
            self.send(&format!("expire-days:{}", self.settings.expire_days), cx);
        }
        if let Err(error) = self.settings.save() {
            self.report(
                ErrorSource::Persistence,
                format!("Settings could not be saved: {error}."),
                cx,
            );
        }
        self.update_suspension(cx);
    }

    fn register(&mut self, hotkey: HotKey) -> global_hotkey::Result<()> {
        if self.hotkey == Some(hotkey) {
            return Ok(());
        }
        if let Some(hotkeys) = &self.hotkeys {
            hotkeys.register(hotkey)?;
            if let Some(previous) = self.hotkey.replace(hotkey) {
                let _ = hotkeys.unregister(previous);
            }
        }
        Ok(())
    }

    /// Returns whether the shortcut was free to use.
    pub fn set_shortcut(&mut self, hotkey: HotKey, cx: &mut Context<Self>) -> bool {
        if self.register(hotkey).is_err() {
            return false;
        }
        self.errors.remove(&ErrorSource::Startup);
        self.update_settings(|settings| settings.shortcut = hotkey.into_string(), cx);
        true
    }

    pub fn toggle_pause(&mut self, cx: &mut Context<Self>) {
        self.paused = !self.paused;
        self.update_suspension(cx);
    }

    fn should_suspend(&self) -> bool {
        self.paused
            || self
                .frontmost
                .as_ref()
                .is_some_and(|app| self.settings.ignores(&app.bundle_id))
    }

    fn update_suspension(&mut self, cx: &mut Context<Self>) {
        let suspend = self.should_suspend();
        if suspend != self.suspended {
            self.suspended = suspend;
            self.send(if suspend { "pause" } else { "resume" }, cx);
        }
        self.changed(cx);
    }

    // ---------- Popover ----------

    fn toggle(&mut self, cx: &mut Context<Self>) {
        if self.popover.is_some() {
            self.close(cx);
        } else {
            self.open(cx);
        }
    }

    pub fn open(&mut self, cx: &mut Context<Self>) {
        // Whatever was copied a moment ago should already be in the list.
        self.send("capture", cx);
        // The window renders from this entity, which is still borrowed here.
        let clipz = cx.entity();
        cx.defer(move |cx| open_popover(clipz, cx));
    }

    pub fn close(&mut self, cx: &mut Context<Self>) {
        if let Some(popover) = self.popover.take() {
            cx.defer(move |cx| {
                let _ = popover.update(cx, |_, window, _| window.remove_window());
            });
        }
    }
}

fn open_popover(clipz: Entity<Clipz>, cx: &mut App) {
    let state = clipz.read(cx);
    if state.popover.is_some() {
        return;
    }
    let size = size(px(POPOVER_WIDTH), px(POPOVER_HEIGHT));
    let bounds = match state.status_item.popover_origin(POPOVER_WIDTH.into()) {
        Some(origin) => Bounds { origin, size },
        None => Bounds::centered(None, size, cx),
    };
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Blurred,
        ..Default::default()
    };
    let events = state.events.clone();
    let view = clipz.clone();
    let window = cx.open_window(options, |window, cx| {
        cx.new(|cx| Popover::new(view, events, window, cx))
    });
    clipz.update(cx, |clipz, _| clipz.popover = window.ok());
}
