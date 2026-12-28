//! A view's sorts, as Anytype has them: one chip before the filters', and a menu to add them, to
//! put them in order and to turn them round.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_views::config::{SortRule, label_of};
use roostr_views::view::Change;

use crate::motion::button;
use crate::controls::prop;
use crate::filters::{Of, choice, divider, does, finger, ink, line_button, tag, tinted, wide};
use crate::live::computed;
use crate::props::{menu_row, pick_line, picks, plain, popped, popped_at};
use crate::settings::hint;
use crate::shell::touch;
use crate::sidebar::{dropping, ghost};
use crate::signs::{Sign, sign};
use crate::table::mark;
use crate::views_bar;

/// A sort being moved: its place, in the view it is of.
#[derive(Clone)]
struct Carried(String, usize);

fn resort(of: &Of, f: impl FnOnce(&mut Vec<SortRule>) + 'static) {
    views_bar::change(&of.id, &of.view_id(), move |v| {
        let mut rules = v.sorts.clone();
        f(&mut rules);
        vec![Change::Sorts(rules)]
    });
}

/// Moves the sort at `from` before or after (`below`) the one at `to`.
fn moved(rules: &mut Vec<SortRule>, from: usize, to: usize, below: bool) {
    if from < rules.len() && to < rules.len() {
        let rule = rules.remove(from);
        // Taken out first, what was after it moves up one.
        let to = to + usize::from(below);
        rules.insert(to - usize::from(from < to), rule);
    }
}

/// The sorts' button, drawn by `look`, which is told whether there are any.
pub(crate) fn control<E: IntoElement>(id: Rc<str>, look: impl Fn(Memo<bool>) -> E + 'static) -> impl IntoElement {
    let of = Of::new(id);
    let view = of.view;
    let some = computed(move || view.with(|v| !v.sorts.is_empty()));
    let add = of.clone();
    line_button(of, "Sorts", some, move || look(some), move |open| {
        let of = add.clone();
        adding(add.clone(), open, move || of.show_line(true))
    })
}

/// Picks the property of a new sort; `done` once it is.
fn adding(of: Of, open: Signal<bool>, done: impl Fn() + 'static) -> impl IntoElement {
    let choices = of.clone();
    view().w(|| wide(256.0)).child(picks(move |q| sortable(&choices, q), move |p| {
        open.set(false);
        resort(&of, move |rules| {
            rules.retain(|r| r.key != p.id);
            rules.push(SortRule { key: p.id, desc: false, empty_start: false });
        });
        done();
    }, None))
}

/// What can be sorted by: not where a record runs, nor its repeat, which have no order.
fn sortable(of: &Of, q: &str) -> Vec<crate::props::Pick> {
    of.props(q, true).into_iter().filter(|p| p.id != "repeat").collect()
}

/// An arrow up for the least first, down for the most.
fn arrow(desc: impl Fn() -> bool + 'static, color: impl Fn() -> AdaptiveColor + Copy + 'static) -> impl IntoElement {
    dynamic(move || Some(sign(if desc() { Sign::Descending } else { Sign::Ascending }, 20.0, color)))
}

/// The chip of all the view's sorts.
pub(crate) fn chip(of: Of) -> impl IntoElement {
    let (view_of, relations, fixed) = (of.view, of.relations, of.fixed);
    let name = move || {
        SharedString::from(view_of.with(|v| match v.sorts.as_slice() {
            [one] => relations.with(|r| label_of(r, &one.key)),
            many => format!("{} sorts", many.len()),
        }))
    };
    let look = move || {
        let color = || ink(true);
        tinted(tag().pl(px(8.0)).pr(px(10.0)), || true)
            .child(arrow(move || view_of.with(|v| v.sorts.first().is_some_and(|r| r.desc)), color))
            .child(plain(name).number_of_lines(1).max_w(px(180.0)).font_weight(FontWeight::MEDIUM).text_color(color))
            .child(when(move || !fixed.get(), move || sign(Sign::Down, 12.0, color)))
    };
    dynamic(move || {
        if fixed.get() {
            return Some(finger(look()).into_element());
        }
        let id = of.id.clone();
        Some(popped(signal(false), finger(look()), move || view().w(|| wide(360.0)).child(menu(id.clone()))).into_element())
    })
}

/// The sorts, in order, and what adds one.
pub(crate) fn menu(id: Rc<str>) -> impl IntoElement {
    let of = Of::new(id);
    let (view_of, fixed) = (of.view, of.fixed);
    let count = computed(move || view_of.with(|v| v.sorts.len()));
    let (rows, adds) = (of.clone(), of);
    view()
        .child(when(move || count.get() == 0, || view().px(px(8.0)).py(px(8.0)).child(hint("No sorts applied to this View"))))
        .child(each(move || (0..count.get()).collect::<Vec<_>>(), |at| *at, move |at, _| row(rows.clone(), at.get_untracked(), count)))
        .child(when(move || !fixed.get(), move || {
            let (of, clear) = (adds.clone(), adds.clone());
            let open = signal(false);
            let sign = view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(pick_line)
                .px(px(8.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().accent))
                .child(sign(Sign::Plus, 18.0, || theme().muted_foreground))
                .child(plain("Add sort"));
            view().child(divider()).child(popped(open, sign, move || adding(of.clone(), open, || {}))).child(when(
                move || count.get() > 0,
                move || {
                    let of = clear.clone();
                    does(Sign::Bin, "Delete sort", move || resort(&of, Vec::clear))
                },
            ))
        }))
}

