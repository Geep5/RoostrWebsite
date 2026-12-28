//! What a view says of its records' properties, in a table, on a card and in a list, and the box
//! that changes one where it stands.

use std::cell::RefCell;
use std::rc::Rc;

use chrono::{Local, TimeZone as _};
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, PressEvent};
use roostr_core::State;
use roostr_core::objects::type_icon;
use roostr_core::relations::object_space_id;
use roostr_core::types::{QueryRow, RelationDef, is_locked_tool};
use roostr_views::config::Align as Side;
use roostr_views::query::{find_rel, link_ids, row_name, string_items};
use roostr_views::rows::{cell_value, format_of, is_editable};

use crate::cards::Cards;
use crate::live::{computed, later, peek, read};
use crate::props::{self, plain, popped};
use crate::shell::{is_phone, listed, words};
use crate::table::{Held, commits, mark_of, one_line, opens, tag, tick};

/// Where a value stands: a table has a line of its own for it.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum On {
    Table { wrap: bool, side: Side },
    Card,
    List,
}

impl On {
    fn table(self) -> bool {
        matches!(self, Self::Table { .. })
    }

    /// How many of a property's options or links show; the rest are counted.
    fn most(self) -> usize {
        if self.table() { usize::MAX } else { 2 }
    }
}

/// The name of a day close by.
fn near(ms: i64) -> Option<&'static str> {
    let day = Local.timestamp_millis_opt(ms).earliest()?.date_naive();
    match (day - Local::now().date_naive()).num_days() {
        -1 => Some("Yesterday"),
        0 => Some("Today"),
        1 => Some("Tomorrow"),
        _ => None,
    }
}

/// What the property `key` of `row` says.
fn said(s: &State, held: &Held, row: &QueryRow, key: &str) -> String {
    let at = match key {
        "createdAt" => Some(row.created_at),
        "updatedAt" => Some(row.updated_at),
        _ if format_of(&held.relations, key) == "date" => row.fields.get(key).and_then(|v| v.int_value),
        _ => None,
    };
    match at {
        Some(0) => String::new(),
        Some(ms) if near(ms).is_some() => near(ms).unwrap_or_default().to_owned(),
        _ => cell_value(s, row, key, &held.relations, &held.loaded.serving),
    }
}

/// [`said`], in one line: as finding text reads it too.
pub(crate) fn line_of(s: &State, held: &Held, row: &QueryRow, key: &str) -> String {
    one_line(&said(s, held, row, key))
}

/// A web address without what every one of them has, its path cut short.
fn short_url(url: &str) -> String {
    let bare = url.split_once("://").map_or(url, |(_, rest)| rest);
    let bare = bare.strip_prefix("www.").unwrap_or(bare).trim_end_matches('/');
    let (host, path) = bare.find('/').map_or((bare, ""), |at| bare.split_at(at));
    let path = path.split(['?', '#']).next().unwrap_or_default();
    if path.chars().count() <= 12 {
        return format!("{host}{path}");
    }
    let start: String = path.chars().take(4).collect();
    let end = path.chars().rev().take(6).collect::<Vec<_>>().into_iter().rev().collect::<String>();
    format!("{host}{start}…{end}")
}

