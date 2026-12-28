//! A view's records on a board: a column per value of the property it groups by.

use std::rc::Rc;

use nsh_base::{input, theme};
use nsh_core::prelude::*;
use nsh_core::AccessibilityRole;
use roostr_core::options::{self, TAG_COLORS};
use roostr_core::types::{Fields, RelationDef, Value, is_locked_tool};
use roostr_core::api;
use roostr_views::board::{self as model, CardOrder, Column, cards_for, moved, value_in};
use roostr_views::query::{DataViewKind, find_rel, link_name, scoped_relations};
use roostr_views::view::{Change, View as Shape};

use crate::cards::{Cards, card, face, quiet, record, title};
use crate::controls::make_with;
use crate::live::{act, computed, read};
use crate::motion::{button, Met, curtain, risen};
use crate::props::{menu_row, plain, popped};
use crate::rows::{finished, spot};
use crate::shell::{is_phone, listed, margin, touch, words};
use crate::sidebar::{ghost, landing};
use crate::signs::{Sign, sign};
use crate::table::{Held, Shown, hue, mark, pill, tick_box};
use crate::tips::tip;
use crate::views_bar;

/// The card a drag carries: its record and the column it left.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Carried {
    pub record: String,
    pub from: String,
}

/// The column a drag carries.
struct CarriedColumn(String);

/// A record just made on the board: until the view has it in its order it stays where it was made.
#[derive(Clone, PartialEq)]
struct Fresh {
    record: String,
    column: String,
    top: bool,
}

/// Shows what was just asked to be written on `record` at once; the store's answer takes over.
fn show(shown: Signal<Shown>, record: &str, values: &[(String, Option<Value>)]) {
    let now = shown.get_untracked().0;
    let mut loaded = now.loaded.clone();
    let Some(row) = loaded.rows.iter_mut().find(|r| r.id == record) else { return };
    for (key, value) in values {
        match value {
            Some(value) => drop(row.fields.insert(key.clone(), value.clone())),
            None => drop(row.fields.remove(key)),
        }
    }
    shown.set(Shown(Rc::new(Held { loaded, asked: now.asked, relations: now.relations.clone() })));
}

/// Writes `values` on `record` as one change (or takes away the one that is `None`), and shows them at once; `then` runs once they are
/// written. They go back to what they were when they couldn't be.
pub(crate) fn write(
    with: Cards,
    record: String,
    values: Vec<(String, Option<Value>)>,
    then: impl FnOnce() + 'static,
) {
    let Cards { shown, trouble, .. } = with;
    let Some(row) = shown.with_untracked(|h| h.0.loaded.rows.iter().find(|r| r.id == record).cloned()) else { return };
    let was: Vec<_> = values.iter().map(|(key, _)| (key.clone(), row.fields.get(key).cloned())).collect();
    show(shown, &record, &values);
    let saved = act(|s| match &values[..] {
        [(key, None)] => api::note::delete_field(&record, key, s),
        _ => {
            let set: Fields = values.iter().filter_map(|(key, value)| Some((key.clone(), value.clone()?))).collect();
            api::note::set_fields(&record, &set, s)
        }
    });
    let saved = finished(saved);
    Owner::detached().run(|| {
        spawn(async move {
            match saved.await {
                Ok(_) => {
                    trouble.try_set(String::new());
                    then();
                }
                Err(why) => {
                    if shown.try_get().is_some() {
                        show(shown, &record, &was);
                    }
                    trouble.try_set(why.to_string());
                }
            }
        })
    });
}

/// Makes a record in the view, holding `own` for where in it that is. `done` gets its id.
pub(crate) fn make_at(id: &str, kind: DataViewKind, own: Fields, trouble: Signal<String>, done: impl Fn(String) + 'static) {
    make_with(id, kind, String::new(), None, own, move |made| match made {
        Ok(record) => {
            trouble.set(String::new());
            record.into_iter().for_each(&done);
        }
        Err(why) => trouble.set(why.to_string()),
    });
}

