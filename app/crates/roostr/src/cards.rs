//! A view's records as cards: on a board, in a month, in a gallery.

use std::collections::HashMap;

use chrono::{Datelike as _, Duration, Local, Months, NaiveDate, TimeZone as _};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use nsh_core::{AuxClickButton, AuxClickEvent, ContextMenuEvent, PressEvent};
use roostr_core::types::{QueryRow, RelationDef};
use roostr_core::api;
use roostr_views::board::{Column, cards_for, columns, moved, ts_of};
use roostr_views::query::{find_rel, row_icon, row_name, string_items};
use roostr_views::rows::cell_value;

use crate::live::{act, peek};
use crate::props::plain;
use crate::rows::Menu;
use crate::shell::tool;
use crate::table::{Held, Shown, Spec, mark, one_line, open_tab, opens, pill};

/// The card a drag carries: its record and the column it left.
#[derive(Clone, Debug, PartialEq)]
struct Carried {
    record: String,
    from: String,
}

/// What cards draw from, and the menu a right-click on one opens.
#[derive(Clone, Copy)]
pub(crate) struct Cards {
    pub spec: Memo<Option<Spec>>,
    pub shown: Signal<Shown>,
    pub menu: Menu,
}

impl Cards {
    fn keys(self) -> Vec<String> {
        self.spec.with(|s| s.as_ref().map(|s| s.visible.clone()).unwrap_or_default())
    }
}

/// `el` as a record: a press opens it, with Command or the middle button in a tab of its own.
fn record(el: View, id: &str, menu: Menu) -> View {
    let (here, tab, of) = (id.to_owned(), id.to_owned(), id.to_owned());
    el.on_press(move |e: &PressEvent| opens(here.clone(), e))
        .on_aux_click(move |e: &AuxClickEvent| {
            if e.button == AuxClickButton::Middle {
                open_tab(tab.clone());
            }
        })
        .on_context_menu(move |e: &ContextMenuEvent| menu.open(&of, e.page_position))
}

fn card() -> View {
    view()
        .gap(px(6.0))
        .p(px(10.0))
        .rounded(px(9.0))
        .bg(|| theme().card)
        .border_1()
        .border_color(|| theme().border)
        .hover(|s| s.border_color(|| theme().primary))
}

fn title(row: &QueryRow, lines: u32) -> impl IntoElement + use<> {
    view()
        .bg(crate::find::wash(roostr_core::page_find::cell(&row.id, "name")))
        .flex_row()
        .items_start()
        .gap(px(6.0))
        .child(mark(&peek(|s| row_icon(s, row))))
        .child(plain(row_name(row)).number_of_lines(lines).flex_shrink(1.0))
}

fn quiet(line: String) -> Text {
    text(line).text_size(px(12.0)).text_color(|| theme().muted_foreground)
}

/// A record's shown properties, a line each, those that say something.
fn facts(row: &QueryRow, held: &Held, keys: &[String]) -> Vec<AnyElement> {
    let fact = |key: &String| {
        if let Some(offer) = crate::status::signed_out(row, key) {
            return Some(offer);
        }
        let rel = find_rel(&held.relations, key);
        if let Some(rel) = rel.filter(|r| r.format == "tag" || r.format == "status") {
            let pills: Vec<AnyElement> = string_items(row.fields.get(key))
                .into_iter()
                .map(|item| {
                    let color = rel.options.iter().find(|o| o.text == item).map_or("", |o| o.color.as_str());
                    pill(item, color)
                })
                .collect();
            return (!pills.is_empty())
                .then(|| view().flex_row().flex_wrap().gap(px(4.0)).child(pills).into_element());
        }
        if let Some(rel) = rel.filter(|r| r.format == "checkbox") {
            let on = row.fields.get(key).and_then(|v| v.bool_value) == Some(true);
            return on.then(|| quiet(format!("✓ {}", rel.name)).into_element());
        }
        let line = peek(|s| one_line(&cell_value(s, row, key, &held.relations, &held.loaded.serving)));
        (!line.is_empty()).then(|| quiet(line).number_of_lines(2).into_element())
    };
    keys.iter().filter_map(fact).collect()
}