/// The property `key` of `row`, as it looks there; none where it has nothing to say.
pub(crate) fn value(held: &Held, row: &QueryRow, key: &str, on: On) -> Option<AnyElement> {
    if let Some(offer) = crate::status::signed_out(row, key) {
        return Some(offer);
    }
    let rel = find_rel(&held.relations, key);
    let stored = row.fields.get(key);
    let wraps = matches!(on, On::Table { wrap: true, .. });
    let several = |all: Vec<AnyElement>, count: usize| {
        let more = count.saturating_sub(on.most());
        let line = view()
            .flex_row()
            .items_center()
            .gap(px(if on.table() { 8.0 } else { 6.0 }))
            .min_w(px(0.0))
            .flex_shrink(1.0)
            .when(wraps, |v| v.flex_wrap())
            .children(all)
            .child((more > 0).then(|| small(format!("+{more}"))));
        (count > 0).then(|| line.into_element())
    };
    match rel.map_or("", |r| r.format.as_str()) {
        format @ ("tag" | "status") => {
            let options = rel.map(|r| r.options.as_slice()).unwrap_or_default();
            let all = string_items(stored);
            let count = all.len();
            let pills = all.into_iter().take(on.most()).map(|item| {
                let color = options.iter().find(|o| o.text == item).map_or("", |o| o.color.as_str());
                tag(item, color, if on.table() { 24.0 } else { 20.0 }, format == "status")
            });
            several(pills.collect(), count)
        }
        "object" => {
            let ids = stored.map(link_ids).unwrap_or_default();
            let count = ids.len();
            several(ids.into_iter().take(on.most()).map(|id| link(id, on)).collect(), count)
        }
        format => {
            let long = format == "longtext";
            let (of, name) = (row.clone(), key.to_owned());
            let short = format == "url" && !on.table();
            let line = move |s: &State, held: &Held| {
                let line = said(s, held, &of, &name);
                match () {
                    _ if short => short_url(&line),
                    _ if wraps => line,
                    _ => one_line(&line),
                }
            };
            let label = if key == "type" {
                // A type's name is not the row's: it can change alone.
                let own = Held { relations: Vec::new(), ..Held::default() };
                let commits = commits();
                let shown = computed(move || {
                    commits.get();
                    SharedString::from(peek(|s| line(s, &own)))
                });
                text(move || shown.get())
            } else {
                let shown = peek(|s| line(s, held));
                if shown.is_empty() {
                    return None;
                }
                text(shown)
            };
            let bad = key == "error" || (key == "serving" && held.loaded.serving.get(&row.id).is_some_and(|i| i.warning));
            let icon = match key {
                "type" => peek(|s| type_icon(&s.store, &row.type_key, &object_space_id(&s.store, &row.fields))),
                "serving" => held.loaded.serving.get(&row.id).map(|i| i.icon.clone()).unwrap_or_default(),
                _ => String::new(),
            };
            let lines = match on {
                On::Table { wrap: true, .. } => 15,
                On::Card if long => 2,
                _ => 1,
            };
            let label = sized(label, on).number_of_lines(lines).flex_shrink(1.0).min_w(px(0.0)).text_color(move || {
                match () {
                    _ if bad => theme().destructive,
                    _ if on.table() => theme().foreground,
                    _ => theme().muted_foreground,
                }
            });
            let label = match on {
                On::Table { side: Side::Center, .. } => label.text_center(),
                On::Table { side: Side::Right, .. } => label.text_right(),
                _ => label,
            };
            if icon.is_empty() {
                return Some(label.into_element());
            }
            let mark = mark_of(&icon, if on.table() { 16.0 } else { 14.0 });
            Some(view().flex_row().items_center().gap(px(6.0)).min_w(px(0.0)).flex_shrink(1.0).child(mark).child(label).into_element())
        }
    }
}

fn sized(line: Text, on: On) -> Text {
    if on.table() {
        line.text_size(px(14.0)).line_height(px(20.0))
    } else {
        line.text_size(|| words(12.0)).line_height(px(18.0))
    }
}

fn small(line: String) -> Text {
    text(line).text_size(|| words(12.0)).flex_shrink(0.0).text_color(|| theme().muted_foreground)
}

/// A linked object: it opens on a press.
fn link(id: String, on: On) -> AnyElement {
    let of = id.clone();
    let commits = commits();
    let shown = computed(move || {
        commits.get();
        read(|s| listed(&of, s))
    });
    let size = if on.table() { 16.0 } else { 14.0 };
    view()
        .role(AccessibilityRole::Link)
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .max_w(relative(1.0))
        .flex_shrink(0.0)
        .cursor_pointer()
        .on_press(move |e: &PressEvent| opens(id.clone(), e))
        .child(dynamic(move || shown.with(|(icon, _)| (!icon.is_empty()).then(|| mark_of(icon, size)))))
        .child(
            sized(text(move || SharedString::from(shown.with(|s| s.1.clone()))), on)
                .number_of_lines(1)
                .flex_shrink(1.0)
                .min_w(px(0.0))
                .text_color(move || if on.table() { theme().foreground } else { theme().muted_foreground }),
        )
        .into_element()
}

/// What a press on the property `key` of `row` changes; none where it is only read.
pub(crate) fn changeable(held: &Held, row: &QueryRow, key: &str) -> Option<Rc<RelationDef>> {
    if is_locked_tool(&row.fields) || !is_editable(&held.relations, key) {
        return None;
    }
    find_rel(&held.relations, key).cloned().map(Rc::new)
}

/// A property on a card or in a list's line, by its name when it is a box: a press changes it.
pub(crate) fn fact(held: &Held, row: &QueryRow, key: &str, on: On, with: Cards) -> Option<AnyElement> {
    let rel = changeable(held, row, key);
    let round = |v: View| v.max_w(relative(1.0)).rounded(px(12.0)).hover(|s| s.bg(|| theme().accent));
    if let Some(boxed) = find_rel(&held.relations, key).filter(|r| r.format == "checkbox") {
        let name = small(boxed.name.clone()).number_of_lines(1).flex_shrink(1.0);
        let tick = tick(row, key, boxed.name.clone(), rel.is_some(), 16.0, with.menu.picked, with.shown);
        return Some(round(tick.flex_row().items_center().gap(px(5.0)).h(tall)).child(name).into_element());
    }
    let shown = value(held, row, key, on)?;
    let place = round(view()).min_h(tall).justify_center().px(px(4.0)).ml(px(-4.0)).child(shown);
    Some(match rel {
        Some(rel) => changes(place, row, rel, with).into_element(),
        None => place.into_element(),
    })
}

