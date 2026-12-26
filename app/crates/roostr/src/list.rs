//! A view's records as a list: a line each, or two with what describes them.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{MouseEvent, TouchEvent};
use roostr_core::page_find;
use roostr_core::types::QueryRow;
use roostr_views::query::{DataViewKind, row_name};
use roostr_views::view::{ListSize, View as Shape};

use crate::band::{Band, Places};
use crate::cards::{Cards, is_done, lead_on, quiet, record};
use crate::cells::{On, fact, line_of};
use crate::live::{computed, peek};
use crate::rows::pick_box;
use crate::shell::{is_phone, margin};
use crate::table::{Held, steps};

/// How tall a line is, in a compact list and in a regular one.
fn tall(size: ListSize) -> f32 {
    match size {
        ListSize::Compact if is_phone() => 48.0,
        ListSize::Compact => 42.0,
        ListSize::Regular => 64.0,
    }
}

/// Where a list's words start, under the left of the page's own.
const INSET: f32 = 4.0;

pub(crate) fn list_view(id: Rc<str>, kind: DataViewKind, with: Cards, more: Rc<dyn Fn()>) -> impl IntoElement {
    let Cards { view: shape, shown, menu, entry, .. } = with;
    let fixed = crate::views_bar::fixed(&id);
    let places = Places::default();
    let band = Band::new(places.clone(), menu.picked, shown, 0.0);
    let relations = computed(move || shown.with(|h| h.0.relations.clone()));
    let size = computed(move || shape.with(|v| v.list_size));
    // The row the arrow keys are on.
    let (on, over) = (signal(None::<usize>), signal(false));
    effect(move || {
        if over.get() {
            steps(with, on);
        }
    });
    let row = move |at: Position| {
        let row = computed(move || {
            shown.with(|h| h.0.loaded.rows.get(at.index()).map(|r| (r.clone(), h.0.loaded.serving.get(&r.id).cloned())))
        });
        let places = places.clone();
        dynamic(move || {
            relations.with(|_| ());
            let (row, shape, index) = (row.get()?.0, shape.get(), at.index());
            // Its room hangs on the window's.
            let phone = is_phone();
            Some(untracked(|| {
                shown.with(|h| {
                    let line = one(&h.0, &row, &shape, phone, with, move || on.get() == Some(index)).element_ref(&places.mark(index));
                    with.coming(&row.id, line)
                })
            }))
        })
    };
    let add = move || view().mt(px(2.0)).px(|| px(margin().0 + INSET)).child(dynamic(move || Some(entry.line(tall(size.get()).min(48.0)))));
    let follow = band.clone();
    let body = view()
        .flex_grow(1.0)
        .element_ref(&band.over)
        .on_touch(move |e: &TouchEvent| follow.follow(e))
        .on_mouse_enter(move |_: &MouseEvent| over.set(true))
        .on_mouse_leave(move |_: &MouseEvent| {
            over.set(false);
            on.set(None);
        })
        .child(
            list(move || shown.with(|h| h.0.loaded.rows.len()), row)
                .element_ref(&entry.rows)
                .key_at(move |at| shown.with(|h| h.0.loaded.rows.get(at).map(|r| r.id.clone())))
                .estimated_item_size(px(untracked(|| tall(size.get()))))
                .header(view().h(px(8.0)))
                .footer(when(move || !fixed.get() && shown.with(|h| h.0.asked), add))
                .viewport(ListViewport::Parent)
                .on_load_more(move || more()),
        )
        .child(band.shown());
    view().flex_grow(1.0).child(body).child(menu.shown(id, kind == DataViewKind::Collection))
}

/// A record's line: its name at the left and what the view shows of it at the right. A regular
/// one has its icon before both lines, and what describes it under its name; a phone, with no
/// room beside a name, has the rest under it.
fn one(held: &Held, row: &QueryRow, shape: &Shape, phone: bool, with: Cards, on: impl Fn() -> bool + 'static) -> View {
    let regular = shape.list_size == ListSize::Regular;
    let icon = !shape.hide_icon;
    // Grey as soon as it is ticked, not once that is saved.
    let done = signal(is_done(row));
    let name = text(row_name(row))
        .text_size(px(if phone { 15.0 } else { 14.0 }))
        .line_height(px(24.0))
        .font_weight(FontWeight::MEDIUM)
        .number_of_lines(1)
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .transition_colors()
        .duration(250.0)
        .text_color(move || if done.get() { theme().muted_foreground } else { theme().foreground });
    let left = view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .flex_grow(1.0)
        .flex_shrink(1.0)
        .min_w(relative(0.4))
        .bg(crate::find::wash(page_find::cell(&row.id, "name")))
        .child((icon && !regular).then(|| lead_on(row, 20.0, with, done)))
        .child(name);
    // In a regular list the description has its own line.
    let keys = shape.shown().map(|c| c.key.as_str()).filter(|k| !regular || *k != "description");
    let facts: Vec<AnyElement> = keys.filter_map(|k| fact(held, row, k, On::List, with)).collect();
    let says = regular.then(|| peek(|s| line_of(s, held, row, "description"))).filter(|d| !d.is_empty());
    let says = says.map(|d| quiet(d).line_height(px(20.0)).number_of_lines(1));
    let facts = (!facts.is_empty()).then(|| {
        let line = view().flex_row().items_center().gap(px(if phone { 10.0 } else { 6.0 }));
        match phone {
            true => line.flex_wrap().pb(px(4.0)),
            false => line.flex_shrink(1.0).overflow_hidden(),
        }
        .children(facts)
    });
    let lines = view().flex_1().min_w(px(0.0)).justify_center();
    let lines = if phone {
        lines.child(left).child(says).child(facts)
    } else {
        lines.child(view().flex_row().items_center().justify_between().gap(px(12.0)).child(left).child(facts)).child(says)
    };
    // A regular list's icon is big, on a square of its own; a tick needs none.
    let big = (icon && regular).then(|| {
        let task = peek(|s| s.store.layout_of(&row.type_key)) == "task";
        let square = view().size(px(32.0)).flex_shrink(0.0).items_center().justify_center().rounded(px(6.0));
        square.bg(move || theme().muted.opacity(if task { 0.0 } else { 1.0 })).child(lead_on(row, 20.0, with, done))
    });
    let line = record(view().flex_row().items_center(), &row.id, with)
        .gap(px(12.0))
        .min_h(px(tall(shape.list_size)))
        .px(px(INSET))
        .py(px(if phone { 6.0 } else { 2.0 }))
        .rounded(px(8.0))
        .bg(move || theme().accent.opacity(if on() { 1.0 } else { 0.0 }))
        .hover(|s| s.bg(|| theme().muted))
        .child(big)
        .child(lines);
    let picked = with.menu.picked;
    let (of, named) = (row.id.clone(), row_name(row));
    let boxed = move || pick_box(of.clone(), named.clone(), picked, with.shown);
    if phone {
        let boxed = when(move || picked.any(), move || view().w(px(40.0)).h(px(44.0)).child(boxed()));
        return view().px(px(margin().0 - INSET)).flex_row().items_center().child(boxed).child(line.flex_1().min_w(px(0.0)));
    }
    view().group().px(|| px(margin().0 - INSET)).child(line).child(
        view().absolute().top_0().bottom_0().w(px(28.0)).left(|| px(margin().0 - INSET - 28.0)).child(boxed()),
    )
}