/// What the parts of a board share.
#[derive(Clone)]
struct Board {
    id: Rc<str>,
    kind: DataViewKind,
    with: Cards,
    view: Memo<Shape>,
    rel: Memo<Option<RelationDef>>,
    /// Its columns in order, and whether each is hidden.
    columns: Memo<Vec<(Column, bool)>>,
    /// The orders just made by hand, until the view says the same.
    placed: Signal<Option<Vec<CardOrder>>>,
    fresh: Signal<Option<Fresh>>,
    /// The record being named on its card.
    naming: Signal<Option<String>>,
    /// Neither its columns nor what is in them can be changed.
    fixed: Memo<bool>,
}

impl Board {
    /// The cards of `column` as the view sorts them.
    fn sorted(&self, column: &Column) -> Vec<String> {
        let ids = |r: &RelationDef| {
            self.with.shown.with(|h| cards_for(&h.0.loaded.rows, r, column).iter().map(|r| r.id.clone()).collect())
        };
        self.rel.with(|r| r.as_ref().map(ids).unwrap_or_default())
    }

    fn orders(&self) -> Vec<CardOrder> {
        self.placed.get().unwrap_or_else(|| self.view.with(|v| v.card_order.clone()))
    }

    /// The cards of `column` as they stand.
    fn cards(&self, column: &Column) -> Vec<String> {
        let orders = self.orders();
        let mut ids = model::by_hand(self.sorted(column), &orders, &column.id);
        let placed = |id: &String| orders.iter().any(|o| o.group == column.id && o.ids.contains(id));
        let fresh = self.fresh.get().filter(|f| f.column == column.id && !placed(&f.record));
        if let Some(fresh) = fresh
            && let Some(at) = ids.iter().position(|id| *id == fresh.record)
        {
            let id = ids.remove(at);
            ids.insert(if fresh.top { 0 } else { ids.len() }, id);
        }
        ids
    }

    /// Shows `card` before `before` in `column` (`None`: under its last card); what it gives
    /// writes that.
    fn place(&self, column: &Column, card: &str, before: Option<&str>) -> impl FnOnce() + use<> {
        let shown = untracked(|| self.sorted(column));
        let whole = self.with.search.with_untracked(String::is_empty)
            && self.with.shown.with_untracked(|h| h.0.loaded.rows.len() >= h.0.loaded.total);
        let put = {
            let (column, card, before) = (column.id.clone(), card.to_owned(), before.map(str::to_owned));
            move |orders: Vec<CardOrder>| model::put(orders, &column, &shown, whole, &card, before.as_deref())
        };
        self.placed.set(Some(put(untracked(|| self.orders()))));
        let (id, view) = (self.id.clone(), self.view.with_untracked(|v| v.id.clone()));
        move || views_bar::change(&id, &view, move |v| vec![Change::CardOrder(put(v.card_order.clone()))])
    }

    /// A card let go in `column`: over the card `before`, `Some(None)` under the last one, or
    /// `None` on none of them. It takes the column's value first; its place is written once that
    /// is, and only for this column: either write alone leaves the board right.
    fn take(&self, carried: &Carried, column: &Column, before: Option<Option<String>>) {
        let card = &carried.record;
        let Some(rel) = self.rel.get_untracked() else { return };
        let row = self.with.shown.with_untracked(|h| h.0.loaded.rows.iter().find(|r| r.id == *card).cloned());
        let Some(value) = row.map(|row| moved(&rel, &row, &carried.from, &column.id)) else { return };
        let Some(value) = value else {
            let Some(before) = before else { return };
            let now = untracked(|| self.cards(column));
            let next = now.iter().position(|id| id == card).and_then(|at| now.get(at + 1));
            // Not where it was already.
            if before.as_ref() != Some(card) && before.as_ref() != next {
                curtain();
                self.place(column, card, before.as_deref())();
            }
            return;
        };
        // With a picked card go the others picked.
        let picked = self.with.menu.picked;
        if untracked(|| picked.has(card)) {
            let others = self.with.shown.with_untracked(|h| {
                let others = h.0.loaded.rows.iter().filter(|r| r.id != *card && !is_locked_tool(&r.fields) && untracked(|| picked.has(&r.id)));
                others.filter_map(|r| Some((r.id.clone(), moved(&rel, r, &carried.from, &column.id)?))).collect::<Vec<_>>()
            });
            for (id, value) in others {
                write(self.with, id, vec![(rel.key.clone(), value)], || {});
            }
        }
        let place = before.map(|before| self.place(column, card, before.as_deref()));
        write(self.with, card.clone(), vec![(rel.key.clone(), value)], || {
            if let Some(place) = place {
                place();
            }
        });
    }

