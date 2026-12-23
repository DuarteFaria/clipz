use crate::settings::SourceApp;
use gpui::{Hsla, SharedString};
use serde::Deserialize;
use std::path::Path;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// A file entry holds every copied path, separated by NUL.
const PATH_SEPARATOR: char = '\0';
const LABEL_CHARS: usize = 160;

#[derive(Clone, Copy, Debug, Deserialize, Hash, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum EntryKind {
    Text,
    Image,
    File,
    Url,
    Color,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WireEntry {
    id: u64,
    content: String,
    timestamp: i64,
    #[serde(rename = "type")]
    kind: EntryKind,
    is_current: bool,
    pinned: bool,
    rich: bool,
    /// Bundle ID and name, separated by a space.
    app: Option<String>,
}

/// Everything a row or a search needs is derived once, off the UI thread.
#[derive(Clone, Debug, Deserialize)]
#[serde(from = "WireEntry")]
pub struct Entry {
    pub id: u64,
    pub kind: EntryKind,
    pub content: SharedString,
    pub label: SharedString,
    pub detail: Option<SharedString>,
    pub timestamp: i64,
    pub is_current: bool,
    pub pinned: bool,
    /// Also has a formatted version, which only the backend holds.
    pub rich: bool,
    pub app: Option<SourceApp>,
    haystack: String,
}

impl From<WireEntry> for Entry {
    fn from(wire: WireEntry) -> Self {
        let (label, detail) = describe(wire.kind, &wire.content);
        let kind_words = match wire.kind {
            EntryKind::Text => "",
            EntryKind::Image => "image ",
            EntryKind::File => "file ",
            EntryKind::Url => "link url ",
            EntryKind::Color => "color ",
        };
        let app = wire.app.as_deref().and_then(|app| app.split_once(' '));
        let app = app.map(|(bundle_id, name)| SourceApp {
            bundle_id: bundle_id.into(),
            name: name.into(),
        });
        let app_name = app.as_ref().map_or("", |app| &app.name);
        let content = match wire.kind {
            EntryKind::Image => "",
            _ => &wire.content,
        };
        let haystack = fold(&format!("{kind_words}{app_name}\n{content}"));
        Self {
            id: wire.id,
            kind: wire.kind,
            label: label.into(),
            detail: detail.map(Into::into),
            haystack,
            content: wire.content.into(),
            timestamp: wire.timestamp,
            is_current: wire.is_current,
            pinned: wire.pinned,
            rich: wire.rich,
            app,
        }
    }
}

impl Entry {
    pub fn paths(&self) -> impl Iterator<Item = &Path> {
        self.content.split(PATH_SEPARATOR).map(Path::new)
    }

    fn matches(&self, terms: &[String]) -> bool {
        terms.iter().all(|term| self.haystack.contains(term))
    }
}

pub fn search(entries: &[Entry], query: &str) -> Vec<usize> {
    let terms: Vec<String> = query.split_whitespace().map(fold).collect();
    (0..entries.len())
        .filter(|index| entries[*index].matches(&terms))
        .collect()
}

/// Lowercases and drops accents, so "sao" finds "São".
fn fold(text: &str) -> String {
    if text.is_ascii() {
        return text.to_ascii_lowercase();
    }
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .flat_map(char::to_lowercase)
        .collect()
}

fn describe(kind: EntryKind, content: &str) -> (String, Option<String>) {
    match kind {
        EntryKind::Image => ("Image".into(), None),
        EntryKind::File => {
            let mut paths = content.split(PATH_SEPARATOR).map(Path::new);
            let first = paths.next().unwrap_or(Path::new(""));
            let name = first.file_name().unwrap_or(first.as_os_str());
            let name = name.to_string_lossy().into_owned();
            match paths.count() {
                0 => (name, first.parent().map(shorten_home)),
                more => (
                    format!("{name} + {more} more"),
                    Some(format!("{} files", more + 1)),
                ),
            }
        }
        _ => {
            // Bounded, so a huge entry costs no more than a small one.
            let start = content.trim_start();
            let head: String = start.chars().take(LABEL_CHARS).collect();
            let label = head.split_whitespace().collect::<Vec<_>>().join(" ");
            let lines = content.trim_end().lines().count();
            let label = if label.is_empty() {
                "Blank text".into()
            } else {
                label
            };
            (label, (lines > 1).then(|| format!("{lines} lines")))
        }
    }
}

pub fn shorten_home(path: &Path) -> String {
    match std::env::var_os("HOME").and_then(|home| path.strip_prefix(home).ok().map(Path::to_owned)) {
        Some(relative) => format!("~/{}", relative.display()),
        None => path.display().to_string(),
    }
}

