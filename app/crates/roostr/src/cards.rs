//! A view's records as cards, and a gallery of them; `board` and `calendar` place them otherwise.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{AuxClickButton, AuxClickEvent, ContextMenuEvent, ObjectPosition, PositionAxis, PressEvent, ResizeMode};
use roostr_core::types::{QueryRow, field_str};
use roostr_core::{cover, page_find};
use roostr_views::query::{DataViewKind, link_ids, row_icon, row_name};
use roostr_views::view::{CardSize, Cover, View as Shape};

use crate::cells::{Editing, On, fact};
use crate::files::{no_picture, picture};
use crate::live::{computed, peek};
use crate::rows::Menu;
use crate::shell::{is_phone, margin, touch, words};
use crate::signs::{Sign, sign};
use crate::motion::{Met, Moves, risen};
use crate::table::{Entry, Held, Shown, mark_of, open_tab, tick_of};

/// What a view's records are drawn from, whatever the layout, and what a press on one does.
#[derive(Clone, Copy)]
pub(crate) struct Cards {
    /// The view that is open.
    pub view: Memo<Shape>,
    pub shown: Signal<Shown>,
    pub menu: Menu,
    /// The property being changed: whoever shows the view draws its box.
    pub editing: Signal<Option<Editing>>,
    pub entry: Entry,
    pub trouble: Signal<String>,
    /// What the records are searched for.
    pub search: Signal<String>,
    /// The records that just came.
    pub met: Stored<Met>,
}

impl Cards {
    /// `row`, the record `id`: it rises into place when it just came.
    pub(crate) fn coming(&self, id: &str, row: View) -> View {
        match self.met.with(|m| m.since(id, false, false, roostr_views::config::now_ms())) {
            Some(since) => risen(row, since),
            None => row,
        }
    }
}

/// `el` as a record: a press opens it or, with Command or Shift, picks it; the middle button opens
/// it in a tab of its own.
pub(crate) fn record(el: View, id: &str, with: Cards) -> View {
    let Cards { menu, shown, .. } = with;
    let (here, tab, of, me) = (id.to_owned(), id.to_owned(), id.to_owned(), id.to_owned());
    menu.rested(el, id)
        .cursor_pointer()
        .on_press(move |e: &PressEvent| menu.picked.press(&here, e.modifiers, shown))
        .on_aux_click(move |e: &AuxClickEvent| {
            if e.button == AuxClickButton::Middle {
                open_tab(tab.clone());
            }
        })
        .on_context_menu(move |e: &ContextMenuEvent| menu.open(&of, e.page_position))
        .child(when(move || menu.picked.has(&me), || {
            view().absolute().inset_0().rounded(px(8.0)).pointer_events(PointerEvents::None).bg(|| theme().primary.opacity(0.14))
        }))
}

pub(crate) fn card() -> View {
    view()
        .rounded(px(8.0))
        .bg(|| theme().background)
        .border_1()
        .border_color(|| theme().border.opacity(0.7))
        .hover(|s| s.border_color(|| theme().muted_foreground.opacity(0.6)))
        .yields()
}

/// A record's icon, or its tick for what is done or not.
pub(crate) fn lead(row: &QueryRow, size: f32, with: Cards) -> AnyElement {
    lead_on(row, size, with, signal(is_done(row)))
}

pub(crate) fn is_done(row: &QueryRow) -> bool {
    row.fields.get("done").and_then(|v| v.bool_value) == Some(true)
}

/// [`lead`], `done` following its tick.
pub(crate) fn lead_on(row: &QueryRow, size: f32, with: Cards, done: Signal<bool>) -> AnyElement {
    if peek(|s| s.store.layout_of(&row.type_key)) == "task" {
        let label = format!("{} is done", row_name(row));
        return tick_of(row, "done", done, label, true, size.min(20.0), with.menu.picked, with.shown).into_element();
    }
    mark_of(&peek(|s| row_icon(s, row)), size)
}

pub(crate) fn title(row: &QueryRow, lines: u32, icon: bool, with: Cards) -> View {
    view()
        .bg(crate::find::wash(page_find::cell(&row.id, "name")))
        .max_w(relative(1.0))
        .flex_row()
        .items_start()
        .gap(px(6.0))
        .child(icon.then(|| view().h(px(20.0)).justify_center().child(lead(row, 18.0, with))))
        .child(
            text(row_name(row))
                .text_size(px(14.0))
                .line_height(px(20.0))
                .font_weight(FontWeight::MEDIUM)
                .text_color(|| theme().foreground)
                .number_of_lines(lines)
                .flex_shrink(1.0)
                .min_w(px(0.0)),
        )
}

pub(crate) fn quiet(line: String) -> Text {
    text(line).text_size(|| words(12.0)).text_color(|| theme().muted_foreground)
}

/// The File a card's picture is, and whether it is known to be one.
fn cover_of(row: &QueryRow, from: &Cover) -> Option<(String, bool)> {
    match from {
        Cover::None => None,
        // A picture's own card shows it.
        Cover::Object if row.type_key == "file" => {
            field_str(&row.fields, "file_mime").starts_with("image/").then(|| (row.id.clone(), true))
        }
        Cover::Object => cover::cover_file(&row.fields).map(|id| (id, true)),
        Cover::Property(key) => Some((link_ids(row.fields.get(key)?).into_iter().next()?, false)),
    }
}