/// How tall a property is on a card and in a list: a finger needs more of it.
fn tall() -> Points {
    px(if is_phone() { 32.0 } else { 24.0 })
}

/// The property being changed, and where it stands in the window.
#[derive(Clone, PartialEq)]
pub(crate) struct Editing {
    object: String,
    rel: Rc<RelationDef>,
    at: Bounds<Points>,
}

/// `el` as the property `rel` of `row`: a press changes it there, one with Command or Shift picks
/// the row.
pub(crate) fn changes(el: View, row: &QueryRow, rel: Rc<RelationDef>, with: Cards) -> View {
    let place = element_ref();
    changes_at(el.element_ref(&place), place, row, rel, with)
}

/// [`changes`], the box standing over `place`.
pub(crate) fn changes_at(el: View, place: ElementRef, row: &QueryRow, rel: Rc<RelationDef>, with: Cards) -> View {
    let id = row.id.clone();
    with.menu
        .rested(el, &row.id)
        .role(AccessibilityRole::Button)
        .label(format!("{} of {}", rel.name, row_name(row)))
        .cursor_pointer()
        .on_press(move |e: &PressEvent| {
            if with.menu.picked.held(&id, e.modifiers, with.shown) {
                return;
            }
            let (object, rel) = (id.clone(), rel.clone());
            spawn(async move {
                if let Some(m) = place.measure().await {
                    let at = Bounds { origin: m.page, size: m.frame.size };
                    with.editing.set(Some(Editing { object, rel, at }));
                }
            });
        })
}

/// The least a box that changes a value is wide, however narrow its column.
const WIDE: f32 = 300.0;

/// The box over the property being changed; on a phone, a sheet.
pub(crate) fn editor(editing: Signal<Option<Editing>>) -> impl IntoElement {
    let close = move || {
        editing.try_set(None);
    };
    let sheet = signal(false);
    effect(move || {
        let on = editing.with(Option::is_some) && is_phone();
        spawn(async move {
            sheet.try_set(on);
        });
    });
    effect(move || {
        // Swiped away.
        if !sheet.get() && untracked(is_phone) && editing.with_untracked(Option::is_some) {
            spawn(async move { close() });
        }
    });
    let over = dynamic(move || {
        let now = editing.get().filter(|_| !is_phone())?;
        let at = now.at;
        Some(untracked(|| {
            overlay()
                .anchor_bounds(move || Bounds { size: Size { height: px(0.0), ..at.size }, ..at })
                .placement(Placement::Bottom)
                .align(Align::Start)
                .on_press_outside(move |_: &Point<Points>| close())
                .on_cancel(close)
                .child(
                    changing(&now, close)
                        .w(px(at.size.width.0.max(WIDE)))
                        .min_h(at.size.height)
                        .px(px(14.0))
                        .py(px(8.0))
                        .rounded(px(4.0))
                        .bg(|| theme().background)
                        .border_2()
                        .border_color(|| theme().primary.opacity(0.5)),
                )
        }))
    });
    let under = view().absolute().size(px(0.0)).overflow_hidden().child(popped(sheet, view(), move || {
        view().child(editing.get_untracked().map(|now| {
            let name = plain(now.rel.name.clone()).font_weight(FontWeight::SEMIBOLD).px(px(8.0)).pb(px(4.0));
            view().child(name).child(changing(&now, close).min_h(px(48.0)).px(px(8.0)))
        }))
    }));
    view().child(over).child(under)
}

/// The field or the menu that changes it. It closes with Return, and once one of several is chosen.
fn changing(now: &Editing, close: impl Fn() + Copy + 'static) -> View {
    let (id, rel) = (now.object.clone(), now.rel.clone());
    later(move |s| s.store.ensure_object(&id));
    let one = rel.format == "date" || rel.format == "status" || (rel.format == "tag" && rel.max_count == 1);
    let (id, key) = (now.object.clone(), rel.key.clone());
    let was = RefCell::new(None);
    effect(move || {
        let value = read(|s| s.store.object(&id).map(|o| o.field(&key).cloned()));
        if let Some(value) = value.filter(|_| one)
            && was.borrow_mut().get_or_insert_with(|| value.clone()) != &value
        {
            spawn(async move { close() });
        }
    });
    let cell = props::Cell { object: now.object.as_str().into(), rel, locked: false, opened: Some(Rc::new(close)), bulk: None };
    view().test_id("editing").justify_center().child(props::editor(cell))
}

#[cfg(test)]
mod tests {
    use super::short_url;

    #[test]
    fn a_long_address_keeps_its_ends() {
        assert_eq!(short_url("https://www.example.com/"), "example.com");
        assert_eq!(short_url("http://example.com/a/b"), "example.com/a/b");
        assert_eq!(short_url("https://example.com/articles/2026/longest?x=1"), "example.com/art…ongest");
    }
}
