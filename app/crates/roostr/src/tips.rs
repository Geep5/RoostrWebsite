//! What a button says when the pointer rests on it, with the keys that do the same.

use nsh_base::{TooltipElement, theme, tooltip};
use nsh_core::prelude::*;

/// Every shortcut of the window and of its text, by what it does.
pub(crate) const KEYS: [(&str, &str); 16] = [
    ("Search", "mod+k"),
    ("Create", "mod+n"),
    ("Settings", "mod+,"),
    ("Back", "mod+["),
    ("Forward", "mod+]"),
    ("Close tab", "mod+w"),
    ("Find in page", "mod+f"),
    ("Hide sidebar", "mod+\\"),
    ("Hide chat and properties", "mod+shift+\\"),
    ("Graph", "mod+shift+g"),
    ("Finder", "mod+j"),
    ("Bold", "mod+b"),
    ("Italic", "mod+i"),
    ("Underline", "mod+u"),
    ("Strikethrough", "mod+shift+s"),
    ("Code", "mod+e"),
];

/// The keys that do `name`.
pub(crate) fn keys_of(name: &str) -> &'static str {
    KEYS.iter().find(|k| k.0 == name).map(|k| k.1).unwrap_or_else(|| panic!("no keys do {name:?}"))
}

/// `name`, and the keys that do `what`, where some do.
pub(crate) fn with_keys(name: &str, what: &str) -> String {
    match KEYS.iter().find(|k| k.0 == what) {
        Some((_, keys)) => format!("{name}  {}", key_label(keys)),
        None => name.to_owned(),
    }
}

/// The hint that says `line`, below what it is on.
pub(crate) fn says(line: impl Fn() -> String + 'static) -> TooltipElement {
    tooltip()
        .placement(Placement::Bottom)
        .rounded(px(6.0))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().popover)
        .px(px(8.0))
        .py(px(4.0))
        .max_w(px(320.0))
        .transition_opacity()
        .duration(100.0)
        .starting_class("opacity-0")
        .ending_class("opacity-0")
        .child(text(move || SharedString::from(line())).text_size(px(12.0)).text_color(|| theme().popover_foreground))
}

/// The hint of a button called `name`.
pub(crate) fn tip(name: &'static str) -> TooltipElement {
    says(move || with_keys(name, name))
}