/// The properties a card's picture is read from.
pub(crate) fn cover_keys(from: &Cover) -> Vec<String> {
    match from {
        Cover::None => Vec::new(),
        Cover::Object => [cover::COVER, cover::COVER_Y, "file_mime"].map(str::to_owned).to_vec(),
        Cover::Property(key) => vec![key.clone()],
    }
}

fn banner(file: String, sure: bool, y: f32, shape: &Shape) -> impl IntoElement {
    let (fit, small) = (shape.cover_fit, shape.card_size == CardSize::Small);
    let none = no_picture(&file);
    when(move || sure || !none(), move || {
        let data = picture(&file);
        let band = view().w_full().overflow_hidden().rounded_t(px(7.0)).bg(|| theme().muted);
        let band = match is_phone() {
            true => band.h(px(if small { 112.0 } else { 188.0 })),
            false => band.aspect_ratio(16.0 / 9.0),
        };
        band.child(dynamic(move || {
            let shown = image(data()?).size_full();
            Some(match fit {
                true => shown.object_fit(ResizeMode::Contain),
                false => shown.object_fit(ResizeMode::Cover).object_position(ObjectPosition::new(PositionAxis::CENTER, PositionAxis::start(relative(y)))),
            })
        }))
    })
}

/// What a card says of a record: its picture, its name and the properties the view shows.
pub(crate) fn face(row: &QueryRow, held: &Held, shape: &Shape, with: Cards) -> impl IntoElement + use<> {
    let picture = cover_of(row, &shape.cover).map(|(file, sure)| banner(file, sure, cover::cover_y(&row.fields), shape));
    let top = if picture.is_some() { 12.0 } else { 16.0 };
    let facts: Vec<AnyElement> = shape.shown().filter_map(|c| fact(held, row, &c.key, On::Card, with)).collect();
    view().child(picture).child(
        view()
            .items_start()
            .px(px(16.0))
            .pt(px(top))
            .pb(px(16.0))
            .gap(px(1.0))
            .child(title(row, 2, !shape.hide_icon, with))
            .child((!facts.is_empty()).then(|| view().h(px(3.0))))
            .children(facts),
    )
}

/// The room between cards.
const GAP: f32 = 16.0;

/// The least a card is wide.
fn least(size: CardSize) -> f32 {
    match size {
        CardSize::Small => 224.0,
        CardSize::Medium => 360.0,
        CardSize::Large => 480.0,
    }
}

/// Cards in lines as wide as the page allows; `more` gets the next ones.
pub(crate) fn gallery(id: Rc<str>, kind: DataViewKind, with: Cards, more: Rc<dyn Fn()>) -> impl IntoElement {
    let Cards { shown, menu, view: shape, entry, .. } = with;
    let width = signal(px(800.0));
    let across = computed(move || {
        let size = shape.with(|v| v.card_size);
        if is_phone() {
            return if size == CardSize::Small { 2 } else { 1 };
        }
        ((width.get().0 - 2.0 * margin().0 - GAP) / least(size)).floor().max(1.0) as usize
    });
    let count = move || shown.with(|h| if h.0.asked { h.0.loaded.rows.len() + 1 } else { 0 });
    let relations = computed(move || shown.with(|h| h.0.relations.clone()));
    view()
        .flex_grow(1.0)
        .on_layout(move |e: &Bounds<Points>| width.set(e.size.width))
        .child(
            list(move || count().div_ceil(across.get()), move |at| {
                // Drawn again only when its own records change: a login's repair open on one stays.
                let held = computed(move || {
                    let n = across.get();
                    shown.with(|h| {
                        let rows = h.0.loaded.rows.iter().skip(at.index() * n).take(n);
                        let rows = rows.map(|r| (r.clone(), h.0.loaded.serving.get(&r.id).cloned())).collect::<Vec<_>>();
                        // The card that adds one comes after the last.
                        (rows, h.0.loaded.rows.len())
                    })
                });
                dynamic(move || {
                    let count = held.with(|h| h.1);
                    relations.with(|_| ());
                    let (n, shape) = (across.get(), shape.get());
                    let first = at.index() * n;
                    untracked(|| {
                        shown.with(|h| {
                            let place = || view().flex_1().min_w(px(0.0));
                            let one = |i: usize| match h.0.loaded.rows.get(i) {
                                Some(row) => place()
                                    .child(record(card().flex_1().min_h(px(72.0)), &row.id, with).child(face(row, &h.0, &shape, with)))
                                    .into_element(),
                                None if i == count => place().child(add(entry)).into_element(),
                                // As wide as a card with nothing in it.
                                None => place().into_element(),
                            };
                            let line: Vec<AnyElement> = (first..first + n).map(one).collect();
                            Some(view().flex_row().items_stretch().gap(px(GAP)).px(margin).pb(px(GAP)).child(line))
                        })
                    })
                })
            })
            .estimated_item_size(px(180.0))
            .viewport(ListViewport::Parent)
            .on_load_more(move || more()),
        )
        .child(menu.shown(id, kind == DataViewKind::Collection))
}

/// The card that makes a new object.
fn add(entry: Entry) -> impl IntoElement {
    card()
        .flex_1()
        .min_h(px(72.0))
        .items_center()
        .justify_center()
        .role(nsh_core::AccessibilityRole::Button)
        .label("New object")
        .cursor_pointer()
        .on_press(move || entry.begin())
        .child(sign(Sign::Plus, if touch() { 24.0 } else { 20.0 }, || theme().muted_foreground))
}
