//! A view's records in a month, each on its day.

use std::collections::HashMap;
use std::rc::Rc;

use chrono::{DateTime, Datelike as _, Duration, Local, Months, NaiveDate, TimeZone as _};
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, ContextMenuEvent, PressEvent};
use roostr_core::types::{Fields, QueryRow, RelationDef, Value, is_locked_tool};
use roostr_views::board::ts_of;
use roostr_views::query::{DataViewKind, find_rel};

use crate::motion::button;
use crate::board::{Carried, make_at, write};
use crate::cards::{Cards, lead, quiet, record};
use crate::live::computed;
use crate::props::{menu_row, plain, popped};
use crate::shell::{is_phone, margin, touch, words};
use crate::signs::{Sign, sign};
use crate::table::open;
use crate::tips::tip;
use crate::views_bar;

const DAYS: [&str; 7] = ["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"];
const MONTHS: [&str; 12] = [
    "January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December",
];
/// The records a day shows; the rest are behind "+3 More objects".
const LIMIT: usize = 4;
/// How tall a day is.
const TALL: f32 = 136.0;

/// Whether the date `key` can be set: when a record was made and changed can't.
pub(crate) fn settable(relations: &[RelationDef], key: &str) -> bool {
    !matches!(key, "" | "createdDate" | "modifiedDate") && find_rel(relations, key).is_some_and(|r| !r.read_only)
}

/// `ms` on another day, at the hour it had.
pub(crate) fn on_day(ms: i64, day: NaiveDate) -> Option<i64> {
    let hour = local(ms).map(|t| t.time()).unwrap_or_default();
    // The hour a clock skips in spring is not there: an hour later is.
    let at = |hour| day.and_time(hour).and_local_timezone(Local).earliest();
    at(hour).or_else(|| at(hour.overflowing_add_signed(Duration::hours(1)).0)).map(|t| t.timestamp_millis())
}

/// When `ms` is here; nothing for no date.
pub(crate) fn local(ms: i64) -> Option<DateTime<Local>> {
    Local.timestamp_millis_opt(ms).earliest().filter(|_| ms != 0)
}

/// Noon of `day`, for a record made on it: no time zone moves it to another.
pub(crate) fn noon(day: NaiveDate) -> Option<i64> {
    Some(day.and_hms_opt(12, 0, 0)?.and_local_timezone(Local).earliest()?.timestamp_millis())
}

pub(crate) fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn first_of(day: NaiveDate) -> NaiveDate {
    day.with_day(1).unwrap_or(day)
}

/// The days a page for the month of `first` has: whole weeks, from a Monday.
fn page(first: NaiveDate) -> Vec<NaiveDate> {
    let before = i64::from(first.weekday().num_days_from_monday());
    let next = first.checked_add_months(Months::new(1)).unwrap_or(first);
    let days = ((next - first).num_days() + before + 6) / 7 * 7;
    (0..days).map(|n| first + Duration::days(n - before)).collect()
}

/// What the days of a month share.
#[derive(Clone)]
struct Month {
    id: Rc<str>,
    kind: DataViewKind,
    with: Cards,
    /// The first of the month shown.
    first: Signal<NaiveDate>,
    /// The records of each day, in the view's order.
    by_day: Memo<HashMap<NaiveDate, Vec<String>>>,
    /// The date shown by, while it can be set.
    key: Memo<Option<String>>,
    /// The day whose records a phone lists under the month.
    chosen: Signal<NaiveDate>,
}

impl Month {
    fn on(&self, day: NaiveDate) -> Vec<String> {
        self.by_day.with(|d| d.get(&day).cloned().unwrap_or_default())
    }

    /// Whether a record can be made on `day`: one is made today whatever the date says.
    fn makes(&self, day: NaiveDate) -> bool {
        self.key.with(Option::is_some) || day == today()
    }

    fn make(&self, day: NaiveDate) {
        if !untracked(|| self.makes(day)) {
            return;
        }
        let own = self.key.get_untracked().zip(noon(day)).map(|(key, at)| Fields::from([(key, Value::int(at))]));
        make_at(&self.id, self.kind, own.unwrap_or_default(), self.with.trouble, open);
    }

    fn put(&self, card: &Carried, day: NaiveDate) {
        let Some(key) = self.key.get_untracked() else { return };
        let was = self.with.shown.with_untracked(|h| {
            h.0.loaded.rows.iter().find(|r| r.id == card.record).filter(|r| !is_locked_tool(&r.fields)).map(|r| ts_of(r, &key))
        });
        let Some(was) = was.filter(|was| local(*was).map(|t| t.date_naive()) != Some(day)) else { return };
        if let Some(at) = on_day(was, day) {
            write(self.with, card.record.clone(), vec![(key, Some(Value::int(at)))], || {});
        }
    }