    /// Changes what the view says of its columns; `f` gets all of them in their order.
    fn regroup(&self, f: impl FnOnce(&mut Vec<model::Group>) + 'static) {
        let ids: Vec<String> = self.columns.with_untracked(|c| c.iter().map(|(c, _)| c.id.clone()).collect());
        let view = self.view.with_untracked(|v| v.id.clone());
        views_bar::change(&self.id, &view, move |v| {
            let mut groups = model::listed(&v.groups, &ids);
            f(&mut groups);
            vec![Change::Groups(groups)]
        });
    }

    /// Puts the column `id` before or, `after` saying so, after the column `by`.
    fn shift(&self, id: String, by: String, after: bool) {
        self.regroup(move |groups| {
            let Some(from) = groups.iter().position(|g| g.id == id) else { return };
            let group = groups.remove(from);
            let to = groups.iter().position(|g| g.id == by).map_or(from, |at| at + usize::from(after));
            groups.insert(to, group);
        });
    }

    fn hide(&self, id: String, hidden: bool) {
        self.regroup(move |groups| {
            if let Some(group) = groups.iter_mut().find(|g| g.id == id) {
                group.hidden = hidden;
            }
        });
    }

    /// Colours a column: an option by its own colour, which shows wherever it is chosen.
    fn paint(&self, id: String, color: &'static str) {
        let Some(rel) = self.rel.get_untracked() else { return };
        match rel.options.iter().find(|o| o.text == id) {
            Some(option) => act(|s| options::set_option_color(&rel, &option.id, color, s).detach_and_log_err(&s.rt)),
            None => self.regroup(move |groups| {
                if let Some(group) = groups.iter_mut().find(|g| g.id == id) {
                    group.color = color.to_owned();
                }
            }),
        }
        if !self.view.with_untracked(|v| v.group_colors) {
            let view = self.view.with_untracked(|v| v.id.clone());
            views_bar::change(&self.id, &view, |_| vec![Change::GroupColors(true)]);
        }
    }

    /// Whether a record can be made in, and a card moved to and from, its columns.
    fn open(&self) -> bool {
        !self.fixed.get() && self.rel.with(|r| r.as_ref().is_some_and(|r| !r.read_only))
    }

    /// Makes a record in `column`, named on its card.
    fn make(&self, column: &Column, top: bool) {
        let own = self.rel.with_untracked(|r| {
            let r = r.as_ref()?;
            Some(Fields::from([(r.key.clone(), value_in(r, &column.id)?)]))
        });
        let (board, column) = (self.clone(), column.clone());
        make_at(&self.id, self.kind, own.unwrap_or_default(), self.with.trouble, move |record| {
            // A column in an order by hand has to be told where; in another it goes where the
            // view sorts it once the board is opened again.
            if untracked(|| board.orders()).iter().any(|o| o.group == column.id) {
                let first = if top { untracked(|| board.cards(&column)).first().cloned() } else { None };
                board.place(&column, &record, first.as_deref())();
            }
            board.fresh.set(Some(Fresh { record: record.clone(), column: column.id.clone(), top }));
            board.naming.set(Some(record));
        });
    }
}

