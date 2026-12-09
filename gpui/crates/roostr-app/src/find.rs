//! Find in page (⌘F, Ctrl+F elsewhere) on a desktop object page: the bar
//! over the top-right of the main column, and the search it drives
//! ([`roostr_core::page_find`]) over what the object shows - its title, its
//! body (`roostr_editor::find_texts`; a query's, collection's or type's table:
//! `roostr_sets::find_texts`) and its Properties pane
//! (`roostr_properties::find_texts`). Typing searches as it goes; Enter and
//! Shift+Enter (or ↑ ↓) step through the matches, wrapping around, and bring
//! each into view (opening a closed toggle or the Properties column it is
//! in); Escape or ✕ closes the bar, clears the highlights and gives the
//! keyboard back to what had it. The chat is not searched.

use roostr_core::nav::Route;
use roostr_core::page_find::{self, PageFind};
use roostr_core::{PaneTab, State};
use roostr_ui::{Button, Glyph, Theme, glyph, ty};
use rune::{Cx, El, Key, KeyEvent, TextEdit, Tx, row, text, text_input};

use crate::object_page;

/// The query field's key.
pub(crate) const FIELD: &str = "find-field";

/// The bar's own state (the search itself is the core's [`PageFind`]).
#[derive(Default)]
struct FindBar {
    query: TextEdit,
    /// What had the keyboard when the bar opened: it gets it back on close.
    return_focus: Option<String>,
}

/// Follow the page while the bar is open. Call once.
pub(crate) fn register(s: &mut State) {
    s.on_poll(follow);
}

/// The object whose page shows on the desktop, if any: what ⌘F searches.
pub(crate) fn searchable(s: &State) -> Option<String> {
    match s.nav.route() {
        Route::Object(id) if !roostr_shell::is_mobile(s) && object_page::page(s, id).is_some() => {
            Some(id.clone())
        }
        _ => None,
    }
}

/// `(spot, text)` of everything `id`'s page shows that find searches, in reading order.
fn texts(s: &State, id: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    if let Some(title) = object_page::title_text(s, id) {
        out.push((page_find::TITLE.to_string(), title.to_string()));
    }
    out.extend(roostr_editor::find_texts(s, id));
    out.extend(roostr_sets::find_texts(s, id));
    if s.pane.available {
        out.extend(roostr_properties::find_texts(s, id));
    }
    out
}

/// Match the needle again in what the page shows now. True when the matches changed.
fn reindex(s: &mut State) -> bool {
    let Some(object) = s.get::<PageFind>().map(|f| f.object.clone()) else {
        return false;
    };
    if object.is_empty() {
        return false;
    }
    let texts = texts(s, &object);
    s.slot::<PageFind>().index(texts)
}

/// Each poll while the bar is open: the matches follow edits and loads; leaving
/// the page (or the desktop layout) closes the bar.
fn follow(s: &mut State) -> bool {
    let Some(object) = s
        .get::<PageFind>()
        .map(|f| f.object.clone())
        .filter(|o| !o.is_empty())
    else {
        return false;
    };
    if searchable(s).as_deref() != Some(object.as_str()) {
        *s.slot::<PageFind>() = PageFind::default();
        let bar = s.slot::<FindBar>();
        bar.query.focused = false;
        bar.return_focus = None;
        return true;
    }
    reindex(s)
}

/// ⌘F: open the bar on the shown object's page, or focus it again, its query
/// selected. False where there is nothing to search (the key stays the browser's).
pub(crate) fn open(s: &mut State, tx: &mut Tx) -> bool {
    let Some(id) = searchable(s) else {
        return false;
    };
    let focused = tx.focused().map(str::to_string);
    let bar = s.slot::<FindBar>();
    if focused.as_deref() != Some(FIELD) {
        bar.return_focus = focused;
    }
    let len = bar.query.text.len();
    bar.query.set_selection(0, len);
    let needle = bar.query.text.clone();
    let find = s.slot::<PageFind>();
    if !find.is_open_on(&id) {
        *find = PageFind {
            object: id,
            needle,
            ..PageFind::default()
        };
        reindex(s);
        goto(s, tx);
    }
    tx.focus(FIELD, false);
    true
}

/// Close the bar: the highlights go, the keyboard returns to what had it.
/// False when it was not open.
pub(crate) fn close(s: &mut State, tx: &mut Tx) -> bool {
    if s.get::<PageFind>().is_none_or(|f| f.object.is_empty()) {
        return false;
    }
    *s.slot::<PageFind>() = PageFind::default();
    let bar = s.slot::<FindBar>();
    bar.query.focused = false;
    match bar.return_focus.take() {
        Some(key) => tx.focus(key, false),
        None => tx.blur(),
    }
    true
}