    /// `el` as the place of `day`, where a record can be let go.
    fn takes(&self, el: View, day: NaiveDate, over: Signal<bool>) -> View {
        let (month, key, menu) = (self.clone(), self.key, self.with.menu);
        el.can_drop(move |v: &DragValue| {
                menu.close();
                key.with_untracked(Option::is_some) && v.downcast_ref::<Carried>().is_some()
            })
            .on_drag_enter(move |_: &DragEvent| over.set(true))
            .on_drag_leave(move |_: &DragEvent| over.set(false))
            .on_drop(move |e: &DragEvent| {
                over.set(false);
                if let Some(card) = e.value.downcast_ref::<Carried>() {
                    month.put(card, day);
                }
            })
    }
}

/// A month of records, each on its day; one dragged to another day moves there.
pub(crate) fn month(id: Rc<str>, kind: DataViewKind, with: Cards) -> impl IntoElement {
    let Cards { shown, menu, view: shape, .. } = with;
    let first = signal(first_of(today()));
    let date = computed(move || shape.with(|v| v.date.clone()));
    let by_day = computed(move || {
        let key = date.get();
        let mut days: HashMap<NaiveDate, Vec<String>> = HashMap::new();
        shown.with(|h| {
            for row in &h.0.loaded.rows {
                if let Some(at) = local(ts_of(row, &key)) {
                    days.entry(at.date_naive()).or_default().push(row.id.clone());
                }
            }
        });
        days
    });
    let locked = views_bar::fixed(&id);
    let key = computed(move || {
        let key = date.get();
        (!locked.get() && shown.with(|h| settable(&h.0.relations, &key))).then_some(key)
    });
    let month = Month { id: id.clone(), kind, with, first, by_day, key, chosen: signal(today()) };
    let days = computed(move || page(first.get()));
    let weeks = move || days.with(|d| d.chunks(7).map(<[NaiveDate]>::to_vec).collect::<Vec<_>>());
    let line = || theme().border;
    let heads = DAYS.map(|d| {
        view()
            .flex_1()
            .px(px(if is_phone() { 0.0 } else { 10.0 }))
            .py(px(2.0))
            .when(is_phone(), |v| v.items_center())
            .when(!is_phone(), |v| v.items_end())
            .child(quiet(d.to_owned()))
            .into_element()
    });
    let (cells, list_of) = (month.clone(), month.clone());
    let table = view()
        .border_b_1()
        .border_color(line)
        .child(each(weeks, |w| w[0], move |week, _| {
            let month = cells.clone();
            let days = week.get_untracked().into_iter().enumerate().map(|(at, day)| {
                if is_phone() { small_day(day, month.clone()).into_element() } else { day_box(day, at, month.clone()).into_element() }
            });
            view().flex_row().border_t_1().border_color(line).child(days.collect::<Vec<_>>())
        }));
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(over_month(month))
        .child(view().flex_row().px(|| px(if is_phone() { 8.0 } else { margin().0 })).child(heads.into_iter().collect::<Vec<_>>()))
        .child(
            scroll().flex_1().child(
                view()
                    .px(|| px(if is_phone() { 8.0 } else { margin().0 }))
                    .pb(px(14.0))
                    .child(table)
                    .child(when(is_phone, move || chosen_day(list_of.clone()))),
            ),
        )
        .child(menu.shown(id, kind == DataViewKind::Collection))
}

