//! A view's records as bars over the days, each from its start to its end.

use std::cell::Cell;
use std::rc::Rc;

use chrono::{Datelike as _, Duration, Months, NaiveDate};
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, MouseEvent, PressEvent};
use roostr_core::types::{QueryRow, Value, is_locked_tool};
use roostr_views::board::ts_of;
use roostr_views::query::{DataViewKind, row_name};

use crate::motion::button;
use crate::board::write;
use crate::calendar::{local, noon, on_day, settable, today};
use crate::cards::{Cards, lead, record};
use crate::live::{act, computed, read};
use crate::props::{self, menu_row, plain, popped, popped_at};
use crate::shell::{is_phone, margin, touch, words};
use crate::signs::{Sign, sign};
use crate::table::open;
use crate::tips::tip;
use crate::views_bar;

/// How far the days are apart, and what the line over them counts.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
enum Scale {
    #[default]
    Day,
    Week,
    Month,
}

impl Scale {
    const ALL: [Self; 3] = [Self::Day, Self::Week, Self::Month];

    fn name(self) -> &'static str {
        match self {
            Self::Day => "Day",
            Self::Week => "Week",
            Self::Month => "Month",
        }
    }

    /// How wide a day is.
    fn day(self) -> f32 {
        match self {
            Self::Day => 40.0,
            Self::Week => 14.0,
            Self::Month => 5.0,
        }
    }

    /// The months laid out before and after the one looked at.
    fn reach(self) -> u32 {
        match self {
            Self::Day => 3,
            Self::Week => 9,
            Self::Month => 24,
        }
    }

    /// The first of the days laid out around `day`, and the one after the last.
    fn window(self, day: NaiveDate) -> (NaiveDate, NaiveDate) {
        let first = day.with_day(1).unwrap_or(day);
        let from = first.checked_sub_months(Months::new(self.reach())).unwrap_or(first);
        let to = first.checked_add_months(Months::new(self.reach() + 1)).unwrap_or(first);
        (from, to)
    }

    /// The columns between `from` and `to`: where each starts, how many days it has.
    fn cells(self, (from, to): (NaiveDate, NaiveDate)) -> Vec<(NaiveDate, i64)> {
        let next = |day: NaiveDate| match self {
            Self::Day => day + Duration::days(1),
            Self::Week => day + Duration::days(7 - i64::from(day.weekday().num_days_from_monday())),
            Self::Month => first_after(day),
        };
        spans(from, to, next)
    }

    /// What stands over the columns: months, or years over months.
    fn heads(self, (from, to): (NaiveDate, NaiveDate)) -> Vec<(NaiveDate, i64)> {
        let year = |day: NaiveDate| NaiveDate::from_ymd_opt(day.year() + 1, 1, 1).unwrap_or(to);
        if self == Self::Month { spans(from, to, year) } else { spans(from, to, first_after) }
    }
}

/// The first of the month after `day`'s.
fn first_after(day: NaiveDate) -> NaiveDate {
    let first = day.with_day(1).unwrap_or(day);
    first.checked_add_months(Months::new(1)).unwrap_or(day + Duration::days(31))
}

fn spans(from: NaiveDate, to: NaiveDate, next: impl Fn(NaiveDate) -> NaiveDate) -> Vec<(NaiveDate, i64)> {
    let mut out = Vec::new();
    let mut at = from;
    while at < to {
        let end = next(at).min(to);
        out.push((at, (end - at).num_days()));
        at = end;
    }
    out
}

/// The days a record is on, the last one too.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Span {
    from: NaiveDate,
    to: NaiveDate,
}

impl Span {
    /// Of a record from `start` to `end` (0 for no date); one date alone, or an end before the
    /// start, is one day. Nothing without either.
    fn of(start: i64, end: i64) -> Option<Self> {
        let day = |ms| local(ms).map(|t| t.date_naive());
        let from = day(start).or_else(|| day(end))?;
        Some(Self { from, to: day(end).unwrap_or(from).max(from) })
    }

