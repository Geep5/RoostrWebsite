//! The views of a query, a collection or a type: which is open on this device, the line of
//! their names, and the writes that change them.

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;

use nsh_base::theme;
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, AccessibilityState, ContextMenuEvent, PressEvent};
use roostr_core::relations::object_space_id;
use roostr_core::types::{Object, RelationDef, is_locked_tool};
use roostr_core::{Fields, State};
use roostr_views::known::{Known, known};
use roostr_views::query::scoped_relations;
use roostr_views::view::{self as model, Change, Layout, View as Shown, Writes};

use crate::motion::{button, Moves};
use crate::chat::panel;
use crate::filters::wide;
use crate::live::{act, computed, peek, read};
use crate::props::{menu_row, pick_line, plain, popped};
use crate::shell::{is_phone, touch, words};
use crate::sidebar::{ghost, landing};
use crate::signs::{Sign, sign};
use crate::strip::Strip;
use crate::tips::tip;

/// Where this device keeps which view of the object `id` is open.
fn key(id: &str) -> String {
    format!("view-{id}")
}

fn opened(id: &str, s: &State) -> String {
    s.ui.get(&key(id)).unwrap_or_default()
}

/// Every view of the object `id`, in order.
pub(crate) fn views(id: &Rc<str>) -> Memo<Vec<Shown>> {
    let id = id.clone();
    computed(move || read(|s| s.store.object(&id).map_or_else(|| model::views(&Fields::new()), |o| model::views(&o.fields))))
}

/// The view of the object `id` that is open on this device; the first until one is chosen.
pub(crate) fn open_view(id: &Rc<str>) -> Memo<Shown> {
    let id = id.clone();
    computed(move || {
        read(|s| {
            let open = opened(&id, s);
            s.store.object(&id).map_or_else(|| model::view(&Fields::new(), &open), |o| model::view(&o.fields, &open))
        })
    })
}

/// The object `id` as its open view has it: what records are asked for and made by.
pub(crate) fn shown(id: &str, s: &State) -> Option<Arc<Object>> {
    s.store.object(id).map(|o| model::shown(&o, &opened(id, s)))
}

/// Opens the view `view` of the object `id`, on this device.
pub(crate) fn open(id: &str, view: &str) {
    act(|s| s.ui.set(&key(id), &view));
}

/// The properties the views of `id` can show.
pub(crate) fn relations(id: &Rc<str>) -> Memo<Vec<RelationDef>> {
    let id = id.clone();
    computed(move || read(|s| s.store.object(&id).map(|o| scoped_relations(s, &o)).unwrap_or_default()))
}