/// A column per value of the property grouped by; a card dragged to another takes its value.
pub(crate) fn board(id: Rc<str>, kind: DataViewKind, with: Cards) -> impl IntoElement {
    let Cards { shown, menu, view: shape, .. } = with;
    let rel = computed(move || {
        let key = shape.with(|v| v.group.clone());
        shown.with(|h| find_rel(&h.0.relations, &key).cloned())
    });
    let columns = computed(move || {
        let Some(rel) = rel.get() else { return Vec::new() };
        let groups = shape.with(|v| v.groups.clone());
        shown.with(|h| read(|s| model::arranged(&rel, &h.0.loaded.rows, &groups, |id| link_name(&s.store, id))))
    });
    let fixed = views_bar::fixed(&id);
    let placed = signal(None);
    let stored = computed(move || shape.with(|v| v.card_order.clone()));
    effect(move || {
        stored.with(|_| ());
        spawn(async move { placed.set(None) });
    });
    let board = Board {
        id: id.clone(),
        kind,
        with,
        view: shape,
        rel,
        columns,
        placed,
        fresh: signal(None),
        naming: signal(None),
        fixed,
    };
    let seen = move || columns.with(|c| c.iter().filter(|(_, hidden)| !hidden).map(|(c, _)| c.clone()).collect::<Vec<_>>());
    let hidden = computed(move || columns.with(|c| c.iter().filter(|(_, hidden)| *hidden).count()));
    let grouped = move || rel.with(Option::is_some);
    let asked = move || shown.with(|h| h.0.asked);
    view()
        .flex_1()
        .min_h(px(0.0))
        .child(when(move || asked() && !grouped(), || {
            view()
                .items_center()
                .gap(px(4.0))
                .py(px(40.0))
                .px(margin)
                .child(plain("No Property").font_weight(FontWeight::SEMIBOLD))
                .child(quiet("Choose Property to group your Kanban".to_owned()))
        }))
        .child(when(grouped, move || {
            let (board, all) = (board.clone(), board.clone());
            scroll().horizontal().flex_1().child(
                view()
                    .flex_row()
                    .h_full()
                    .items_stretch()
                    .gap(px(8.0))
                    .px(margin)
                    .pb(px(14.0))
                    .child(each(seen, |c| c.id.clone(), move |column, _| lane(column, board.clone())))
                    .child(when(move || hidden.get() > 0, move || {
                        let of = all.id.clone();
                        let line = move || SharedString::from(match hidden.get() {
                            1 => "1 hidden column".to_owned(),
                            n => format!("{n} hidden columns"),
                        });
                        let sign = view().h(px(if touch() { 44.0 } else { 36.0 })).px(px(8.0)).justify_center().child(
                            text(line).text_size(|| words(13.0)).number_of_lines(1).text_color(|| theme().muted_foreground),
                        );
                        popped(signal(false), sign, move || columns_menu(of.clone()))
                    })),
            )
        }))
        .child(menu.shown(id, kind == DataViewKind::Collection))
}

/// A column's colour behind it, faint enough to read on.
fn tint(color: &str) -> AdaptiveColor {
    let hue = hue(options::tag_color(color).map_or(options::Hue::Gray, |c| c.hue));
    AdaptiveColor::new(hue.shade(200).opacity(0.35), hue.shade(900).opacity(0.3))
}

/// A line where what is dragged would land.
fn mark_at(on: impl Fn() -> bool + 'static) -> View {
    view().absolute().rounded(px(2.0)).pointer_events(PointerEvents::None).bg(|| theme().primary).opacity(move || if on() { 1.0_f32 } else { 0.0 })
}