    /// Once `part` of it is dragged `by` days: neither end passes the other.
    fn dragged(self, part: Part, by: i64) -> Self {
        let by = Duration::days(by);
        match part {
            Part::Whole => Self { from: self.from + by, to: self.to + by },
            Part::Start => Self { from: (self.from + by).min(self.to), ..self },
            Part::End => Self { to: (self.to + by).max(self.from), ..self },
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Part {
    Whole,
    Start,
    End,
}

/// What a drag of a bar carries.
struct Pulled {
    record: String,
    part: Part,
}

/// The bar being dragged, and how many days it went.
#[derive(Clone, PartialEq)]
struct Moving {
    record: String,
    part: Part,
    by: i64,
}

/// The properties the bars are drawn from, and which of them can be set.
#[derive(Clone, PartialEq)]
struct Keys {
    start: String,
    end: String,
    sets_start: bool,
    sets_end: bool,
}

impl Keys {
    fn dates(&self, row: &QueryRow) -> (i64, i64) {
        let end = if self.end.is_empty() { 0 } else { ts_of(row, &self.end) };
        (ts_of(row, &self.start), end)
    }

    fn span(&self, row: &QueryRow) -> Option<Span> {
        let (start, end) = self.dates(row);
        Span::of(start, end)
    }

    /// Whether a bar has two ends of its own.
    fn two(&self) -> bool {
        !self.end.is_empty() && self.end != self.start
    }

    fn sets(&self, part: Part) -> bool {
        match part {
            Part::Whole => self.sets_start && (!self.two() || self.sets_end),
            Part::Start => self.two() && self.sets_start,
            Part::End => self.two() && self.sets_end,
        }
    }

    /// What to write on `row` once it is on `span`, at the hours it had.
    fn values(&self, row: &QueryRow, part: Part, span: Span) -> Vec<(String, Option<Value>)> {
        let (start, end) = self.dates(row);
        let on = |key: &str, ms: i64, day| on_day(ms, day).map(|at| (key.to_owned(), Some(Value::int(at))));
        // A date it doesn't have isn't made up by moving it.
        let first = (part != Part::End && (start != 0 || part == Part::Start)).then(|| on(&self.start, start.max(end), span.from));
        let last = (part != Part::Start && self.two() && (end != 0 || part == Part::End))
            .then(|| on(&self.end, if end != 0 { end } else { start }, span.to));
        first.into_iter().chain(last).flatten().collect()
    }
}

/// What the parts of a timeline share.
#[derive(Clone, Copy)]
struct Line {
    with: Cards,
    keys: Memo<Keys>,
    scale: Memo<Scale>,
    /// The days laid out, the last not one of them.
    window: Signal<(NaiveDate, NaiveDate)>,
    /// How far it is scrolled, and how wide what shows is.
    off: Signal<f32>,
    wide: Signal<f32>,
    moving: Signal<Option<Moving>>,
    /// The days of the bar under the pointer.
    over: Signal<Option<Span>>,
    scroller: ElementRef,
    /// A scroll of its own making is on its way.
    going: Signal<bool>,
    /// The timeline's: a menu that asks for a scroll is gone before it is made.
    owner: Owner,
}

impl Line {
    fn x(self, day: NaiveDate) -> f32 {
        (day - self.window.get().0).num_days() as f32 * self.scale.get().day()
    }

    fn full(self) -> f32 {
        let (from, to) = self.window.get();
        (to - from).num_days() as f32 * self.scale.get().day()
    }

    /// The day in the middle of what shows.
    fn middle(self) -> NaiveDate {
        let days = (self.off.get() + self.wide.get() / 2.0) / self.scale.get().day();
        self.window.get().0 + Duration::days(days as i64)
    }

    /// Brings `day` to the middle; days not laid out yet are first.
    fn show(self, day: NaiveDate, animated: bool) {
        let scale = self.scale.get_untracked();
        let (from, to) = self.window.get_untracked();
        let edge = Duration::days((self.wide.get_untracked() / scale.day()) as i64);
        let laid = day - edge >= from && day + edge < to;
        if !laid {
            self.window.set(scale.window(day));
        }
        self.going.set(true);
        let scrolled = async move {
            // The days have to be there to scroll to.
            timer(std::time::Duration::from_millis(16)).await;
            let x = untracked(|| self.x(day)) + (scale.day() - self.wide.get_untracked()) / 2.0;
            self.scroller.scroll_to(point(px(x.max(0.0)), px(0.0)), animated && laid);
            if !laid || !animated {
                self.off.set(x.max(0.0));
            }
            timer(std::time::Duration::from_millis(80)).await;
            self.going.set(false);
        };
        self.owner.run(|| spawn(scrolled));
    }

    /// The days of the bar of `row`, as it is being dragged.
    fn span(self, row: &QueryRow) -> Option<Span> {
        let span = self.keys.with(|k| k.span(row))?;
        Some(self.moving.with(|m| match m {
            Some(m) if m.record == row.id => span.dragged(m.part, m.by),
            _ => span,
        }))
    }
}

/// A bar narrower than this has no room for a name: it stands beside the bar.
const NAMED: f32 = 110.0;
/// A bar narrower than this has none for its icon either.
const SIGNED: f32 = 34.0;
/// How wide a name beside its bar gets.
const BESIDE: f32 = 180.0;

/// Where the name of a bar from `left` to `right` goes when it stands beside it, and how wide:
/// after the bar or, near the end of what shows (`off`, `wide` across), before it when there is
/// more room. `reach` is what of the room a grip takes. Nothing in a bar with room for it, nor
/// beside one out of sight: an arrow says that one's name.
fn beside((left, right): (f32, f32), (off, wide): (f32, f32), reach: f32) -> Option<(bool, f32)> {
    let end = off + wide;
    if right - left >= NAMED || right <= off || left >= end {
        return None;
    }
    let (after, before) = (end - right - reach, left - off - reach);
    let (before, room) = if after < BESIDE && before > after { (true, before) } else { (false, after) };
    Some((before, room.clamp(0.0, BESIDE)))
}

/// How tall a record's line is, and its bar.
fn tall() -> (f32, f32) {
    if touch() { (48.0, 40.0) } else { (36.0, 32.0) }
}

/// Where this device keeps the scale of the timelines of the object `id`.
fn kept(id: &str) -> String {
    format!("timeline-{id}")
}

pub(crate) fn timeline(id: Rc<str>, kind: DataViewKind, with: Cards) -> impl IntoElement {
    let Cards { shown, menu, view: shape, .. } = with;
    let of = id.clone();
    let scale = computed(move || {
        let kept: String = read(|s| s.ui.get(&kept(&of)).unwrap_or_default());
        Scale::ALL.into_iter().find(|s| s.name() == kept).unwrap_or_default()
    });
    let locked = views_bar::fixed(&id);
    let keys = computed(move || {
        let (start, end) = shape.with(|v| (v.date.clone(), v.end.clone()));
        let sets = |key: &str| !locked.get() && shown.with(|h| settable(&h.0.relations, key));
        Keys { sets_start: sets(&start), sets_end: sets(&end), start, end }
    });
    let line = Line {
        with,
        keys,
        scale,
        window: signal(scale.get_untracked().window(today())),
        off: signal(0.0),
        wide: signal(0.0),
        moving: signal(None),
        over: signal(None),
        scroller: element_ref(),
        going: signal(true),
        owner: Owner::current(),
    };
    let dated = computed(move || {
        let on = |h: &crate::table::Shown| h.0.loaded.rows.iter().filter(|r| keys.with(|k| k.span(r).is_some())).map(|r| r.id.clone()).collect::<Vec<_>>();
        shown.with(on)
    });
    // It opens on today, and stays on its day as the scale changes.
    let first = Cell::new(true);
    let on_size = move |e: &Bounds<Points>| {
        let was = line.wide.get_untracked();
        line.wide.set(e.size.width.0);
        if was == 0.0 && first.replace(false) {
            line.show(today(), false);
        }
    };
    let slid = animated_value(0.0);
    let sliding = slid.clone();
    let on_scroll = move |e: &ScrollEvent| {
        line.off.set(e.offset.x.0);
        let end = e.content_size.width.0 - e.size.width.0;
        // At either end more days are laid out, around those that show.
        if !line.going.get_untracked() && end > 0.0 && (e.offset.x.0 <= 0.0 || e.offset.x.0 >= end) {
            let middle = untracked(|| line.middle());
            line.window.set(line.scale.get_untracked().window(middle));
            line.show(middle, false);
        }
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(tools(id.clone(), line))
        .child(
            scroll()
                .horizontal()
                .flex_1()
                .element_ref(&line.scroller)
                .on_layout(on_size)
                .on_scroll(on_scroll)
                .scroll_value(&slid)
                .child(
                    view()
                        .h_full()
                        .w(move || px(line.full()))
                        .child(head(line))
                        .child(body(line, dated, sliding)),
                ),
        )
        .child(menu.shown(id, kind == DataViewKind::Collection))
}

/// The scale, the way to other days, and the records that are on none.
fn tools(id: Rc<str>, line: Line) -> impl IntoElement {
    let size = if touch() { 40.0 } else { 24.0 };
    let step = move |by: i32| {
        let middle = untracked(|| line.middle());
        // A month of days on; the wider scales go as far as they show.
        let months = Months::new(match line.scale.get_untracked() {
            Scale::Day => 1,
            Scale::Week => 3,
            Scale::Month => 12,
        });
        let to = if by < 0 { middle.checked_sub_months(months) } else { middle.checked_add_months(months) };
        line.show(to.unwrap_or(middle), true);
    };
    let small = move |of: Sign| {
        view().size(px(size)).items_center().justify_center().rounded(px(6.0)).hover(|s| s.bg(|| theme().accent)).child(
            sign(of, 18.0, || theme().muted_foreground),
        )
    };
    let arrow = move |way: Sign, name: &'static str, by: i32| {
        small(way).role(AccessibilityRole::Button).label(name).tooltip(tip(name)).cursor_pointer().on_press(move || step(by))
    };
    let (scales, day) = (signal(false), signal(false));
    let now = move || SharedString::from(line.scale.get().name());
    let says = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .h(px(size))
        .px(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .child(text(now).text_size(|| words(13.0)).text_color(|| theme().muted_foreground))
        .child(sign(Sign::Down, 14.0, || theme().muted_foreground));
    let rows = move || {
        let id = id.clone();
        let row = Scale::ALL.map(|scale| {
            let id = id.clone();
            menu_row(move || {
                scales.set(false);
                let middle = untracked(|| line.middle());
                act(|s| s.ui.set(&kept(&id), &scale.name()));
                line.window.set(scale.window(middle));
                line.show(middle, false);
            })
            .justify_between()
            .child(plain(scale.name()))
            .child(when(move || line.scale.get() == scale, || sign(Sign::Check, 16.0, || theme().primary)))
            .into_element()
        });
        view().child(row.into_iter().collect::<Vec<_>>())
    };
    let at = computed(move || noon(line.middle()));
    view()
        .flex_row()
        .items_center()
        .justify_end()
        .gap(px(2.0))
        .px(margin)
        .pb(px(4.0))
        .child(undated(line))
        .child(view().flex_1())
        .child(popped_at(scales, Align::End, says, rows))
        .child(arrow(Sign::Left, "Earlier", -1))
        .child(
            button()
                .h(px(size))
                .px(px(6.0))
                .justify_center()
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().accent))
                .on_press(move || line.show(today(), true))
                .child(text("Today").text_size(|| words(13.0)).text_color(|| theme().muted_foreground)),
        )
        .child(arrow(Sign::Right, "Later", 1))
        .child(popped_at(day, Align::End, small(Sign::Layout(roostr_views::view::Layout::Calendar)).label("Go to a day").tooltip(tip("Go to a day")), move || {
            props::month(at, move |ms| {
                day.set(false);
                if let Some(at) = local(ms) {
                    line.show(at.date_naive(), true);
                }
            })
        }))
}

/// The records without a date, which no bar shows: each opens, or gets days from today.
fn undated(line: Line) -> impl IntoElement {
    let Cards { shown, .. } = line.with;
    let rows = computed(move || {
        shown.with(|h| {
            let none = h.0.loaded.rows.iter().filter(|r| line.keys.with(|k| k.span(r).is_none()));
            none.map(|r| (r.id.clone(), row_name(r), is_locked_tool(&r.fields))).collect::<Vec<_>>()
        })
    });
    let says = move || SharedString::from(format!("No date: {}", rows.with(Vec::len)));
    let give = move |id: String| {
        let keys = line.keys.get_untracked();
        let last = today() + Duration::days(if keys.two() { 5 } else { 0 });
        let mut values = vec![(keys.start.clone(), noon(today()).map(Value::int))];
        if keys.two() {
            values.push((keys.end.clone(), noon(last).map(Value::int)));
        }
        write(line.with, id, values, || {});
        line.show(today(), true);
    };
    when(move || rows.with(|r| !r.is_empty()), move || {
        let sign_of = view()
            .h(px(if touch() { 40.0 } else { 24.0 }))
            .px(px(8.0))
            .justify_center()
            .rounded(px(6.0))
            .bg(|| theme().muted)
            .child(text(says).text_size(|| words(12.0)).text_color(|| theme().muted_foreground));
        popped(signal(false), sign_of, move || {
            let tall = if touch() { 44.0 } else { 30.0 };
            view().w(px(if is_phone() { 340.0 } else { 280.0 })).child(
                list(move || rows.with(Vec::len), move |at| {
                    let row = computed(move || rows.with(|r| r.get(at.index()).cloned()));
                    dynamic(move || {
                        let (id, name, locked) = row.get()?;
                        let of = id.clone();
                        let gives = !locked && line.keys.with(|k| k.sets(Part::Whole));
                        Some(
                            view()
                                .flex_row()
                                .items_center()
                                .child(menu_row(move || open(id.clone())).flex_1().min_w(px(0.0)).child(plain(name).number_of_lines(1)))
                                .child(gives.then(|| {
                                    button()
                                        .h(px(tall))
                                        .px(px(8.0))
                                        .justify_center()
                                        .on_press(move || give(of.clone()))
                                        .child(text("Set to today").text_size(|| words(12.0)).text_color(|| theme().primary))
                                })),
                        )
                    })
                })
                .estimated_item_size(px(tall))
                .h(move || px((rows.with(Vec::len) as f32 * tall).min(320.0))),
            )
        })
    })
}

/// The columns laid out, each with the scale it is for: a month is as many days at any.
fn scaled(line: Line, of: fn(Scale, (NaiveDate, NaiveDate)) -> Vec<(NaiveDate, i64)>) -> Vec<(Scale, (NaiveDate, i64))> {
    let scale = line.scale.get();
    of(scale, line.window.get()).into_iter().map(|span| (scale, span)).collect()
}

/// The months and the days over the bars, those of the bar pointed at marked.
fn head(line: Line) -> impl IntoElement {
    let heads = move || scaled(line, Scale::heads);
    let cells = move || scaled(line, Scale::cells);
    let tops = each(heads, |h| *h, move |head, _| {
        let (scale, (from, days)) = head.get_untracked();
        let year = scale == Scale::Month;
        let name = from.format(if year { "%Y" } else { "%B %Y" }).to_string();
        view().w(px(days as f32 * scale.day())).h(px(24.0)).px(px(16.0)).overflow_hidden().child(
            view().sticky().left(px(16.0)).self_start().child(
                text(name).text_size(px(14.0)).number_of_lines(1).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().foreground),
            ),
        )
    });
    let days = each(cells, |c| *c, move |cell, _| {
        let (scale, (from, days)) = cell.get_untracked();
        let now = today() >= from && today() < from + Duration::days(days);
        let name = match scale {
            Scale::Day => from.day().to_string(),
            Scale::Week => format!("{}–{}", from.day(), (from + Duration::days(days - 1)).day()),
            Scale::Month => from.format("%B").to_string(),
        };
        let within = move || {
            line.over.get().is_some_and(|s| s.from < from + Duration::days(days) && s.to >= from)
        };
        let round = view().h(px(24.0)).min_w(px(24.0)).px(px(4.0)).items_center().justify_center().rounded(px(12.0));
        let round = if now { round.bg(|| theme().destructive) } else { round };
        view()
            .w(px(days as f32 * scale.day()))
            .h(px(40.0))
            .items_center()
            .justify_center()
            .child(
                view().absolute().left(px(0.0)).right(px(0.0)).top(px(8.0)).h(px(24.0)).bg(move || {
                    if within() { theme().accent } else { theme().accent.opacity(0.0) }
                }),
            )
            .child(round.child(text(name).text_size(px(12.0)).number_of_lines(1).text_color(move || match (now, within()) {
                (true, _) => theme().primary_foreground,
                (false, true) => theme().foreground,
                (false, false) => theme().muted_foreground,
            })))
    });
    view()
        .border_b_1()
        .border_color(|| theme().border.opacity(0.6))
        .child(view().flex_row().child(tops))
        .child(view().flex_row().child(days))
}

/// The columns behind the bars, and today's line.
fn columns(line: Line) -> impl IntoElement {
    let cells = move || scaled(line, Scale::cells);
    view()
        .absolute()
        .inset_0()
        .flex_row()
        .pointer_events(PointerEvents::None)
        .child(each(cells, |c| *c, move |cell, _| {
            let (scale, (from, days)) = cell.get_untracked();
            let weekend = scale == Scale::Day && from.weekday().num_days_from_monday() > 4;
            let first = from.day() == 1;
            view()
                .w(px(days as f32 * scale.day()))
                .h_full()
                .border_l_1()
                .border_color(move || if first { theme().border } else { theme().border.opacity(0.35) })
                .bg(move || if weekend { theme().muted } else { theme().muted.opacity(0.0) })
        }))
        .child(when(
            move || {
                let (from, to) = line.window.get();
                (from..to).contains(&today())
            },
            move || {
                view()
                    .absolute()
                    .top(px(0.0))
                    .bottom(px(0.0))
                    .w(px(1.0))
                    .left(move || px(line.x(today()) + line.scale.get().day() / 2.0))
                    .bg(|| theme().destructive)
            },
        ))
}

fn body(line: Line, dated: Memo<Vec<String>>, slid: AnimatedValue) -> impl IntoElement {
    let Cards { shown, .. } = line.with;
    // Where in the days the bar was taken; it is let go of when another press begins.
    let held: Rc<Cell<Option<f32>>> = Rc::default();
    let (taken, fresh) = (held.clone(), held);
    let drop_bar = move |e: &DragEvent| {
        let moved = line.moving.get_untracked();
        line.moving.set(None);
        line.over.set(None);
        let (Some(pulled), Some(moved)) = (e.value.downcast_ref::<Pulled>(), moved) else { return };
        let row = shown.with_untracked(|h| h.0.loaded.rows.iter().find(|r| r.id == pulled.record).cloned());
        let Some(row) = row.filter(|_| moved.by != 0) else { return };
        let keys = line.keys.get_untracked();
        if let Some(span) = keys.span(&row) {
            write(line.with, row.id.clone(), keys.values(&row, moved.part, span.dragged(moved.part, moved.by)), || {});
        }
    };
    view()
        .flex_1()
        .min_h(px(0.0))
        .can_drop(move |v: &DragValue| {
            // It is asked as a drag begins: the menu of the finger's rest before it goes.
            line.with.menu.close();
            v.downcast_ref::<Pulled>().is_some()
        })
        .on_drag_over(move |e: &DragEvent| {
            let Some(pulled) = e.value.downcast_ref::<Pulled>() else { return };
            let x = e.position.x.0;
            let from = taken.get().unwrap_or(x);
            taken.set(Some(from));
            let by = ((x - from) / line.scale.get_untracked().day()).round() as i64;
            let moving = Some(Moving { record: pulled.record.clone(), part: pulled.part, by });
            if line.moving.with_untracked(|m| *m != moving) {
                line.moving.set(moving);
                let row = shown.with_untracked(|h| h.0.loaded.rows.iter().find(|r| r.id == pulled.record).cloned());
                line.over.set(row.and_then(|row| untracked(|| line.span(&row))));
            }
        })
        .on_drag_leave(move |_: &DragEvent| {
            line.moving.set(None);
            line.over.set(None);
        })
        .on_drop(drop_bar)
        .child(columns(line))
        .child(
            list(move || dated.with(Vec::len), move |at| {
                let id = computed(move || dated.with(|d| d.get(at.index()).cloned()));
                let (fresh, slid) = (fresh.clone(), slid.clone());
                dynamic(move || {
                    let id = id.get()?;
                    let (fresh, slid) = (fresh.clone(), slid.clone());
                    Some(untracked(|| row_of(id, line, fresh, slid)))
                })
            })
            .keys(move || dated.get())
            .estimated_item_size(px(tall().0))
            .content_padding_top(px(4.0))
            .content_padding_bottom(px(40.0))
            .flex_1(),
        )
}

/// A record's line: its bar, or while that is out of sight an arrow to it.
fn row_of(id: String, line: Line, fresh: Rc<Cell<Option<f32>>>, slid: AnimatedValue) -> impl IntoElement {
    let with = line.with;
    let of = id.clone();
    let row = computed(move || with.shown.with(|h| h.0.loaded.rows.iter().find(|r| r.id == of).cloned()));
    let span = computed(move || row.with(|r| r.as_ref().and_then(|r| line.span(r))));
    // Drawn no further than the days laid out.
    let ends = computed(move || {
        let (from, to) = line.window.get();
        let day = Duration::days(1);
        let span = span.get()?;
        let x = |at: NaiveDate| line.x(at.clamp(from - day, to + day));
        Some((x(span.from), x(span.to + day)))
    });
    let away = computed(move || {
        let ((left, right), off) = (ends.get()?, line.off.get());
        if right <= off { Some(false) } else { (left >= off + line.wide.get() && line.wide.get() > 0.0).then_some(true) }
    });
    let bar = dynamic(move || {
        let row = row.get()?;
        Some(untracked(|| bar(&row, line, ends, fresh.clone())))
    });
    view().relative().w_full().h(px(tall().0)).child(bar).child(
        view()
            .absolute()
            .top(px(0.0))
            .left(px(0.0))
            .w(move || px(line.wide.get()))
            .h(px(tall().1))
            .pointer_events(PointerEvents::BoxNone)
            .bind_translate_x(&slid)
            .child(dynamic(move || {
                let right = away.get()?;
                let name = row.with(|r| r.as_ref().map(row_name))?;
                Some(untracked(|| arrow_to(name, right, move || {
                    if let Some(span) = span.get_untracked() {
                        line.show(span.from, true);
                    }
                })))
            })),
    )
}

fn arrow_to(name: String, right: bool, go: impl Fn() + 'static) -> impl IntoElement {
    let label = SharedString::from(format!("Go to {name}"));
    let place = view()
        .group()
        .absolute()
        .top(px(0.0))
        .h_full()
        .min_w(px(if touch() { 40.0 } else { 24.0 }))
        .items_center()
        .gap(px(4.0))
        .role(AccessibilityRole::Button)
        .label(label)
        .cursor_pointer()
        .on_press(go);
    let place = if right { place.right(px(8.0)).flex_row_reverse() } else { place.left(px(8.0)).flex_row() };
    place
        .child(
            view().size(px(16.0)).items_center().justify_center().rounded(px(4.0)).bg(|| theme().accent).child(sign(
                if right { Sign::Right } else { Sign::Left },
                14.0,
                || theme().foreground,
            )),
        )
        .child(
            text(name)
                .max_w(px(120.0))
                .number_of_lines(1)
                .text_size(px(12.0))
                .font_weight(FontWeight::MEDIUM)
                .opacity(if touch() { 1.0 } else { 0.0 })
                .group_hover(|s| s.opacity(1.0))
                .text_color(|| theme().muted_foreground),
        )
}

fn bar(row: &QueryRow, line: Line, ends: Memo<Option<(f32, f32)>>, fresh: Rc<Cell<Option<f32>>>) -> impl IntoElement + use<> {
    let with = line.with;
    let locked = is_locked_tool(&row.fields);
    let icon = !with.view.with(|v| v.hide_icon);
    let id = row.id.clone();
    let of = row.clone();
    let called = row_name(row);
    // On a phone what takes an end reaches past the bar, which can be a day wide.
    let grip = |part: Part| {
        let (wide, out) = if touch() { (40.0, -30.0) } else { (12.0, 0.0) };
        let grip = view().absolute().top(px(0.0)).bottom(px(0.0)).w(px(wide)).cursor(Cursor::EwResize);
        let grip = if part == Part::Start { grip.left(px(out)) } else { grip.right(px(out)) };
        let end = if part == Part::Start { "start" } else { "end" };
        grip.label(format!("{called}, {end}")).drag_value(DragValue::new(Pulled { record: id.clone(), part }))
    };
    let hidden = computed(move || {
        let (left, right) = ends.get().unwrap_or_default();
        (line.off.get() - left).clamp(0.0, (right - left - 48.0).max(0.0))
    });
    let sets = move |part: Part| !locked && line.keys.with(|k| k.sets(part));
    let el = view()
        .absolute()
        .top(px(0.0))
        .left(move || px(ends.get().map_or(0.0, |e| e.0)))
        .w(move || px(ends.get().map_or(0.0, |e| e.1 - e.0)))
        .h(px(tall().1))
        .rounded(px(6.0))
        .bg(|| theme().background)
        .border_1()
        .border_color(|| theme().border)
        .shadow_sm()
        .hover(|s| s.border_color(|| theme().muted_foreground.opacity(0.6)))
        .on_press_down(move |_: &PressEvent| fresh.set(None))
        .on_mouse_enter(move |_: &MouseEvent| line.over.set(untracked(|| line.span(&of))))
        .on_mouse_leave(move |_: &MouseEvent| line.over.set(None));
    let name = row_name(row);
    let el = record(el, &row.id, with).tooltip(crate::tips::says({
        let name = name.clone();
        move || name.clone()
    }));
    let el = if sets(Part::Whole) { el.drag_value(DragValue::new(Pulled { record: row.id.clone(), part: Part::Whole })) } else { el };
    let wide = computed(move || ends.get().map_or(0.0, |(left, right)| right - left));
    let signed = computed(move || wide.get() >= SIGNED);
    // Past what a finger takes an end by.
    let reach = if touch() && !signed.get_untracked() { 30.0 } else { 0.0 };
    let place = computed(move || beside(ends.get()?, (line.off.get(), line.wide.get()), reach));
    let row = Rc::new(row.clone());
    let sign_of = {
        let row = row.clone();
        move |here: bool| {
            let row = row.clone();
            when(move || icon && signed.get() == here, move || lead(&row, 18.0, with))
        }
    };
    let words = move || {
        text(name.clone())
            .text_size(px(14.0))
            .number_of_lines(1)
            .font_weight(FontWeight::MEDIUM)
            .flex_shrink(1.0)
            .min_w(px(0.0))
            .text_color(|| theme().foreground)
    };
    let found = crate::find::wash(roostr_core::page_find::cell(&row.id, "name"));
    let named = words.clone();
    let within = view().absolute().inset_0().overflow_hidden().px(px(8.0)).justify_center().child(
        view()
            // While its start is out of sight its name stays in it.
            .translate_x(move || px(hidden.get()))
            .self_start()
            .max_w(relative(1.0))
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .bg(found.clone())
            .child(sign_of(true))
            .child(when(move || wide.get() >= NAMED, named)),
    );
    let past = dynamic(move || {
        let before = place.get()?.0;
        let room = move || px(place.get().map_or(0.0, |p| p.1));
        let said = view().max_w(relative(1.0)).flex_row().items_center().gap(px(6.0)).bg(found.clone()).child(sign_of(false)).child(words());
        let out = view().absolute().top(px(0.0)).bottom(px(0.0)).w(room).px(px(8.0)).justify_center();
        Some(match before {
            true => out.right(relative(1.0)).mr(px(reach)).child(said.self_end()),
            false => out.left(relative(1.0)).ml(px(reach)).child(said.self_start()),
        })
    });
    el.child(within)
        .child(past)
        .child(sets(Part::Start).then(|| grip(Part::Start)))
        .child(sets(Part::End).then(|| grip(Part::End)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::Fields;

    fn day(m: u32, d: u32) -> NaiveDate {
        NaiveDate::from_ymd_opt(2026, m, d).unwrap()
    }

    fn at(m: u32, d: u32) -> i64 {
        noon(day(m, d)).unwrap()
    }

    #[test]
    fn neither_end_of_a_bar_passes_the_other() {
        let bar = Span::of(at(12, 3), at(12, 6)).unwrap();
        assert_eq!(bar.dragged(Part::Whole, -4), Span { from: day(11, 29), to: day(12, 2) });
        assert_eq!(bar.dragged(Part::Start, 9), Span { from: day(12, 6), to: day(12, 6) });
        assert_eq!(bar.dragged(Part::End, -9), Span { from: day(12, 3), to: day(12, 3) });
        // One date is a day, and so is an end before the start.
        assert_eq!(Span::of(0, at(12, 6)), Span::of(at(12, 6), 0));
        assert_eq!(Span::of(at(12, 6), at(12, 1)), Span::of(at(12, 6), 0));
        assert_eq!(Span::of(0, 0), None);
    }

    /// Only the dates that changed are written, and none is made up.
    #[test]
    fn a_drag_writes_the_dates_it_moved() {
        let keys = Keys { start: "from".into(), end: "due".into(), sets_start: true, sets_end: true };
        let row = |dates: &[(&str, i64)]| QueryRow {
            fields: Fields::from_iter(dates.iter().map(|(k, ms)| ((*k).to_owned(), Value::int(*ms)))),
            ..QueryRow::default()
        };
        let drag = |row: &QueryRow, part, by| keys.values(row, part, keys.span(row).unwrap().dragged(part, by));
        let wrote = |values: &[(&str, i64)]| values.iter().map(|(k, ms)| ((*k).to_owned(), Some(Value::int(*ms)))).collect::<Vec<_>>();
        let both = row(&[("from", at(12, 3)), ("due", at(12, 6))]);
        assert_eq!(drag(&both, Part::Whole, 2), wrote(&[("from", at(12, 5)), ("due", at(12, 8))]));
        assert_eq!(drag(&both, Part::Start, -1), wrote(&[("from", at(12, 2))]));
        assert_eq!(drag(&both, Part::End, 1), wrote(&[("due", at(12, 7))]));
        let start = row(&[("from", at(12, 3))]);
        assert_eq!(drag(&start, Part::Whole, 1), wrote(&[("from", at(12, 4))]));
        assert_eq!(drag(&start, Part::End, 2), wrote(&[("due", at(12, 5))]));
        let end = row(&[("due", at(12, 6))]);
        assert_eq!(drag(&end, Part::Whole, 1), wrote(&[("due", at(12, 7))]));
    }

    /// A name shows whole or cut, never past what shows.
    #[test]
    fn a_name_without_room_in_its_bar_is_beside_it() {
        let phone = (1000.0, 390.0);
        assert_eq!(beside((1100.0, 1210.0), phone, 0.0), None, "it is in the bar");
        assert_eq!(beside((1100.0, 1140.0), phone, 0.0), Some((false, 180.0)));
        // Near the right edge it goes before the bar.
        assert_eq!(beside((1340.0, 1380.0), phone, 0.0), Some((true, 180.0)));
        assert_eq!(beside((1380.0, 1420.0), phone, 30.0), Some((true, 180.0)));
        // Narrower than a name on both sides: the wider one.
        assert_eq!(beside((1080.0, 1120.0), (1000.0, 250.0), 0.0), Some((false, 130.0)));
        // An arrow stands for what is out of sight.
        assert_eq!(beside((900.0, 1000.0), phone, 0.0), None);
        assert_eq!(beside((1390.0, 1430.0), phone, 0.0), None);
    }

    #[test]
    fn the_columns_cover_the_days_laid_out() {
        for scale in Scale::ALL {
            let window = scale.window(day(12, 23));
            let days = (window.1 - window.0).num_days();
            for cells in [scale.cells(window), scale.heads(window)] {
                assert_eq!(cells.iter().map(|c| c.1).sum::<i64>(), days, "{scale:?}");
            }
            assert!((window.0..window.1).contains(&day(12, 23)));
        }
    }
}
