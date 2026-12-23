use anyhow::{Context, Result};
use global_hotkey::hotkey::{Code, HotKey, Modifiers};
use serde::{Deserialize, Serialize};
use std::path::PathBuf;

/// An app that things are copied from.
#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
pub struct SourceApp {
    pub bundle_id: String,
    pub name: String,
}

#[derive(Clone, Debug, Deserialize, Serialize, PartialEq)]
#[serde(default)]
pub struct Settings {
    pub shortcut: String,
    pub max_entries: usize,
    pub expire_days: u16,
    pub auto_paste: bool,
    pub ignored_apps: Vec<SourceApp>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            shortcut: "shift+super+KeyV".into(),
            max_entries: 200,
            expire_days: 0,
            auto_paste: false,
            ignored_apps: Vec::new(),
        }
    }
}

fn path() -> Option<PathBuf> {
    let home = std::env::var_os("HOME")?;
    Some(PathBuf::from(home).join("Library/Application Support/Clipz/settings.json"))
}

impl Settings {
    pub fn load() -> Self {
        path()
            .and_then(|path| std::fs::read(path).ok())
            .and_then(|bytes| serde_json::from_slice(&bytes).ok())
            .unwrap_or_default()
    }

    pub fn save(&self) -> Result<()> {
        let path = path().context("HOME is not set")?;
        std::fs::create_dir_all(path.parent().context("no settings folder")?)?;
        let temporary = path.with_extension("json.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(temporary, path)?;
        Ok(())
    }

    pub fn ignores(&self, bundle_id: &str) -> bool {
        self.ignored_apps.iter().any(|app| app.bundle_id == bundle_id)
    }
}

/// None unless the keystroke can safely be claimed system-wide.
pub fn hotkey_from(keystroke: &gpui::Keystroke) -> Option<HotKey> {
    let mut modifiers = Modifiers::empty();
    modifiers.set(Modifiers::SUPER, keystroke.modifiers.platform);
    modifiers.set(Modifiers::ALT, keystroke.modifiers.alt);
    modifiers.set(Modifiers::CONTROL, keystroke.modifiers.control);
    let function_key = keystroke.key.len() > 1 && keystroke.key.starts_with('f');
    if modifiers.is_empty() && !function_key {
        return None;
    }
    modifiers.set(Modifiers::SHIFT, keystroke.modifiers.shift);
    let key = keystroke.key.parse::<HotKey>().ok()?.key;
    Some(HotKey::new(Some(modifiers), key))
}

pub fn shortcut_label(shortcut: &str) -> String {
    let Ok(hotkey) = shortcut.parse::<HotKey>() else {
        return shortcut.into();
    };
    let mut label = String::new();
    for (modifier, symbol) in [
        (Modifiers::CONTROL, '⌃'),
        (Modifiers::ALT, '⌥'),
        (Modifiers::SHIFT, '⇧'),
        (Modifiers::SUPER, '⌘'),
    ] {
        if hotkey.mods.contains(modifier) {
            label.push(symbol);
        }
    }
    let name = hotkey.key.to_string();
    label.push_str(match hotkey.key {
        Code::Equal => "=",
        Code::Minus => "-",
        Code::Comma => ",",
        Code::Period => ".",
        Code::Slash => "/",
        Code::Backslash => "\\",
        Code::Semicolon => ";",
        Code::Quote => "'",
        Code::Backquote => "`",
        Code::BracketLeft => "[",
        Code::BracketRight => "]",
        _ => name.trim_start_matches("Key").trim_start_matches("Digit"),
    });
    label
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shortcuts_are_recorded_and_labelled() {
        for (typed, label) in [
            ("cmd-shift-v", Some("⇧⌘V")),
            ("alt-cmd-=", Some("⌥⌘=")),
            ("ctrl-shift-space", Some("⌃⇧Space")),
            ("ctrl-1", Some("⌃1")),
            ("f5", Some("F5")),
            // These would swallow ordinary typing everywhere.
            ("v", None),
            ("shift-v", None),
        ] {
            let hotkey = hotkey_from(&gpui::Keystroke::parse(typed).unwrap());
            let shown = hotkey.map(|hotkey| shortcut_label(&hotkey.into_string()));
            assert_eq!(shown.as_deref(), label, "{typed}");
        }
        assert_eq!(
            shortcut_label("super+shift+KeyV"),
            "⇧⌘V",
            "previously saved spelling"
        );
    }

    #[test]
    fn settings_from_older_versions_keep_the_shortcut() {
        let settings: Settings = serde_json::from_str(r#"{"shortcut":"super+shift+KeyV"}"#).unwrap();
        assert_eq!(settings.shortcut, "super+shift+KeyV");
        assert_eq!(settings.max_entries, 200);
    }
}