fn row(of: Of, at: usize, count: Memo<usize>) -> impl IntoElement {
    let (view_of, relations, fixed) = (of.view, of.relations, of.fixed);
    let rule = computed(move || view_of.with(|v| v.sorts.get(at).cloned()));
    let desc = move || rule.with(|r| r.as_ref().is_some_and(|r| r.desc));
    let first = move || rule.with(|r| r.as_ref().is_some_and(|r| r.empty_start));
    let shown = computed(move || relations.with(|r| rule.with(|x| x.as_ref().map(|x| prop(&x.key, r, false)))));
    let chip = |tight: f32| {
        view()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h(|| px(if touch() { 40.0 } else { 36.0 }))
            .px(px(tight))
            .rounded(px(8.0))
            .border_1()
            .border_color(|| theme().border)
            .hover(|s| s.bg(|| theme().muted))
    };
    let named = chip(12.0)
        .child(dynamic(move || Some(mark(&shown.get()?.icon))))
        .child(
            plain(move || SharedString::from(shown.with(|p| p.as_ref().map(|p| p.name.clone())).unwrap_or_default()))
                .number_of_lines(1)
                .flex_shrink(1.0),
        );
    let color = || theme().muted_foreground;
    let line = view().flex_row().items_center().gap(px(8.0)).h(px(48.0)).px(px(4.0));
    let line = if fixed.get_untracked() {
        line.child(named).child(arrow(desc, color))
    } else {
        let (naming, more) = (signal(false), signal(false));
        let (other, turn, change, gone) = (of.clone(), of.clone(), of.clone(), of.clone());
        let name = popped(naming, named, move || {
            let (choices, of) = (other.clone(), other.clone());
            view().w(|| wide(256.0)).child(picks(move |q| sortable(&choices, q), move |p| {
                naming.set(false);
                resort(&of, move |rules| if let Some(rule) = rules.get_mut(at) { rule.key = p.id });
            }, None))
        });
        let round = button()
            .accessibility_label(move || SharedString::from(if desc() { "Descending" } else { "Ascending" }))
            .on_press(move || resort(&turn, move |rules| if let Some(rule) = rules.get_mut(at) { rule.desc = !rule.desc }))
            .child(chip(8.0).child(arrow(desc, color)));
        let small = |name: &'static str| {
            view()
                .label(name)
                .size(|| px(if touch() { 40.0 } else { 28.0 }))
                .items_center()
                .justify_center()
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().muted))
        };
        let more = popped_at(more, Align::End, small("More for this sort").child(sign(Sign::More, 18.0, color)), move || {
            let empty = |start: bool| {
                let of = change.clone();
                move || {
                    more.set(false);
                    resort(&of, move |rules| if let Some(rule) = rules.get_mut(at) { rule.empty_start = start });
                }
            };
            let step = |to: usize, name: &'static str| {
                let of = change.clone();
                menu_row(move || {
                    more.set(false);
                    resort(&of, move |rules| moved(rules, at, to, to > at));
                })
                .child(plain(name))
            };
            view()
                .child(view().px(px(8.0)).py(px(4.0)).child(hint("Show empty values")))
                .child(choice("On top", first, empty(true)))
                .child(choice("On bottom", move || !first(), empty(false)))
                .child((count.get_untracked() > 1).then(divider))
                .child((at > 0).then(|| step(at - 1, "Move up")))
                .child((at + 1 < count.get_untracked()).then(|| step(at + 1, "Move down")))
        });
        let delete = button()
            .accessibility_label("Remove sort")
            .tooltip(crate::tips::tip("Remove sort"))
            .on_press(move || resort(&gone, move |rules| if at < rules.len() { drop(rules.remove(at)) }))
            .child(small("").child(sign(Sign::Bin, 18.0, color)));
        line.child(view().opacity(0.6).child(sign(Sign::Grip, 18.0, color)))
            .child(view().flex_1().flex_row().min_w(px(0.0)).gap(px(8.0)).items_center().child(name).child(round))
            .child(more)
            .child(delete)
    };
    if fixed.get_untracked() {
        return line;
    }
    let (view_id, whose) = (of.view_id(), of.view_id());
    let preview = shown.get_untracked().map(|p| (p.icon, p.name)).unwrap_or_default();
    let line = line.drag_value(DragValue::new(Carried(view_id, at))).drag_preview(ghost(preview.0, preview.1));
    dropping(line, move |c: &Carried| c.0 == whose && c.1 != at, move |c: Carried, below| {
        resort(&of, move |rules| moved(rules, c.1, at, below));
    })
}