/// The space `id` is in; a type Roostr brings is in whichever is open.
pub(crate) fn space(id: &str) -> String {
    peek(|s| {
        let own = s.store.object(id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default();
        if own.is_empty() { s.nav.space().to_owned() } else { own }
    })
}

/// Whether the views of `id` can only be looked at.
pub(crate) fn fixed(id: &Rc<str>) -> Memo<bool> {
    let id = id.clone();
    computed(move || read(|s| s.store.object(&id).is_none_or(|o| is_locked_tool(&o.fields))))
}

/// How many records a page of `view` has, where nobody chose, too: few in a board, which has one
/// for each column, else as many as can be chosen.
pub(crate) fn page_size(view: &Shown) -> usize {
    let all = view.layout.page_limits();
    match (view.page_limit, view.layout) {
        (0, Layout::Kanban) => all[0],
        (0, _) => all[all.len() - 1],
        (chosen, _) => chosen,
    }
}

/// Changes the view `view` of the object `id`: `f` says what, from the view as it is stored once
/// the changes before this one are in.
pub(crate) fn change(id: &str, view: &str, f: impl FnOnce(&Shown) -> Vec<Change> + 'static) {
    let view = view.to_owned();
    edit(id, move |fields| match model::views(fields).into_iter().find(|v| v.id == view) {
        Some(now) => model::change(fields, &view, &f(&now)),
        None => Writes::new(),
    });
}

/// Changes the object's views; the write goes on when what asked for it is gone.
fn edit(id: &str, f: impl FnOnce(&Fields) -> Writes + 'static) {
    act(|s| model::edit(id, f, s).detach_and_log_err(&s.rt));
}

/// The settings of the open view: whether they show, and whether that is to name it.
#[derive(Clone, Copy)]
pub(crate) struct Asked {
    pub open: Signal<bool>,
    pub naming: Signal<bool>,
    /// They are asked for once the menu that asks is gone ([`Self::after`]).
    next: Signal<bool>,
}

impl Asked {
    pub(crate) fn new() -> Self {
        Self { open: signal(false), naming: signal(false), next: signal(false) }
    }

    fn show(self, naming: bool) {
        self.naming.try_set(naming);
        self.open.try_set(true);
    }

    /// Called in a menu that can ask for a name: the settings then show when all of it is gone.
    /// On an iPhone a sheet shown over one that is still closing is taken down with it and shown
    /// again, its field without the caret.
    fn after(self) {
        cleanup(move || {
            Owner::detached().run(|| {
                spawn(async move {
                    if untracked(|| self.next.try_get()) == Some(true) {
                        self.next.set(false);
                        self.show(true);
                    }
                })
            });
        });
    }
}

/// Makes the view `f` says, opens it, and shows its settings, but for a phone, which they would
/// cover.
fn made(id: &Rc<str>, asked: Asked, f: impl FnOnce(&Fields) -> Option<(String, Writes)> + 'static) {
    let new = Rc::new(RefCell::new(None));
    let told = new.clone();
    let task = act(|s| {
        let made = move |fields: &Fields| {
            let (view, writes) = f(fields)?;
            *told.borrow_mut() = Some(view);
            Some(writes)
        };
        model::edit(id, move |fields| made(fields).unwrap_or_default(), s)
    });
    let id = id.clone();
    Owner::detached().run(|| {
        spawn(async move {
            match (task.await, new.take()) {
                (Ok(()), Some(view)) => {
                    open(&id, &view);
                    if !untracked(is_phone) {
                        asked.show(false);
                    }
                }
                (Ok(()), None) => {}
                (Err(why), _) => log::error!("a new view: {why:#}"),
            }
        })
    });
}

/// Finds out what the records of `id` have for a view laid out as `layout` to go by, then `f`.
pub(crate) fn knowing(id: &str, layout: Layout, relations: &[RelationDef], f: impl FnOnce(Known) + 'static) {
    let Some(asked) = act(|s| Some(known(&s.store.object(id)?, layout, relations, s))) else { return };
    Owner::detached().run(|| spawn(async move { f(asked.await) }));
}

fn add(id: &Rc<str>, layout: Layout, relations: &[RelationDef], asked: Asked) {
    let (of, like, relations) = (id.clone(), peek(|s| opened(id, s)), relations.to_vec());
    knowing(id, layout, &relations.clone(), move |known| {
        made(&of, asked, move |fields| Some(model::add(fields, &like, "", layout, &relations, &known)));
    });
}

pub(crate) fn duplicate(id: &Rc<str>, view: &str, asked: Asked) {
    let view = view.to_owned();
    made(id, asked, move |fields| model::duplicate(fields, &view));
}

/// Deletes a view; when it was the open one, the one after it opens, else the one before.
pub(crate) fn remove(id: &str, view: &str) {
    let next = peek(|s| {
        let all = model::views(&s.store.object(id)?.fields);
        let at = all.iter().position(|v| v.id == view)?;
        let open = model::view(&s.store.object(id)?.fields, &opened(id, s)).id == view;
        let next = all.get(at + 1).or_else(|| all.get(at.checked_sub(1)?))?;
        open.then(|| next.id.clone())
    });
    if let Some(next) = next {
        open(id, &next);
    }
    let view = view.to_owned();
    edit(id, move |fields| model::remove(fields, &view));
}

/// Gives the view `to` all the view `from` is set to, but for its name and its layout.
fn copy_settings(id: &str, from: &str, to: &str) {
    let (from, to) = (from.to_owned(), to.to_owned());
    edit(id, move |fields| {
        let Some(v) = model::views(fields).into_iter().find(|v| v.id == from) else { return Writes::new() };
        let mut all = vec![
            Change::Cover(v.cover),
            Change::CoverFit(v.cover_fit),
            Change::CardSize(v.card_size),
            Change::ListSize(v.list_size),
            Change::HideIcon(v.hide_icon),
            Change::Wrap(v.wrap),
            Change::GroupColors(v.group_colors),
            Change::Date(v.date),
            Change::PageLimit(v.page_limit),
            Change::Groups(v.groups),
            Change::Sorts(v.sorts),
            Change::Filters(v.filters),
            Change::Columns(v.columns, v.name_column),
            Change::DefaultType(v.default_type),
            Change::DefaultTemplate(v.default_template),
        ];
        // What only some layouts have can't be missing from one that needs it.
        if !v.group.is_empty() {
            all.push(Change::Group(v.group));
        }
        if !v.end.is_empty() {
            all.push(Change::End(v.end));
        }
        model::change(fields, &to, &all)
    });
}

/// Puts the view `moved` before the view `target`, or `after` it.
fn move_beside(id: &str, moved: &str, target: &str, after: bool) {
    let (moved, target) = (moved.to_owned(), target.to_owned());
    edit(id, move |fields| {
        let others = model::views(fields).into_iter().filter(|v| v.id != moved);
        match others.map(|v| v.id).position(|v| v == target) {
            Some(at) => model::move_to(fields, &moved, at + usize::from(after)),
            None => Writes::new(),
        }
    });
}

/// While the signal is true, an item having the keyboard's focus, Alt and an arrow move it:
/// `go` hears whether that is on, or back.
pub(crate) fn nudged(go: impl Fn(bool) + 'static) -> Signal<bool> {
    let held = signal(false);
    let go = Rc::new(go);
    effect(move || {
        if held.get() {
            for (key, on) in [("alt+left", false), ("alt+up", false), ("alt+right", true), ("alt+down", true)] {
                let go = go.clone();
                on_key_with(key, KeyOptions { when: When::NotEditing, repeat: true, ..KeyOptions::default() }, move |_| go(on));
            }
        }
    });
    held
}

fn nudge(id: &str, view: &str, on: bool) {
    let view = view.to_owned();
    edit(id, move |fields| {
        let at = model::views(fields).iter().position(|v| v.id == view);
        match at.and_then(|at| if on { Some(at + 1) } else { at.checked_sub(1) }) {
            Some(to) => model::move_to(fields, &view, to),
            None => Writes::new(),
        }
    });
}

/// A view being dragged to another place.
#[derive(Clone)]
struct Moving {
    id: String,
    view: String,
}

/// `item`, the view `view`, to be dragged among the others and to take one of them.
fn movable(item: View, id: &Rc<str>, view: &str, name: String) -> View {
    let (of, to, target) = (id.clone(), id.clone(), view.to_owned());
    let moving = Moving { id: id.to_string(), view: view.to_owned() };
    let item = item.drag_value(DragValue::new(moving)).drag_preview(ghost(" ".into(), name));
    landing(item, false, move |m: &Moving| *m.id == *of, move |m: Moving, after| move_beside(&to, &m.view, &target, after))
}

/// How wide and tall a button over a view is.
pub(crate) fn side() -> Points {
    px(if touch() { 40.0 } else { 28.0 })
}

/// [`look`] with a name; whoever shows it makes it do something.
pub(crate) fn tool(mark: Sign, name: &'static str, lit: impl Fn() -> bool + 'static) -> View {
    look(mark, lit).label(name).tooltip(tip(name))
}

/// A sign as a button's inside, in the accent colour while `lit`.
pub(crate) fn look(mark: Sign, lit: impl Fn() -> bool + 'static) -> View {
    view()
        .size(side)
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .gives()
        .child(sign(mark, 20.0, move || if lit() { theme().primary } else { theme().muted_foreground }))
}

/// The names of the views, the open one strong; one name with the others under it where they
/// have no room.
pub(crate) fn names(id: Rc<str>, asked: Asked) -> impl IntoElement {
    let (all, now, fixed) = (views(&id), open_view(&id), fixed(&id));
    let here = computed(move || now.with(|v| v.id.clone()));
    let called = computed(move || all.with(|all| all.iter().map(|v| v.name.clone()).collect::<Vec<_>>()));
    // The room there is, and what these names took when they were last in a line.
    let room = signal(f32::MAX);
    let took = signal((Vec::new(), 0.0_f32));
    let narrow = computed(move || is_phone() || took.with(|(names, width)| *width > room.get() && called.with(|c| c == names)));
    let measured = move |b: &Bounds<Points>| {
        let now = (called.get_untracked(), b.size.width.0);
        if took.with_untracked(|t| *t != now) {
            took.set(now);
        }
    };
    let acting = signal(None::<(String, Point<Points>)>);
    let (line, one, menu) = (id.clone(), id.clone(), id);
    view()
        .flex_1()
        .min_w(px(0.0))
        .flex_row()
        .items_center()
        // The mark of a drop stands beside the first name.
        .pl(px(10.0))
        .ml(px(-10.0))
        .overflow_hidden()
        .on_layout(move |b: &Bounds<Points>| {
            if room.get_untracked() != b.size.width.0 - 10.0 {
                room.set(b.size.width.0 - 10.0);
            }
        })
        .child(when(move || narrow.get(), move || select(one.clone(), now, asked)).otherwise(move || {
            let id = line.clone();
            let plus = line.clone();
            let strip = Strip::new(computed(move || all.with(|all| all.iter().map(|v| v.id.clone()).collect::<Vec<_>>())), 0, 16.0, || theme().background);
            let tabs = each(move || all.get(), |v| v.id.clone(), move |v, _| {
                let name = computed(move || v.with(|v| v.name.clone()));
                let view = v.with_untracked(|v| v.id.clone());
                strip.name(view.clone(), tab(&id, view, name, here, fixed, acting, strip))
            });
            view()
                .group()
                .flex_row()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(16.0))
                .on_layout(measured)
                .child(view().role(AccessibilityRole::Tablist).flex_row().items_center().gap(px(16.0)).child(tabs))
                .child(when(move || !fixed.get(), move || adding(plus.clone(), asked)))
        }))
        .child(dynamic(move || {
            let (view, point) = acting.get()?;
            let id = menu.clone();
            let bounds = Bounds { origin: point, size: Size { width: px(1.0), height: px(1.0) } };
            asked.after();
            Some(untracked(|| {
                overlay()
                    .anchor_bounds(move || bounds)
                    .placement(Placement::Bottom)
                    .align(Align::Start)
                    .on_press_outside(move |_: &Point<Points>| acting.set(None))
                    .on_cancel(move || acting.set(None))
                    .child(panel().min_w(px(224.0)).child(actions(id, view, asked, move || acting.set(None))))
            }))
        }))
}