/// The query changed: search again from the first match.
fn query_changed(s: &mut State, tx: &mut Tx) {
    let needle = s.slot::<FindBar>().query.text.clone();
    let find = s.slot::<PageFind>();
    find.needle = needle;
    find.hits.clear();
    find.current = 0;
    reindex(s);
    goto(s, tx);
}

/// The next match (`forward`) or the previous one, wrapping around.
fn step(s: &mut State, forward: bool, tx: &mut Tx) {
    reindex(s);
    s.slot::<PageFind>().step(forward);
    goto(s, tx);
}

/// Bring the current match into view: the closed toggles around it open, a
/// collapsed Properties column expands, and the page or pane scrolls to it.
fn goto(s: &mut State, tx: &mut Tx) {
    let Some((object, spot)) = s
        .get::<PageFind>()
        .and_then(|f| f.current_hit().map(|h| (f.object.clone(), h.spot.clone())))
    else {
        return;
    };
    if let Some(block) = page_find::block_of(&spot) {
        roostr_editor::reveal_block(s, &object, block);
    }
    if page_find::in_properties(&spot) {
        s.pane.set_open(PaneTab::Properties, true, &mut s.ui);
    }
    tx.scroll_center(roostr_ui::FIND_CURRENT);
}

/// Keys in the query field: Enter, Shift+Enter, Escape.
fn field_key(s: &mut State, ev: &KeyEvent, tx: &mut Tx) -> bool {
    match ev.key {
        Key::Enter => {
            step(s, !ev.mods.shift, tx);
            true
        }
        Key::Escape => close(s, tx),
        _ => false,
    }
}

/// The bar over `route`'s page while it is open there (`Pages::page_bar`).
pub(crate) fn bar(s: &State, cx: &mut Cx<State>, route: &Route) -> Option<El> {
    let Route::Object(id) = route else {
        return None;
    };
    let find = s.get::<PageFind>().filter(|f| f.is_open_on(id))?;
    let bar = s.get::<FindBar>()?;
    let t = roostr_shell::theme(s, cx);
    let field = text_input(&bar.query, ty::ui(13.).lh(18.))
        .single_line()
        .key(FIELD)
        .w(180.)
        .color(t.fg)
        .placeholder("Find in page", t.muted)
        .label("Find in page")
        .caret(t.fg, t.mark)
        .no_focus_ring()
        .on_edit(rune::edit_access(|s: &mut State| {
            &mut s.slot::<FindBar>().query
        }))
        .on_input_change(|s: &mut State, tx: &mut Tx| query_changed(s, tx))
        .on_input_key(field_key);
    let none = find.hits.is_empty();
    let count = find.count_text();
    Some(
        row()
            .key("find-bar")
            .h(36.)
            .pl(10.)
            .pr(4.)
            .gap(6.)
            .items_center()
            .fill(t.panel)
            .border(1., t.border)
            .radius(8.)
            // Pressing a button leaves the keyboard in the query.
            .preserve_focus_on_press(true)
            .child(glyph(Glyph::KitSearch, 14.).color(t.muted))
            .child(field)
            .child(
                text(count)
                    .key("find-count")
                    .font(ty::ui(12.))
                    .color(if none && !find.needle.is_empty() {
                        t.red
                    } else {
                        t.muted
                    })
                    .min_w(56.),
            )
            .child(icon_button(t, "find-prev", "Previous match", none, true))
            .child(icon_button(t, "find-next", "Next match", none, false))
            .child(
                Button::new("find-close")
                    .ghost()
                    .xsmall()
                    .square(24.)
                    .p(0.)
                    .accessibility_label("Close")
                    .tooltip("Close")
                    .child(glyph(Glyph::Close, 12.).color(t.muted))
                    .on_press_tx(|s: &mut State, tx: &mut Tx| {
                        close(s, tx);
                    })
                    .build(t),
            ),
    )
}

/// ↑ (`up`) or ↓: the previous or next match.
fn icon_button(t: &Theme, key: &str, label: &str, disabled: bool, up: bool) -> El {
    Button::new(key)
        .ghost()
        .xsmall()
        .square(24.)
        .p(0.)
        .disabled(disabled)
        .accessibility_label(label)
        .tooltip(label)
        .child(glyph(Glyph::ChevronDown, 14.).color(t.muted).rotate(if up {
            std::f32::consts::PI
        } else {
            0.
        }))
        .on_press_tx(move |s: &mut State, tx: &mut Tx| step(s, !up, tx))
        .build(t)
}