/// A column per value of the property grouped by; a card dragged to another takes its value.
pub(crate) fn board(id: String, holds: bool, with: Cards) -> impl IntoElement {
    let Cards { spec, shown, menu } = with;
    let rel = computed(move || {
        let key = spec.with(|s| s.as_ref().map(|s| s.group.clone()).unwrap_or_default());
        shown.with(|h| find_rel(&h.0.relations, &key).cloned())
    });
    let columns = computed(move || rel.with(|r| r.as_ref().map(columns).unwrap_or_default()));
    let grouped = move || rel.with(Option::is_some);
    let asked = move || shown.with(|h| h.0.asked);
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(when(move || asked() && !grouped(), || {
            quiet("Choose what to group by under Layout.".to_owned()).p(crate::shell::margin)
        }))
        .child(when(grouped, move || {
            scroll().horizontal().flex_1().child(view().flex_row().items_stretch().gap(px(10.0)).px(crate::shell::margin).pb(px(14.0)).child(each(
                columns,
                |c| c.id.clone(),
                move |column, _| lane(column.get_untracked(), rel, with),
            )))
        }))
        .child(menu.shown(id.as_str().into(), holds))
}

fn lane(column: Column, rel: Memo<Option<RelationDef>>, with: Cards) -> impl IntoElement {
    let Cards { shown, menu, .. } = with;
    let of = column.clone();
    let cards = computed(move || {
        let ids = |r: &RelationDef| shown.with(|h| cards_for(&h.0.loaded.rows, r, &of).iter().map(|r| r.id.clone()).collect());
        rel.with(|r| r.as_ref().map(ids).unwrap_or_default())
    });
    let to = column.id.clone();
    let take = move |e: &DragEvent| {
        let Some(card) = e.value.downcast_ref::<Carried>() else { return };
        let Some(rel) = rel.get_untracked() else { return };
        let value = shown.with_untracked(|h| {
            let row = h.0.loaded.rows.iter().find(|r| r.id == card.record)?;
            moved(&rel, row, &card.from, &to)
        });
        let Some(value) = value else { return };
        act(|s| {
            let task = match value {
                Some(value) => api::note::set_field(&card.record, &rel.key, value, s),
                None => api::note::delete_field(&card.record, &rel.key, s),
            };
            task.detach_and_log_err(&s.rt);
        });
    };
    let over = signal(false);
    let head = match column.color.is_empty() {
        true => plain(column.name.clone()).font_weight(FontWeight::SEMIBOLD).into_element(),
        false => pill(column.name.clone(), &column.color),
    };
    let from = column.id;
    view()
        .w(px(250.0))
        .rounded(px(12.0))
        .p(px(8.0))
        .gap(px(8.0))
        .bg(move || if over.get() { theme().accent } else { theme().muted.opacity(0.45) })
        .can_drop(|v: &DragValue| v.downcast_ref::<Carried>().is_some())
        .on_drag_enter(move |_: &DragEvent| over.set(true))
        .on_drag_leave(move |_: &DragEvent| over.set(false))
        .on_drop(move |e: &DragEvent| {
            over.set(false);
            take(e);
        })
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .px(px(4.0))
                .child(head)
                .child(text(move || SharedString::from(cards.with(Vec::len).to_string())).text_size(px(12.0)).text_color(|| theme().muted_foreground)),
        )
        .child(
            list(move || cards.with(Vec::len), move |at| {
                let from = from.clone();
                dynamic(move || {
                    let id = cards.with(|c| c.get(at.index()).cloned())?;
                    let keys = with.keys();
                    shown.with(|h| {
                        let row = h.0.loaded.rows.iter().find(|r| r.id == id)?;
                        let carried = Carried { record: id.clone(), from: from.clone() };
                        Some(
                            view().pb(px(7.0)).child(
                                record(card(), &id, menu)
                                    .drag_value(DragValue::new(carried))
                                    .drag_preview(card().w(px(230.0)).child(title(row, 2)))
                                    .child(title(row, 3))
                                    .child(facts(row, &h.0, &keys)),
                            ),
                        )
                    })
                })
            })
            .keys(move || cards.get())
            .estimated_item_size(px(60.0))
            .flex_1(),
        )
}

