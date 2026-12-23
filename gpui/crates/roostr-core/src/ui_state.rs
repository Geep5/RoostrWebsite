//! Device-local UI state: the native counterpart of the web app's
//! `localStorage` keys (`rail-width`, `side-width`, `nav-hidden`,
//! `section-collapsed`, `glon.channel`, `roostr.tabs.spaces`, `disc-drawer-w`,
//! `pane-props-w`, `pane-chat-open`, ...). One JSON object in the platform
//! config dir, rewritten on every change. Never synced.
//!
//! In the browser the object lives in `localStorage` under its own key
//! ([`WEB_KEY`]), apart from the Svelte app's keys on the same origin.

#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;

use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value as Json};

/// The `localStorage` key of the browser build's UI state.
#[cfg(target_family = "wasm")]
pub const WEB_KEY: &str = "roostr-gpui.ui-state";

/// The key of the colour theme preference ([`UiState::theme_name`]).
pub const THEME_KEY: &str = "theme";
/// The key of the UI font preference ([`UiState::font_name`]).
pub const FONT_KEY: &str = "font";

/// What is `stored`, with `key` as it is in `values`.
#[cfg(any(target_family = "wasm", test))]
fn with_key(stored: Option<&str>, key: &str, values: &Map<String, Json>) -> Map<String, Json> {
    let mut stored = stored
        .and_then(|raw| serde_json::from_str::<Map<String, Json>>(raw).ok())
        .unwrap_or_default();
    match values.get(key) {
        Some(value) => stored.insert(key.to_string(), value.clone()),
        None => stored.remove(key),
    };
    stored
}

/// The stored UI state ([`crate::State::ui`]).
pub struct UiState {
    #[cfg(not(target_family = "wasm"))]
    path: Option<PathBuf>,
    values: Map<String, Json>,
}

impl UiState {
    /// Load [`WEB_KEY`] from `localStorage`.
    #[cfg(target_family = "wasm")]
    pub fn load() -> Self {
        let values = web_storage()
            .and_then(|s| s.get_item(WEB_KEY).ok().flatten())
            .and_then(|raw| serde_json::from_str::<Map<String, Json>>(&raw).ok())
            .unwrap_or_default();
        Self { values }
    }

    /// Load `<config dir>/Roostr/ui-state.json` (or `ROOSTR_UI_STATE`).
    #[cfg(not(target_family = "wasm"))]
    pub fn load() -> Self {
        let path = std::env::var_os("ROOSTR_UI_STATE")
            .map(PathBuf::from)
            .or_else(|| dirs::config_dir().map(|d| d.join("Roostr").join("ui-state.json")));
        Self::load_from(path)
    }

    /// Load the state kept at `path` (`None`: nothing is kept).
    #[cfg(not(target_family = "wasm"))]
    pub(crate) fn load_from(path: Option<PathBuf>) -> Self {
        let values = path
            .as_ref()
            .and_then(|p| std::fs::read(p).ok())
            .and_then(|bytes| serde_json::from_slice::<Map<String, Json>>(&bytes).ok())
            .unwrap_or_default();
        Self { path, values }
    }

    /// The stored value for `key`, when present and of the expected shape.
    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Option<T> {
        let value = self.values.get(key)?.clone();
        serde_json::from_value(value).ok()
    }

    pub fn set<T: Serialize>(&mut self, key: &str, value: &T) {
        let Ok(value) = serde_json::to_value(value) else {
            return;
        };
        if self.values.get(key) == Some(&value) {
            return;
        }
        self.values.insert(key.to_string(), value);
        self.save(key);
    }

    pub fn remove(&mut self, key: &str) {
        if self.values.remove(key).is_some() {
            self.save(key);
        }
    }

    /// The colour theme the person picked in Settings (`"dark"`, `"light"` or `"system"`;
    /// roostr-ui's `ThemePref::from_name` reads it). `"dark"`, today's look, until one is picked.
    pub fn theme_name(&self) -> &str {
        self.values
            .get(THEME_KEY)
            .and_then(Json::as_str)
            .unwrap_or("dark")
    }

    /// Remember the picked colour theme (see [`Self::theme_name`]).
    pub fn set_theme_name(&mut self, name: &str) {
        self.set(THEME_KEY, &name);
    }

    /// The UI font the person picked in Settings (roostr-ui's `UiFont::from_name` reads it);
    /// empty until one is picked, which reads as the default.
    pub fn font_name(&self) -> &str {
        self.values
            .get(FONT_KEY)
            .and_then(Json::as_str)
            .unwrap_or("")
    }

    /// Remember the picked UI font (see [`Self::font_name`]).
    pub fn set_font_name(&mut self, name: &str) {
        self.set(FONT_KEY, &name);
    }

    /// Only `key` changes in what is stored: the origin's other tabs keep theirs there, too.
    #[cfg(target_family = "wasm")]
    fn save(&self, key: &str) {
        let Some(storage) = web_storage() else { return };
        let stored = storage.get_item(WEB_KEY).ok().flatten();
        let stored = with_key(stored.as_deref(), key, &self.values);
        match serde_json::to_string(&stored) {
            Ok(raw) => {
                if storage.set_item(WEB_KEY, &raw).is_err() {
                    log::warn!("could not save UI state to localStorage");
                }
            }
            Err(error) => log::warn!("could not encode UI state: {error}"),
        }
    }

    #[cfg(not(target_family = "wasm"))]
    fn save(&self, _: &str) {
        let Some(path) = &self.path else { return };
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        match serde_json::to_vec_pretty(&self.values) {
            Ok(bytes) => {
                // Write-then-rename so a crash never leaves half a file.
                let tmp = path.with_extension("json.tmp");
                if std::fs::write(&tmp, bytes)
                    .and_then(|()| std::fs::rename(&tmp, path))
                    .is_err()
                {
                    log::warn!("could not save UI state to {}", path.display());
                }
            }
            Err(error) => log::warn!("could not encode UI state: {error}"),
        }
    }
}

#[cfg(target_family = "wasm")]
fn web_storage() -> Option<web_sys::Storage> {
    web_sys::window()?.local_storage().ok()?
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_tab_writes_only_what_it_changed() {
        let map = |json: Json| json.as_object().cloned().unwrap();
        // This tab opened while the theme was light; another one made it dark since.
        let mine = map(serde_json::json!({ "theme": "light", "font": "geist" }));
        let stored = r#"{"theme":"dark","pane":true}"#;
        let written = with_key(Some(stored), "font", &mine);
        assert_eq!(
            written,
            map(serde_json::json!({ "theme": "dark", "pane": true, "font": "geist" }))
        );
        // One taken away goes there too, and what can't be read is no reason to stop.
        assert_eq!(
            with_key(Some(stored), "pane", &mine),
            map(serde_json::json!({ "theme": "dark" }))
        );
        assert_eq!(
            with_key(Some("not json"), "theme", &mine),
            map(serde_json::json!({ "theme": "light" }))
        );
    }
}