fn lane(column: ReadSignal<Column>, board: Board) -> impl IntoElement {
    let of = board.clone();
    let cards = computed(move || column.with(|c| of.cards(c)));
    // A page of them at a time; a card just made shows wherever it is.
    let pages = signal(1usize);
    let (shape, fresh, menu) = (board.view, board.fresh, board.with.menu);
    let page = computed(move || shape.with(views_bar::page_size));
    let seen = computed(move || {
        let mut ids = cards.get();
        let rest = ids.split_off((page.get() * pages.get()).min(ids.len()));
        ids.extend(rest.into_iter().filter(|id| fresh.with(|f| f.as_ref().is_some_and(|f| f.record == *id))));
        ids
    });
    // A card that comes from elsewhere rises into its place.
    let met = stored(Met::default());
    let had = stored(Vec::<String>::new());
    effect(move || {
        let now = seen.get();
        let gone: Vec<String> = had.replace(now.clone()).into_iter().filter(|id| !now.contains(id)).collect();
        spawn(async move {
            met.try_with(|m| {
                m.with(now);
                m.gone(gone.iter());
            });
        });
    });
    // A card is over it but over none of its cards; a column, over its right half or its left.
    let (over, side) = (signal(false), signal(None::<bool>));
    let fill = move || match shape.with(|v| v.group_colors) {
        true => column.with(|c| tint(&c.color)),
        false => theme().background.opacity(0.0),
    };
    let id = column.with_untracked(|c| c.id.clone());
    let (left, dropped, item, foot) = (id.clone(), board.clone(), board.clone(), board.clone());
    let tall = signal(px(0.0));
    let more = computed(move || cards.with(Vec::len).saturating_sub(seen.with(Vec::len)).min(page.get()));
    let wide = px(if is_phone() { 270.0 } else { 262.0 });
    let halves = move |e: &DragEvent| e.position.x.0 > e.size.width.0 / 2.0;
    view()
        .w(wide)
        .can_drop(move |v: &DragValue| {
            // It is asked as a drag begins: the menu of the finger's rest before it goes.
            menu.close();
            v.downcast_ref::<Carried>().is_some() || v.downcast_ref::<CarriedColumn>().is_some_and(|c| c.0 != id)
        })
        .on_drag_over(move |e: &DragEvent| {
            if e.value.downcast_ref::<CarriedColumn>().is_some() {
                side.set(Some(halves(e)));
            } else {
                over.set(true);
            }
        })
        .on_drag_leave(move |_: &DragEvent| {
            over.set(false);
            side.set(None);
        })
        .on_drop(move |e: &DragEvent| {
            over.set(false);
            side.set(None);
            if let Some(card) = e.value.downcast_ref::<Carried>() {
                dropped.take(card, &column.get_untracked(), None);
            } else if let Some(moved) = e.value.downcast_ref::<CarriedColumn>() {
                dropped.shift(moved.0.clone(), left.clone(), halves(e));
            }
        })
        .child(
            view()
                .flex_shrink(1.0)
                .min_h(px(0.0))
                .rounded(px(4.0))
                .bg(fill)
                .child(head(column, cards, board))
                .child(
                    list(move || seen.with(Vec::len), move |at| {
                        let id = computed(move || seen.with(|c| c.get(at.index()).cloned()));
                        let board = item.clone();
                        dynamic(move || {
                            let id = id.get()?;
                            let since = met.with(|m| m.since(&id, false, false, roostr_views::config::now_ms()));
                            Some(untracked(|| {
                                let card = view().child(slot(id, column, cards, board.clone()));
                                since.map_or_else(view, |since| risen(view(), since)).child(card)
                            }))
                        })
                    })
                    .keys(move || seen.get())
                    .estimated_item_size(px(80.0))
                    .on_content_size_change(move |size: &Size<Points>| tall.set(size.height))
                    .footer(foot_of(column, over, foot, more, move || pages.update(|p| *p += 1)))
                    // As tall as its cards, or as the page leaves it.
                    .h(move || tall.get())
                    .flex_shrink(1.0)
                    .min_h(px(0.0))
                    .content_padding_x(px(8.0)),
                ),
        )
        .child(mark_at(move || side.get() == Some(false)).left(px(-5.0)).top(px(0.0)).bottom(px(0.0)).w(px(2.0)))
        .child(mark_at(move || side.get() == Some(true)).right(px(-5.0)).top(px(0.0)).bottom(px(0.0)).w(px(2.0)))
}

/// What a column is called: its option, its object, or the property's box, ticked or not.
fn called(column: ReadSignal<Column>, rel: Memo<Option<RelationDef>>) -> impl IntoElement {
    dynamic(move || {
        let column = column.get();
        let format = rel.with(|r| r.as_ref().map(|r| r.format.clone()).unwrap_or_default());
        let small = |line: String| text(line).text_size(|| words(13.0)).number_of_lines(1).flex_shrink(1.0).text_color(|| theme().muted_foreground);
        Some(if format == "checkbox" {
            let on = column.id == "true";
            let name = rel.with(|r| r.as_ref().map(|r| r.name.clone()).unwrap_or_default());
            view().flex_row().items_center().gap(px(6.0)).flex_shrink(1.0).child(tick_box(move || on)).child(small(name)).into_element()
        } else if column.id.is_empty() {
            view()
                .h(px(24.0))
                .px(px(8.0))
                .justify_center()
                .rounded(px(12.0))
                .border_1()
                .border_color(|| theme().border)
                .bg(|| theme().background)
                .child(small(column.name))
                .into_element()
        } else if format == "object" {
            let (icon, name) = read(|s| listed(&column.id, s));
            view().flex_row().items_center().gap(px(6.0)).flex_shrink(1.0).child(mark(&icon)).child(small(name)).into_element()
        } else {
            pill(column.name, &column.color)
        })
    })
}