/// The month and the year shown, each a list to choose from, and the way to the others.
fn over_month(month: Month) -> impl IntoElement {
    let Month { first, chosen, .. } = month;
    let go = move |by: i32| {
        let now = first.get_untracked();
        let months = Months::new(by.unsigned_abs());
        let next = if by < 0 { now.checked_sub_months(months) } else { now.checked_add_months(months) };
        first.set(next.unwrap_or(now));
    };
    let choice = |says: Rc<dyn Fn() -> String>| {
        view()
            .flex_row()
            .items_center()
            .gap(px(2.0))
            .h(px(if touch() { 40.0 } else { 26.0 }))
            .px(px(4.0))
            .rounded(px(4.0))
            .hover(|s| s.bg(|| theme().accent))
            .child(
                text(move || SharedString::from(says()))
                    .text_size(|| words(14.0))
                    .font_weight(FontWeight::SEMIBOLD)
                    .text_color(|| theme().foreground),
            )
            .child(sign(Sign::Down, 14.0, || theme().muted_foreground))
    };
    let (months, years) = (signal(false), signal(false));
    let month_rows = move || {
        let row = |at: u32| {
            menu_row(move || {
                months.set(false);
                first.set(first.get_untracked().with_month(at + 1).unwrap_or(first.get_untracked()));
            })
            .justify_between()
            .child(plain(MONTHS[at as usize]))
            .child(when(move || first.get().month0() == at, || sign(Sign::Check, 16.0, || theme().primary)))
            .into_element()
        };
        view().child((0..12).map(row).collect::<Vec<_>>())
    };
    let year_rows = move || {
        // Ten years either way of the one shown.
        let least = first.get_untracked().year() - 10;
        let line = if touch() { 40.0 } else { 30.0 };
        list(|| 21usize, move |at| {
            let year = move || least + at.index() as i32;
            menu_row(move || {
                years.set(false);
                first.set(first.get_untracked().with_year(untracked(year)).unwrap_or(first.get_untracked()));
            })
            .justify_between()
            .child(plain(move || SharedString::from(year().to_string())))
            .child(when(move || first.get().year() == year(), || sign(Sign::Check, 16.0, || theme().primary)))
        })
        .estimated_item_size(px(line))
        .initial_scroll_index(7)
        .h(px(line * 7.0))
    };
    let arrow = move |way: Sign, name: &'static str, by: i32| {
        button()
            .size(px(if touch() { 40.0 } else { 24.0 }))
            .items_center()
            .justify_center()
            .rounded(px(4.0))
            .hover(|s| s.bg(|| theme().accent))
            .accessibility_label(name)
            .tooltip(tip(name))
            .on_press(move || go(by))
            .child(sign(way, 18.0, || theme().muted_foreground))
    };
    view()
        .flex_row()
        .items_center()
        .justify_between()
        .px(move || px(margin().0 - 4.0))
        .pb(px(if touch() { 4.0 } else { 12.0 }))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(popped(months, choice(Rc::new(move || MONTHS[first.get().month0() as usize].to_owned())), month_rows))
                .child(popped(years, choice(Rc::new(move || first.get().year().to_string())), year_rows)),
        )
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .child(arrow(Sign::Left, "Previous month", -1))
                .child(
                    button()
                        .h(px(if touch() { 40.0 } else { 24.0 }))
                        .px(px(if touch() { 8.0 } else { 4.0 }))
                        .justify_center()
                        .rounded(px(4.0))
                        .hover(|s| s.bg(|| theme().accent))
                        .on_press(move || {
                            chosen.set(today());
                            first.set(first_of(today()));
                        })
                        .child(text("Today").text_size(|| words(14.0)).text_color(|| theme().foreground)),
                )
                .child(arrow(Sign::Right, "Next month", 1)),
        )
}

/// The day's number; today's is on the accent.
fn number(day: NaiveDate, month: &Month) -> impl IntoElement + use<> {
    let first = month.first;
    let now = day == today();
    let ink = move || match (now, day.month() == first.get().month()) {
        (true, _) => theme().primary_foreground,
        (false, true) => theme().foreground,
        (false, false) => theme().muted_foreground.opacity(0.6),
    };
    let round = view().h(px(24.0)).min_w(px(24.0)).px(px(4.0)).items_center().justify_center().rounded(px(12.0));
    let round = if now { round.bg(|| theme().primary) } else { round };
    round.child(text(day.day().to_string()).text_size(|| words(14.0)).text_color(ink))
}