fn tab(
    id: &Rc<str>,
    view_id: String,
    name: Memo<String>,
    here: Memo<String>,
    fixed: Memo<bool>,
    acting: Signal<Option<(String, Point<Points>)>>,
    strip: Strip<String>,
) -> View {
    let (mine, me) = (view_id.clone(), view_id.clone());
    let on = computed(move || here.with(|h| *h == mine));
    let (to, of, by) = (id.clone(), view_id.clone(), (id.clone(), view_id.clone()));
    let act_on = move |at: Point<Points>| {
        if !fixed.get_untracked() {
            open(&to, &of);
            acting.set(Some((of.clone(), at)));
        }
    };
    let held = act_on.clone();
    let (go, going) = (id.clone(), view_id.clone());
    let focused = nudged(move |on| {
        if !fixed.get_untracked() {
            nudge(&by.0, &by.1, on);
        }
    });
    let item = view()
        .role(AccessibilityRole::Tab)
        .label(move || SharedString::from(name.get()))
        .accessibility_state(move || AccessibilityState { selected: on.get(), ..AccessibilityState::default() })
        .group()
        .h(side)
        .max_w(px(300.0))
        .justify_center()
        .cursor_pointer()
        .on_press(move || open(&go, &going))
        .on_context_menu(move |e: &ContextMenuEvent| act_on(e.page_position))
        // Where nothing can be right-clicked.
        .on_long_press(move |e: &PressEvent| {
            if touch() {
                held(e.page_position);
            }
        })
        .on_focus(move || focused.set(true))
        .on_blur(move || focused.set(false))
        .child(
            text(move || SharedString::from(name.get()))
                .text_size(px(18.0))
                .font_weight(FontWeight::BOLD)
                .number_of_lines(1)
                .transition_colors()
                .duration(180.0)
                .text_color(move || if on.get() { theme().foreground } else { theme().muted_foreground })
                .group_hover(|s| s.text_color(|| theme().foreground)),
        );
    // A finger held on it opens its menu; it moves in the list of views.
    match untracked(|| touch() || fixed.get()) {
        true => item,
        false => {
            let to = id.clone();
            strip.pulled(me, item, move |view, at| {
                // The one shown stays so: until one is chosen that is whichever comes first.
                open(&to, &here.get_untracked());
                edit(&to, move |fields| model::move_to(fields, &view, at));
            })
        }
    }
}

