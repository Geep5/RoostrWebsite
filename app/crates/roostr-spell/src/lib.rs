//! English spellcheck: the word lists, loaded once on a background thread, and the words a
//! person added to them. Those live in device UI state under the web's `spell-ignore` key; the
//! editor adds them, Settings lists and removes them.

mod words;

use std::collections::HashSet;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use parking_lot::Mutex;
use roostr_core::{State, UiState};

pub use words::{Dictionary, Misspelling};

const ADDED_KEY: &str = "spell-ignore";

/// `None` until loaded; `Some(None)` when it could not load.
static DICTIONARY: Mutex<Option<Option<Arc<Dictionary>>>> = Mutex::new(None);
static LOADING: AtomicBool = AtomicBool::new(false);

/// Start loading the word lists (once per process).
pub fn ensure_loaded(s: &State) {
    if DICTIONARY.lock().is_some() || LOADING.swap(true, Ordering::SeqCst) {
        return;
    }
    s.rt.background(async move {
        let dict = match Dictionary::load() {
            Ok(d) => Some(Arc::new(d)),
            Err(error) => {
                log::warn!("spellcheck dictionary unavailable: {error:#}");
                None
            }
        };
        *DICTIONARY.lock() = Some(dict);
    })
    .detach();
}

/// The dictionary, once loaded (nothing is flagged before).
pub fn dictionary() -> Option<Arc<Dictionary>> {
    DICTIONARY.lock().clone().flatten()
}

/// The words a person added, by name.
pub fn added(ui: &UiState) -> Vec<String> {
    let mut words: Vec<String> = ui.get(ADDED_KEY).unwrap_or_default();
    words.sort_by_key(|w| w.to_lowercase());
    words.dedup();
    words
}

/// The added words as the dictionary looks them up. Read again every time, so what Settings
/// changes applies.
pub fn ignored(ui: &UiState) -> HashSet<String> {
    added(ui).into_iter().map(|w| w.to_lowercase()).collect()
}

/// "Add to dictionary".
pub fn add(word: &str, ui: &mut UiState) {
    let mut words = added(ui);
    let word = word.to_lowercase();
    if !words.contains(&word) {
        words.push(word);
        ui.set(ADDED_KEY, &words);
    }
}

/// Takes an added word back: it is flagged again.
pub fn remove(word: &str, ui: &mut UiState) {
    let mut words = added(ui);
    words.retain(|w| !w.eq_ignore_ascii_case(word));
    ui.set(ADDED_KEY, &words);
}