fn day_box(day: NaiveDate, at: usize, month: Month) -> impl IntoElement {
    let (over, more, asked) = (signal(false), signal(false), signal(None::<Point<Points>>));
    let (here, some, rest, count) = (month.clone(), month.clone(), month.clone(), month.clone());
    let (makes, plus, twice, asks) = (month.clone(), month.clone(), month.clone(), month.clone());
    let left = computed(move || count.on(day).len().saturating_sub(LIMIT));
    let shaded = at > 4 && day != today();
    let place = view()
        .group()
        .flex_1()
        .min_w(px(0.0))
        .h(px(TALL))
        .px(px(4.0))
        .py(px(6.0))
        .border_r_1()
        .when(at == 0, |v| v.border_l_1())
        .border_color(|| theme().border)
        .overflow_hidden()
        .bg(move || match (over.get(), shaded) {
            (true, _) => theme().primary.opacity(0.12),
            (false, true) => theme().muted.opacity(0.5),
            (false, false) => theme().background,
        })
        // The "+" is what the keyboard stops at.
        .focusable(false)
        .on_press(move |e: &PressEvent| {
            if e.clicks == 2 {
                twice.make(day);
            }
        })
        .on_context_menu(move |e: &ContextMenuEvent| {
            if untracked(|| asks.makes(day)) {
                asked.set(Some(e.page_position));
            }
        });
    here.takes(place, day, over)
        .child(
            view()
                .flex_row()
                .items_center()
                .justify_between()
                .child(when(move || makes.makes(day), move || {
                    let month = plus.clone();
                    button()
                        .size(px(24.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(6.0))
                        .opacity(0.0)
                        .group_hover(|s| s.opacity(1.0))
                        .focus_visible(|s| s.opacity(1.0))
                        .hover(|s| s.bg(|| theme().accent))
                        .accessibility_label(format!("New Object on {}", day.format("%-d %B")))
                        .tooltip(tip("New Object"))
                        .on_press(move || month.make(day))
                        .child(sign(Sign::Plus, 18.0, || theme().muted_foreground))
                }))
                .child(view().flex_1())
                .child(number(day, &here)),
        )
        .child(each(
            move || some.on(day).into_iter().take(LIMIT).collect::<Vec<_>>(),
            Clone::clone,
            move |id, _| line_of(id.get_untracked(), here.clone(), 18.0),
        ))
        .child(when(move || left.get() > 0, move || {
            let rest = rest.clone();
            let line = move || SharedString::from(format!("+{} More {}", left.get(), if left.get() == 1 { "object" } else { "objects" }));
            let sign = view().h(px(18.0)).px(px(4.0)).justify_center().rounded(px(4.0)).hover(|s| s.bg(|| theme().accent)).child(
                text(line).text_size(px(12.0)).number_of_lines(1).text_color(|| theme().muted_foreground),
            );
            popped(more, sign, move || whole_day(day, rest.clone()))
        }))
        .child(asking(day, asked, month))
}

/// What a right-click on a day offers.
fn asking(day: NaiveDate, at: Signal<Option<Point<Points>>>, month: Month) -> impl IntoElement {
    dynamic(move || {
        let point = at.get()?;
        let bounds = Bounds { origin: point, size: Size { width: px(1.0), height: px(1.0) } };
        let month = month.clone();
        Some(untracked(|| {
            overlay()
                .anchor_bounds(move || bounds)
                .placement(Placement::Bottom)
                .align(Align::Start)
                .on_press_outside(move |_: &Point<Points>| at.set(None))
                .on_cancel(move || at.set(None))
                .child(crate::chat::panel().min_w(px(180.0)).child(
                    menu_row(move || {
                        at.set(None);
                        month.make(day);
                    })
                    .child(plain("New Object")),
                ))
        }))
    })
}

/// Every record of a day.
fn whole_day(day: NaiveDate, month: Month) -> impl IntoElement {
    let (of, makes, make) = (month.clone(), month.clone(), month.clone());
    let tall = if touch() { 40.0 } else { 26.0 };
    let count = computed({
        let month = month.clone();
        move || month.on(day)
    });
    view()
        .w(px(if is_phone() { 340.0 } else { 240.0 }))
        .child(view().flex_row().justify_between().items_center().px(px(8.0)).pb(px(4.0)).child(quiet(day.format("%A").to_string())).child(number(day, &month)))
        .child(
            list(move || count.with(Vec::len), move |at| {
                let id = computed(move || count.with(|c| c.get(at.index()).cloned()));
                let month = of.clone();
                dynamic(move || {
                    let id = id.get()?;
                    Some(untracked(|| line_of(id, month.clone(), tall)))
                })
            })
            .keys(move || count.get())
            .estimated_item_size(px(tall + 2.0))
            .h(move || px((count.with(Vec::len) as f32 * (tall + 2.0)).min(if is_phone() { 400.0 } else { 250.0 }))),
        )
        .child(when(move || makes.makes(day), move || {
            let month = make.clone();
            menu_row(move || month.make(day))
                .gap(px(4.0))
                .child(sign(Sign::Plus, 16.0, || theme().muted_foreground))
                .child(plain("New Object").text_color(|| theme().muted_foreground))
        }))
}

/// A record on its day.
fn line_of(id: String, month: Month, tall: f32) -> impl IntoElement {
    let Month { with, key, .. } = month;
    let of = id.clone();
    let row = computed(move || with.shown.with(|h| h.0.loaded.rows.iter().find(|r| r.id == of).cloned()));
    let said = move |row: &QueryRow| {
        let icon = !with.view.with(|v| v.hide_icon);
        let name = roostr_views::query::row_name(row);
        untracked(|| {
            view()
                .bg(crate::find::wash(roostr_core::page_find::cell(&row.id, "name")))
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .child(icon.then(|| lead(row, 16.0, with)))
                .child(
                    text(name)
                        .text_size(|| words(12.0))
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(|| theme().foreground),
                )
        })
    };
    dynamic(move || {
        let row = row.get()?;
        let moves = key.with(Option::is_some) && !is_locked_tool(&row.fields);
        let name = roostr_views::query::row_name(&row);
        let line = view()
            .relative()
            .h(px(tall))
            .mb(px(2.0))
            .px(px(if touch() { 8.0 } else { 4.0 }))
            .justify_center()
            .rounded(px(4.0))
            .overflow_hidden()
            .hover(|s| s.bg(|| theme().accent))
            .tooltip(crate::tips::says(move || name.clone()));
        let line = record(line, &id, with).child(said(&row));
        Some(match moves {
            false => line,
            true => line.drag_value(DragValue::new(Carried { record: id.clone(), from: String::new() })).drag_preview(
                view().h(px(28.0)).px(px(8.0)).max_w(px(220.0)).justify_center().rounded(px(6.0)).bg(|| theme().accent).child(said(&row)),
            ),
        })
    })
}

/// A day on a phone: its number, and a mark for each of its first records. A press lists them.
fn small_day(day: NaiveDate, month: Month) -> impl IntoElement {
    let (over, chosen) = (signal(false), month.chosen);
    let (dots, count) = (month.clone(), month.clone());
    let size = computed(move || count.on(day).len());
    let label = move || SharedString::from(format!("{}, {}", day.format("%-d %B"), size.get()));
    let place = view()
        .flex_1()
        .h(px(58.0))
        .pt(px(4.0))
        .items_center()
        .gap(px(4.0))
        .rounded(px(8.0))
        .role(AccessibilityRole::Button)
        .label(label.into_reactive())
        .bg(move || match (over.get(), chosen.get() == day) {
            (true, _) => theme().primary.opacity(0.2),
            (false, true) => theme().accent,
            (false, false) => theme().background,
        })
        .cursor_pointer()
        .on_press(move |_: &PressEvent| chosen.set(day));
    month
        .takes(place, day, over)
        .child(number(day, &month))
        .child(view().flex_row().gap(px(3.0)).child(dynamic(move || {
            let dot = |_| view().size(px(5.0)).rounded(px(2.5)).bg(|| theme().primary).into_element();
            Some(view().flex_row().gap(px(3.0)).child((0..dots.on(day).len().min(3)).map(dot).collect::<Vec<_>>()))
        })))
}

/// The records of the day chosen, under a phone's month.
fn chosen_day(month: Month) -> impl IntoElement {
    let chosen = month.chosen;
    let (all, makes, make) = (month.clone(), month.clone(), month.clone());
    let title = move || SharedString::from(chosen.get().format("%A, %-d %B").to_string());
    view()
        .px(px(8.0))
        .pt(px(12.0))
        .child(text(title).text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).pb(px(4.0)).text_color(|| theme().foreground))
        .child(each(move || all.on(chosen.get()), Clone::clone, move |id, _| line_of(id.get_untracked(), month.clone(), 44.0)))
        .child(when(move || makes.makes(chosen.get()), move || {
            let month = make.clone();
            menu_row(move || month.make(chosen.get_untracked()))
                .h(px(44.0))
                .gap(px(4.0))
                .child(sign(Sign::Plus, 20.0, || theme().muted_foreground))
                .child(plain("New Object").text_color(|| theme().muted_foreground))
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_page_is_whole_weeks_around_its_month() {
        let day = |y, m, d| NaiveDate::from_ymd_opt(y, m, d).unwrap();
        // February 2027 starts on a Monday and has four weeks exactly.
        assert_eq!(page(day(2027, 2, 1)).len(), 28);
        let august = page(day(2026, 8, 1));
        assert_eq!((august[0], august[august.len() - 1]), (day(2026, 7, 27), day(2026, 9, 6)));
    }

    /// What is moved to another day keeps its hour.
    #[test]
    fn a_day_changes_and_the_hour_stays() {
        let day = |d| NaiveDate::from_ymd_opt(2026, 12, d).unwrap();
        let at = day(3).and_hms_opt(17, 45, 0).unwrap().and_local_timezone(Local).unwrap().timestamp_millis();
        let moved = local(on_day(at, day(9)).unwrap()).unwrap();
        assert_eq!(moved.naive_local(), day(9).and_hms_opt(17, 45, 0).unwrap());
    }
}