/// The open view's name where there is no room for all of them; a press lists them.
fn select(id: Rc<str>, now: Memo<Shown>, asked: Asked) -> impl IntoElement {
    let listing = signal(false);
    let name = move || SharedString::from(now.with(|v| v.name.clone()));
    let shown = view()
        .label(move || SharedString::from(format!("View: {}", name())))
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .h(side)
        .child(
            text(name)
                .text_size(|| px(if is_phone() { 17.0 } else { 18.0 }))
                .font_weight(FontWeight::BOLD)
                .number_of_lines(1)
                .flex_shrink(1.0),
        )
        .child(sign(Sign::Down, 20.0, || theme().foreground));
    view().flex_shrink(1.0).min_w(px(0.0)).child(popped(listing, shown, move || list(id.clone(), listing, asked)))
}

/// All views under each other, to open, move and change.
fn list(id: Rc<str>, listing: Signal<bool>, asked: Asked) -> impl IntoElement {
    asked.after();
    let (all, now, fixed) = (views(&id), open_view(&id), fixed(&id));
    let row = {
        let id = id.clone();
        move |v: Memo<Shown>| {
            let view_id: Rc<str> = v.with_untracked(|v| v.id.as_str().into());
            let (name, layout) = (computed(move || v.with(|v| v.name.clone())), computed(move || v.with(|v| v.layout)));
            let (go, to, by, of) = (id.clone(), view_id.clone(), (id.clone(), view_id.clone()), view_id.clone());
            let on = computed(move || now.with(|n| *n.id == *of));
            let focused = nudged(move |on| {
                if !fixed.get_untracked() {
                    nudge(&by.0, &by.1, on);
                }
            });
            let line = view()
            .role(AccessibilityRole::Button)
            .label(move || SharedString::from(name.get()))
            .cursor_pointer()
            .on_press(move || {
                open(&go, &to);
                listing.set(false);
            })
            .on_focus(move || focused.set(true))
            .on_blur(move || focused.set(false))
            .flex_1()
            .min_w(px(0.0))
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h(pick_line)
            .px(px(8.0))
            .rounded(px(6.0))
            .hover(|s| s.bg(|| theme().accent))
            .child(when(move || !fixed.get(), || sign(Sign::Grip, 20.0, || theme().muted_foreground)))
            .child(dynamic(move || Some(sign(Sign::Layout(layout.get()), 20.0, || theme().muted_foreground))))
            .child(plain(move || SharedString::from(name.get())).number_of_lines(1).flex_1())
            .child(when(move || on.get(), || sign(Sign::Check, 20.0, || theme().primary)));
            let line = match fixed.get_untracked() {
                true => line,
                false => movable(line, &id, &view_id, name.get_untracked()).flex_1().min_w(px(0.0)),
            };
            let (id, more) = (id.clone(), signal(false));
            view().flex_row().items_center().child(line).child(when(move || !fixed.get(), move || {
                let (id, view_id) = (id.clone(), view_id.to_string());
                popped(more, tool(Sign::More, "More", || false), move || {
                    actions(id.clone(), view_id.clone(), asked, move || {
                        more.try_set(false);
                        listing.try_set(false);
                    })
                })
            }))
        }
    };
    view()
        .w(|| wide(350.0))
        .child(title("Views"))
        .child(each(move || all.get(), |v| v.id.clone(), move |v, _| row(computed(move || v.get()))))
        .child(when(move || !fixed.get(), move || {
            let (id, adding) = (id.clone(), signal(false));
            let open = view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(pick_line)
                .px(px(8.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().accent))
                .child(sign(Sign::Plus, 20.0, || theme().muted_foreground))
                .child(plain("Add a view"));
            view().child(rule()).child(popped(adding, open, move || {
                layouts(id.clone(), asked, move || {
                    adding.set(false);
                    listing.set(false);
                })
            }))
        }))
}