/// A column's name, how many cards it has, and what can be done with it. It drags the column.
fn head(column: ReadSignal<Column>, cards: Memo<Vec<String>>, board: Board) -> impl IntoElement {
    let menu = signal(false);
    let Board { rel, fixed, .. } = board;
    let id = column.with_untracked(|c| c.id.clone());
    let name = spot(column.with_untracked(|c| c.name.clone()))
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_w(px(0.0))
        .overflow_hidden()
        .cursor_pointer()
        .on_press(move || {
            if !fixed.get_untracked() {
                menu.set(true);
            }
        })
        .child(called(column, rel))
        .child(text(move || SharedString::from(cards.with(Vec::len).to_string())).text_size(|| words(12.0)).text_color(|| theme().muted_foreground));
    let name = match fixed.get_untracked() {
        true => name,
        false => name
            .drag_value(DragValue::new(CarriedColumn(id)))
            .drag_preview(ghost(String::new(), column.with_untracked(|c| c.name.clone()))),
    };
    let (of, top, can) = (board.clone(), board.clone(), board);
    let small = |sign_of: Sign| {
        let size = px(if touch() { 40.0 } else { 24.0 });
        view().size(size).items_center().justify_center().rounded(px(6.0)).hover(|s| s.bg(|| theme().accent)).child(
            sign(sign_of, 18.0, || theme().muted_foreground),
        )
    };
    view()
        .group()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(px(if touch() { 44.0 } else { 36.0 }))
        .pt(px(if touch() { 0.0 } else { 8.0 }))
        .pl(px(16.0))
        .pr(px(if touch() { 6.0 } else { 12.0 }))
        .child(name)
        .child(when(move || !fixed.get(), move || {
            let (of, top, can) = (of.clone(), top.clone(), can.clone());
            view()
                .flex_row()
                .items_center()
                .opacity(move || if touch() || menu.get() { 1.0_f32 } else { 0.0 })
                .group_hover(|s| s.opacity(1.0))
                .child(popped(menu, small(Sign::More).label("Column settings").tooltip(tip("Column settings")), move || {
                    column_menu(column, of.clone(), menu)
                }))
                .child(when(move || can.open(), move || {
                    let board = top.clone();
                    small(Sign::Plus)
                        .role(AccessibilityRole::Button)
                        .label(format!("New Object at the top of {}", column.with_untracked(|c| c.name.clone())))
                        .tooltip(tip("New Object"))
                        .cursor_pointer()
                        .on_press(move || board.make(&column.get_untracked(), true))
                }))
        }))
}

/// Hides a column, moves it and colours it.
fn column_menu(column: ReadSignal<Column>, board: Board, open: Signal<bool>) -> impl IntoElement {
    let id = column.with_untracked(|c| c.id.clone());
    let of = id.clone();
    // The columns shown beside it.
    let beside = board.columns.with_untracked(|all| {
        let seen: Vec<&str> = all.iter().filter(|(_, hidden)| !hidden).map(|(c, _)| c.id.as_str()).collect();
        let at = seen.iter().position(|c| *c == of);
        let to = |at: Option<usize>| at.and_then(|at| seen.get(at)).map(|c| (*c).to_owned());
        [to(at.and_then(|at| at.checked_sub(1))), to(at.map(|at| at + 1))]
    });
    let [before, after] = beside;
    let step = |by: Option<String>, name: &'static str, right: bool| {
        let (board, id) = (board.clone(), id.clone());
        by.map(|by| {
            menu_row(move || {
                open.set(false);
                board.shift(id.clone(), by.clone(), right);
            })
            .child(plain(name))
        })
    };
    let (hide, gone) = (board.clone(), id.clone());
    let paint = board.clone();
    let swatches = TAG_COLORS.iter().map(|c| {
        let (board, id) = (paint.clone(), id.clone());
        let ink = AdaptiveColor::new(hue(c.hue).shade(300), hue(c.hue).shade(700));
        let on = move || column.with(|column| column.color == c.name);
        view()
            .size(px(if touch() { 44.0 } else { 28.0 }))
            .items_center()
            .justify_center()
            .role(AccessibilityRole::Button)
            .label(c.name)
            .tooltip(tip(c.name))
            .cursor_pointer()
            .on_press(move || {
                open.set(false);
                board.paint(id.clone(), c.name);
            })
            .child(
                view()
                    .size(px(if touch() { 30.0 } else { 20.0 }))
                    .items_center()
                    .justify_center()
                    .rounded(px(15.0))
                    .bg(ink)
                    .child(when(on, || sign(Sign::Check, 14.0, || theme().foreground))),
            )
            .into_element()
    });
    view()
        .w(px(if is_phone() { 340.0 } else { 256.0 }))
        .child(
            menu_row(move || {
                open.set(false);
                hide.hide(gone.clone(), true);
            })
            .child(plain("Hide Column")),
        )
        .child(step(before, "Move left", false))
        .child(step(after, "Move right", true))
        .child(view().h(px(1.0)).my(px(4.0)).bg(|| theme().border))
        .child(view().px(px(8.0)).pt(px(4.0)).child(quiet("Column color".to_owned())))
        .child(view().flex_row().flex_wrap().child(swatches.collect::<Vec<_>>()))
}