const DAYS: [&str; 7] = ["Mon", "Tue", "Wed", "Thu", "Fri", "Sat", "Sun"];

/// A month of records, each on its day; one dragged to another day moves there.
pub(crate) fn month(id: String, holds: bool, with: Cards) -> impl IntoElement {
    let Cards { spec, shown, menu } = with;
    let first_of = |d: NaiveDate| d.with_day(1).unwrap_or(d);
    let month = signal(first_of(Local::now().date_naive()));
    let date = computed(move || spec.with(|s| s.as_ref().map(|s| s.date.clone()).unwrap_or_default()));
    let by_day = computed(move || {
        let key = date.get();
        let mut days: HashMap<NaiveDate, Vec<String>> = HashMap::new();
        shown.with(|h| {
            for row in &h.0.loaded.rows {
                let at = ts_of(row, &key);
                if let Some(at) = Local.timestamp_millis_opt(at).earliest().filter(|_| at != 0) {
                    days.entry(at.date_naive()).or_default().push(row.id.clone());
                }
            }
        });
        days
    });
    let go = move |by: i32| {
        let now = month.get_untracked();
        let next = if by < 0 { now.checked_sub_months(Months::new(1)) } else { now.checked_add_months(Months::new(1)) };
        month.set(next.unwrap_or(now));
    };
    let weeks: Vec<AnyElement> = (0..6)
        .map(|week| {
            let days: Vec<AnyElement> =
                (0..7).map(|day| day_box(week * 7 + day, month, by_day, date, with).into_element()).collect();
            view().flex_row().flex_1().min_h(px(84.0)).gap(px(4.0)).child(days).into_element()
        })
        .collect();
    let heads = DAYS.map(|d| quiet(d.to_owned()).flex_1().px(px(6.0)).into_element());
    view()
        .flex_1()
        .min_h(px(0.0))
        .gap(px(4.0))
        .px(crate::shell::margin)
        .pb(px(14.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(plain(move || SharedString::from(month.get().format("%B %Y").to_string())).font_weight(FontWeight::SEMIBOLD).flex_1())
                .child(tool("‹", "Previous month", move || go(-1)))
                .child(button().px(px(8.0)).on_press(move || month.set(first_of(Local::now().date_naive()))).child(quiet("Today".to_owned())))
                .child(tool("›", "Next month", move || go(1))),
        )
        .child(view().flex_row().gap(px(4.0)).child(heads.into_iter().collect::<Vec<_>>()))
        .child(scroll().flex_1().child(view().gap(px(4.0)).min_h(relative(1.0)).child(weeks)))
        .child(menu.shown(id.as_str().into(), holds))
}

fn day_box(
    n: i64,
    month: Signal<NaiveDate>,
    by_day: Memo<HashMap<NaiveDate, Vec<String>>>,
    date: Memo<String>,
    with: Cards,
) -> impl IntoElement {
    let Cards { shown, menu, .. } = with;
    let day = computed(move || {
        let first = month.get();
        first - Duration::days(i64::from(first.weekday().num_days_from_monday())) + Duration::days(n)
    });
    let records = move || by_day.with(|d| d.get(&day.get()).cloned().unwrap_or_default());
    // Created and modified are when they happened: nothing moves those.
    let movable = move || !matches!(date.get_untracked().as_str(), "createdDate" | "modifiedDate" | "");
    let over = signal(false);
    let put = move |e: &DragEvent| {
        over.set(false);
        let Some(card) = e.value.downcast_ref::<Carried>() else { return };
        let key = date.get_untracked();
        let was = shown.with_untracked(|h| h.0.loaded.rows.iter().find(|r| r.id == card.record).map(|r| ts_of(r, &key)));
        // The hour it had stays.
        let hour = was.and_then(|ms| Local.timestamp_millis_opt(ms).earliest()).map(|t| t.time());
        let at = day.get_untracked().and_time(hour.unwrap_or_default()).and_local_timezone(Local).earliest();
        if let Some(at) = at {
            let value = roostr_core::types::Value::int(at.timestamp_millis());
            act(|s| api::note::set_field(&card.record, &key, value, s).detach_and_log_err(&s.rt));
        }
    };
    let today = move || day.get() == Local::now().date_naive();
    let inside = move || day.get().month() == month.get().month();
    view()
        .flex_1()
        .min_w(px(0.0))
        .p(px(5.0))
        .gap(px(3.0))
        .rounded(px(8.0))
        .bg(move || if over.get() { theme().accent } else { theme().card })
        .opacity(move || if inside() { 1.0_f32 } else { 0.45 })
        .can_drop(move |v: &DragValue| movable() && v.downcast_ref::<Carried>().is_some())
        .on_drag_enter(move |_: &DragEvent| over.set(true))
        .on_drag_leave(move |_: &DragEvent| over.set(false))
        .on_drop(put)
        .child(
            text(move || SharedString::from(day.get().day().to_string()))
                .text_size(px(11.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(move || if today() { theme().primary } else { theme().muted_foreground }),
        )
        .child(each(records, Clone::clone, move |id, _| {
            let id = id.get_untracked();
            let of = id.clone();
            let shown_row = computed(move || shown.with(|h| h.0.loaded.rows.iter().find(|r| r.id == of).cloned()));
            let carried = Carried { record: id.clone(), from: String::new() };
            record(view(), &id, menu)
                .px(px(5.0))
                .py(px(2.0))
                .rounded(px(5.0))
                .bg(|| theme().accent)
                .drag_value(DragValue::new(carried))
                .child(dynamic(move || Some(title(&shown_row.get()?, 1))))
        }))
}

/// Cards in lines as wide as the page allows.
pub(crate) fn gallery(id: String, holds: bool, with: Cards) -> impl IntoElement {
    let Cards { shown, menu, .. } = with;
    const LEAST: f32 = 190.0;
    let width = signal(px(800.0));
    let across = computed(move || ((width.get().0 - 2.0 * crate::shell::margin().0) / LEAST).floor().max(1.0) as usize);
    let count = move || shown.with(|h| h.0.loaded.rows.len());
    let relations = computed(move || shown.with(|h| h.0.relations.clone()));
    view()
        .flex_1()
        .min_h(px(0.0))
        .on_layout(move |e: &Bounds<Points>| width.set(e.size.width))
        .child(
            list(move || count().div_ceil(across.get()), move |at| {
                // Drawn again only when its own records change: a login's repair open on one stays.
                let held = computed(move || {
                    let n = across.get();
                    shown.with(|h| {
                        let rows = h.0.loaded.rows.iter().skip(at.index() * n).take(n);
                        rows.map(|r| (r.clone(), h.0.loaded.serving.get(&r.id).cloned())).collect::<Vec<_>>()
                    })
                });
                dynamic(move || {
                    held.with(|_| ());
                    relations.with(|_| ());
                    let (n, keys) = (across.get(), with.keys());
                    let first = at.index() * n;
                    shown.with_untracked(|h| {
                        let row = |i: usize| match h.0.loaded.rows.get(i) {
                            Some(row) => record(card(), &row.id, menu)
                                .flex_1()
                                .min_w(px(0.0))
                                .min_h(px(96.0))
                                .child(title(row, 2))
                                .child(facts(row, &h.0, &keys))
                                .into_element(),
                            // As wide as a card with nothing in it.
                            None => view().flex_1().min_w(px(0.0)).p(px(11.0)).into_element(),
                        };
                        let line: Vec<AnyElement> = (first..first + n).map(row).collect();
                        Some(view().flex_row().items_stretch().gap(px(10.0)).px(crate::shell::margin).pb(px(10.0)).child(line))
                    })
                })
            })
            .estimated_item_size(px(110.0))
            .flex_1(),
        )
        .child(menu.shown(id.as_str().into(), holds))
}