/// What a menu's part is called.
pub(crate) fn title(name: &'static str) -> impl IntoElement {
    text(name)
        .text_size(|| words(12.0))
        .font_weight(FontWeight::MEDIUM)
        .px(px(8.0))
        .py(px(5.0))
        .text_color(|| theme().muted_foreground)
}

/// The line between a menu's parts.
pub(crate) fn rule() -> View {
    view().h(px(1.0)).mx(px(8.0)).my(px(7.0)).bg(|| theme().border)
}

/// The "+" after the names: a new view, by its layout.
fn adding(id: Rc<str>, asked: Asked) -> impl IntoElement {
    let choosing = signal(false);
    let shown = tool(Sign::Plus, "Create new view", || false)
        .opacity(move || if touch() || choosing.get() { 1.0_f32 } else { 0.35 })
        .group_hover(|s| s.opacity(1.0));
    popped(choosing, shown, move || layouts(id.clone(), asked, move || choosing.set(false)))
}

fn layouts(id: Rc<str>, asked: Asked, done: impl Fn() + Clone + 'static) -> impl IntoElement {
    let relations = relations(&id);
    let rows = Layout::ALL.iter().map(|layout| {
        let (id, done) = (id.clone(), done.clone());
        menu_row(move || {
            done();
            relations.with_untracked(|r| add(&id, *layout, r, asked));
        })
        .gap(px(8.0))
        .child(sign(Sign::Layout(*layout), 20.0, || theme().muted_foreground))
        .child(plain(layout.name()))
        .into_element()
    });
    view().child(title("New view")).child(rows.collect::<Vec<_>>())
}