/// Every column of the board the object `id` shows, to hide it or bring it back.
pub(crate) fn columns_menu(id: Rc<str>) -> impl IntoElement {
    let open = views_bar::open_view(&id);
    let of = id.clone();
    let all = computed(move || {
        read(|s| {
            let Some(object) = s.store.object(&of) else { return Vec::new() };
            let relations = scoped_relations(s, &object);
            open.with(|v| {
                let Some(rel) = find_rel(&relations, &v.group) else { return Vec::new() };
                let mut all = model::arranged(rel, &[], &v.groups, |id| link_name(&s.store, id));
                // The objects linked are known from the view: no record is at hand.
                if rel.format == "object" {
                    let known = v.groups.iter().filter(|g| !g.id.is_empty());
                    let linked = known.map(|g| (Column { id: g.id.clone(), name: link_name(&s.store, &g.id), color: g.color.clone() }, g.hidden));
                    all.splice(0..0, linked);
                }
                all
            })
        })
    });
    view().child(each(move || all.get(), |(c, _)| c.id.clone(), move |row, _| {
        let id = id.clone();
        menu_row(move || {
            let (column, hidden) = row.get_untracked();
            let ids: Vec<String> = all.with_untracked(|all| all.iter().map(|(c, _)| c.id.clone()).collect());
            views_bar::change(&id, &open.with_untracked(|v| v.id.clone()), move |v| {
                let mut groups = model::listed(&v.groups, &ids);
                if let Some(group) = groups.iter_mut().find(|g| g.id == column.id) {
                    group.hidden = !hidden;
                }
                vec![Change::Groups(groups)]
            });
        })
        .accessibility_label(move || {
            SharedString::from(row.with(|(c, hidden)| format!("{} {}", if *hidden { "Show column" } else { "Hide Column" }, c.name)))
        })
        .gap(px(8.0))
        .child(view().flex_1().items_start().child(dynamic(move || {
            let (column, _) = row.get();
            Some(if column.color.is_empty() { plain(column.name).number_of_lines(1).into_element() } else { pill(column.name, &column.color) })
        })))
        .child(when(move || !row.with(|r| r.1), || sign(Sign::Check, 16.0, || theme().primary)))
    }))
}

/// A card in its place in a column: another let go over it lands above or below.
fn slot(id: String, column: ReadSignal<Column>, cards: Memo<Vec<String>>, board: Board) -> impl IntoElement {
    let (me, taking) = (id.clone(), board.clone());
    let item = view().py(px(4.0)).child(body(id, column, board));
    landing(item, false, |_: &Carried| true, move |card, below| {
        let next = || cards.with_untracked(|c| c.iter().position(|id| *id == me).and_then(|at| c.get(at + 1).cloned()));
        taking.take(&card, &column.get_untracked(), Some(if below { next() } else { Some(me.clone()) }));
    })
}