pub fn age(timestamp_ms: i64, now_ms: i64) -> String {
    match (now_ms - timestamp_ms) / 1000 {
        ..60 => "now".into(),
        s @ 60..3600 => format!("{}m", s / 60),
        s @ 3600..86400 => format!("{}h", s / 3600),
        s => format!("{}d", s / 86400),
    }
}

pub fn parse_color(text: &str) -> Option<Hsla> {
    let text = text.trim();
    if let Some(hex) = text.strip_prefix('#') {
        let value = u32::from_str_radix(hex, 16).ok()?;
        return match hex.len() {
            3 => {
                let [r, g, b] = [value >> 8, value >> 4 & 0xf, value & 0xf].map(|c| c * 17);
                Some(gpui::rgb(r << 16 | g << 8 | b).into())
            }
            6 => Some(gpui::rgb(value).into()),
            8 => Some(gpui::rgba(value).into()),
            _ => None,
        };
    }

    let (function, arguments) = text.strip_suffix(')')?.split_once('(')?;
    let parts: Vec<&str> = arguments
        .split([',', '/', ' '])
        .filter(|part| !part.is_empty())
        .collect();
    // Percentages scale to 1, everything else to the channel's own range.
    let channel = |index: usize, range: f32| -> Option<f32> {
        let part = parts.get(index)?;
        let value = match part.strip_suffix('%') {
            Some(percent) => percent.parse::<f32>().ok()? / 100.0,
            None => part.trim_end_matches("deg").parse::<f32>().ok()? / range,
        };
        Some(value.clamp(0.0, 1.0))
    };
    let alpha = if parts.len() > 3 { channel(3, 1.0)? } else { 1.0 };
    let (first, second, third) = match function {
        "rgb" | "rgba" => (channel(0, 255.0)?, channel(1, 255.0)?, channel(2, 255.0)?),
        "hsl" | "hsla" => (channel(0, 360.0)?, channel(1, 100.0)?, channel(2, 100.0)?),
        _ => return None,
    };
    Some(if function.starts_with("rgb") {
        gpui::Rgba {
            r: first,
            g: second,
            b: third,
            a: alpha,
        }
        .into()
    } else {
        gpui::hsla(first, second, third, alpha)
    })
}

#[cfg(test)]
pub mod tests {
    use super::*;

    pub fn entry(id: u64, kind: EntryKind, content: &str) -> Entry {
        WireEntry {
            id,
            content: content.into(),
            timestamp: 0,
            kind,
            is_current: false,
            pinned: false,
            rich: false,
            app: Some("com.example.app Café".into()),
        }
        .into()
    }

    #[test]
    fn search_needs_every_term_and_ignores_case_and_accents() {
        let entries = [
            entry(1, EntryKind::Text, "Reunião em São Paulo"),
            entry(2, EntryKind::Url, "https://example.com/Docs"),
            entry(3, EntryKind::Image, "/images/clipz_1_paulo.png"),
        ];
        assert_eq!(search(&entries, "sao REUNIAO"), [0]);
        assert_eq!(search(&entries, "link docs"), [1]);
        assert_eq!(
            search(&entries, "paulo"),
            [0],
            "managed image paths are not content"
        );
        assert_eq!(search(&entries, "image"), [2]);
        assert_eq!(search(&entries, "  "), [0, 1, 2]);
        assert_eq!(
            search(&entries, "cafe image"),
            [2],
            "the source app is searchable"
        );
        assert!(search(&entries, "docs paulo").is_empty());
    }

    #[test]
    fn labels_are_one_line_and_describe_the_content() {
        let text = entry(1, EntryKind::Text, "\n\n  fn main() {\n\tprintln!();\n}\n");
        assert_eq!(text.label, "fn main() { println!(); }");
        assert_eq!(text.detail, Some("5 lines".into()));
        let files = entry(2, EntryKind::File, "/a/one.csv\0/a/two.csv\0/b/folder");
        assert_eq!(files.label, "one.csv + 2 more");
        assert_eq!(files.detail, Some("3 files".into()));
        assert_eq!(files.paths().count(), 3);
        assert_eq!(entry(3, EntryKind::Text, " \n ").label, "Blank text");
    }

    #[test]
    fn colors_parse_in_every_captured_notation() {
        let red = Some(gpui::rgb(0xff0000).into());
        for text in [
            "#f00",
            "#FF0000",
            "#ff0000ff",
            "rgb(255, 0, 0)",
            "rgb(100% 0% 0%)",
            "hsl(0, 100%, 50%)",
        ] {
            assert_eq!(parse_color(text), red, "{text}");
        }
        assert_eq!(parse_color("rgba(0, 0, 0, 0.5)").unwrap().a, 0.5);
        assert_eq!(parse_color("rgb(var(--x))"), None);
    }
}