/// What can be done with the view `view_id`.
fn actions(id: Rc<str>, view_id: String, asked: Asked, done: impl Fn() + Clone + 'static) -> impl IntoElement {
    let all = views(&id);
    // The other views, while one is chosen to take this one's settings.
    let copying = signal(false);
    dynamic(move || {
        let (id, view_id, done) = (id.clone(), view_id.clone(), done.clone());
        let others: Vec<(String, Layout, String)> =
            all.with(|all| all.iter().filter(|v| v.id != view_id).map(|v| (v.id.clone(), v.layout, v.name.clone())).collect());
        let line = |mark: Sign, name: String, press: Box<dyn Fn()>| {
            let red = mark == Sign::Bin;
            let ink = move || if red { theme().destructive } else { theme().muted_foreground };
            let row = menu_row(press).gap(px(8.0)).child(sign(mark, 20.0, ink));
            row.child(plain(name).number_of_lines(1).text_color(move || if red { theme().destructive } else { theme().foreground }))
        };
        if copying.get() {
            let rows = others.into_iter().map(|(to, layout, name)| {
                let (id, view_id, done) = (id.clone(), view_id.clone(), done.clone());
                line(Sign::Layout(layout), name, Box::new(move || {
                    copy_settings(&id, &view_id, &to);
                    done();
                }))
                .into_element()
            });
            let rows: Vec<AnyElement> = rows.collect();
            return Some(view().child(back("Copy settings to", move || copying.set(false))).child(rows));
        }
        let more = !others.is_empty();
        let (rename, twin, gone) = ((id.clone(), view_id.clone()), (id.clone(), view_id.clone()), (id, view_id));
        let (a, b, c) = (done.clone(), done.clone(), done);
        Some(
            view()
                .child(line(Sign::Pencil, "Rename".into(), Box::new(move || {
                    open(&rename.0, &rename.1);
                    asked.next.set(true);
                    a();
                })))
                .child(line(Sign::Copy, "Duplicate".into(), Box::new(move || {
                    b();
                    duplicate(&twin.0, &twin.1, asked);
                })))
                .child(more.then(|| line(Sign::Settings, "Copy settings to…".into(), Box::new(move || copying.set(true)))))
                .child(more.then(|| line(Sign::Bin, "Delete".into(), Box::new(move || {
                    c();
                    remove(&gone.0, &gone.1);
                })))),
        )
    })
}

/// The top of a menu's page that another one led to: its name, and the way back.
pub(crate) fn back(name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .accessibility_label(format!("Back from {name}"))
        .flex_row()
        .items_center()
        .gap(px(4.0))
        .h(pick_line)
        .px(px(2.0))
        .mb(px(4.0))
        .on_press(press)
        .child(sign(Sign::Left, 20.0, || theme().muted_foreground))
        .child(plain(name).font_weight(FontWeight::SEMIBOLD))
}