fn body(id: String, column: ReadSignal<Column>, board: Board) -> impl IntoElement {
    let Cards { shown, view: shape, .. } = board.with;
    let with = board.with;
    let (of, named) = (id.clone(), id.clone());
    let naming = computed(move || board.naming.with(|n| n.as_ref() == Some(&named)));
    // Drawn again only when what it says changes.
    let held = computed(move || {
        shown.with(|h| {
            let row = h.0.loaded.rows.iter().find(|r| r.id == of)?;
            Some((row.clone(), h.0.loaded.serving.get(&row.id).cloned()))
        })
    });
    let relations = computed(move || shown.with(|h| h.0.relations.clone()));
    dynamic(move || {
        if naming.get() {
            return Some(untracked(|| name_field(id.clone(), board.clone())).into_element());
        }
        relations.with(|_| ());
        let (shape, open) = (shape.get(), board.open());
        held.with(|held| {
            let (row, _) = held.as_ref()?;
            untracked(|| {
                let whole = record(card().relative(), &id, with).child(shown.with(|h| face(row, &h.0, &shape, with)));
                if !open || is_locked_tool(&row.fields) {
                    return Some(whole.into_element());
                }
                let carried = Carried { record: id.clone(), from: column.with(|c| c.id.clone()) };
                let preview = card().w(px(246.0)).p(px(16.0)).shadow_lg().child(title(row, 2, !shape.hide_icon, with));
                Some(whole.drag_value(DragValue::new(carried)).drag_preview(preview).into_element())
            })
        })
    })
}

/// A new card, waiting for its name.
fn name_field(id: String, board: Board) -> impl IntoElement {
    let typed = signal(String::new());
    let naming = board.naming;
    let done = Rc::new(move || {
        // Return leaves the field too: once is enough.
        if naming.with_untracked(|n| n.as_ref() != Some(&id)) {
            return;
        }
        let name = typed.get_untracked().trim().to_owned();
        naming.set(None);
        if !name.is_empty() {
            write(board.with, id.clone(), vec![("name".to_owned(), Some(Value::string(name)))], || {});
        }
    });
    let left = done.clone();
    card().border_color(|| theme().primary).p(px(15.0)).child(
        input()
            .value(move || typed.get())
            .on_change(move |t: &str| typed.set(t.to_owned()))
            .on_submit(move |_: &str| done())
            .on_blur(move || left())
            .submit_behavior(SubmitBehavior::Submit)
            .on_key_press(move |key: &str| {
                if key == "Escape" {
                    naming.set(None);
                }
            })
            .auto_focus(true)
            .placeholder("Untitled")
            .label("New object's name")
            .text_size(px(14.0))
            .line_height(px(20.0))
            .h(px(20.0))
            .text_color(|| theme().foreground),
    )
}

/// Under a column's cards: its next page (of `more`), and the button that adds one.
fn foot_of(column: ReadSignal<Column>, over: Signal<bool>, board: Board, more: Memo<usize>, next: impl Fn() + Clone + 'static) -> impl IntoElement {
    let can = board.clone();
    view()
        .pt(px(4.0))
        .pb(px(8.0))
        .child(when(move || more.get() > 0, move || {
            let line = move || SharedString::from(format!("Show {} more {}", more.get(), if more.get() == 1 { "object" } else { "objects" }));
            button()
                .h(px(if touch() { 40.0 } else { 30.0 }))
                .items_center()
                .justify_center()
                .mb(px(4.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().accent))
                .on_press(next.clone())
                .child(text(line).text_size(|| words(12.0)).text_color(|| theme().muted_foreground))
        }))
        .child(when(move || can.open(), move || {
            let board = board.clone();
            let button = view()
                .h(px(40.0))
                .flex_row()
                .items_center()
                .rounded(px(8.0))
                .role(AccessibilityRole::Button)
                .label(format!("New Object in {}", column.with_untracked(|c| c.name.clone())))
                .cursor_pointer()
                .on_press(move || board.make(&column.get_untracked(), false));
            match touch() {
                true => button
                    .gap(px(6.0))
                    .px(px(2.0))
                    .child(sign(Sign::Plus, 20.0, || theme().muted_foreground))
                    .child(text("New").text_size(|| words(12.0)).font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground)),
                false => button
                    .justify_center()
                    .bg(|| theme().background)
                    .border_1()
                    .border_color(|| theme().border.opacity(0.7))
                    .hover(|s| s.border_color(|| theme().muted_foreground.opacity(0.6)))
                    .child(sign(Sign::Plus, 20.0, || theme().muted_foreground)),
            }
        }))
        .child(mark_at(move || over.get()).left(px(0.0)).right(px(0.0)).top(px(-1.0)).h(px(2.0)))
}
