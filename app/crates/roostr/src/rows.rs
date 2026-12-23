//! The rows picked in a table and what can be done with them: from the bar over the table, and
//! from a row's right-click menu.

use std::collections::HashMap;
use std::rc::Rc;

use nsh_base::{button, theme};
use nsh_core::keymap::Modifiers;
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, PressEvent};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{relation_emoji, type_glyph};
use roostr_core::protected::blockers_for;
use roostr_core::relations::{is_reserved_key, object_space_id, space_relations};
use roostr_core::types::RelationDef;
use roostr_props::rows::row_label;
use roostr_rt::Task;
use roostr_views::bulk;
use roostr_views::query::{remove_members, row_name};

use crate::chat::panel;
use crate::live::{act, peek};
use crate::props::{Bulk, Cell, Pick, editor, faint, menu_row, picks, plain, popped};
use crate::settings::says;
use crate::table::{Shown, open, tick_box};

/// The rows picked, in the order they were.
#[derive(Clone, Copy)]
pub(crate) struct Picked {
    ids: Signal<Vec<String>>,
    /// The row picked last: where a press with Shift reaches from.
    from: Signal<String>,
}

impl Picked {
    pub(crate) fn new() -> Self {
        Self { ids: signal(Vec::new()), from: signal(String::new()) }
    }

    pub(crate) fn has(self, id: &str) -> bool {
        self.ids.with(|p| p.iter().any(|i| i == id))
    }

    pub(crate) fn any(self) -> bool {
        self.ids.with(|p| !p.is_empty())
    }

    pub(crate) fn none(self) {
        if untracked(|| self.any()) {
            self.ids.set(Vec::new());
        }
    }

    /// Picks those a box was dragged over: a press with Shift reaches from the first.
    pub(crate) fn boxed(self, ids: Vec<String>) {
        self.from.set(ids.first().cloned().unwrap_or_default());
        self.only(ids);
    }

    /// Picks these and no others.
    fn only(self, ids: Vec<String>) {
        if self.ids.with_untracked(|p| *p != ids) {
            self.ids.set(ids);
        }
    }

    fn flip(self, id: &str) {
        self.from.set(id.to_owned());
        self.ids.update(|p| match p.iter().position(|i| i == id) {
            Some(at) => drop(p.remove(at)),
            None => p.push(id.to_owned()),
        });
    }

    /// Picks the rows from the one picked last to `id`.
    fn reach(self, id: &str, shown: Signal<Shown>) {
        let ids = shown.with_untracked(|s| {
            let at = |id: &str| s.0.loaded.rows.iter().position(|r| r.id == id);
            let (from, to) = (at(&self.from.get_untracked())?, at(id)?);
            Some(s.0.loaded.rows[from.min(to)..=from.max(to)].iter().map(|r| r.id.clone()).collect())
        });
        match ids {
            Some(ids) => self.only(ids),
            None => self.flip(id),
        }
    }

    /// A press on the row `id` with Command picks it, with Shift those up to it. False for a
    /// press without: it does what it is on.
    pub(crate) fn held(self, id: &str, keys: Modifiers, shown: Signal<Shown>) -> bool {
        if keys.shift {
            self.reach(id, shown);
        } else if keys.cmd || keys.ctrl {
            self.flip(id);
        }
        keys.shift || keys.cmd || keys.ctrl
    }

    /// A press on the row `id` itself: it lets go of the rows picked, or opens this one.
    pub(crate) fn press(self, id: &str, keys: Modifiers, shown: Signal<Shown>) {
        if self.held(id, keys, shown) {
            return;
        }
        if untracked(|| self.any()) {
            self.none();
        } else {
            open(id.to_owned());
        }
    }
}

/// The menu a right-click opens: on the rows picked, or on the one it was on.
#[derive(Clone, Copy)]
pub(crate) struct Menu {
    pub picked: Picked,
    at: Signal<Option<Point<Points>>>,
}

impl Menu {
    pub(crate) fn new(picked: Picked) -> Self {
        Self { picked, at: signal(None) }
    }

    pub(crate) fn open(self, id: &str, at: Point<Points>) {
        if !untracked(|| self.picked.has(id)) {
            self.picked.only(vec![id.to_owned()]);
        }
        self.at.set(Some(at));
    }

    /// Where it shows. `holds`: the view is a collection, whose rows can be taken out of it.
    pub(crate) fn shown(self, view_id: Rc<str>, holds: bool) -> impl IntoElement {
        let Self { picked, at } = self;
        dynamic(move || {
            let point = at.get()?;
            let bounds = Bounds { origin: point, size: Size { width: px(1.0), height: px(1.0) } };
            let id = view_id.clone();
            Some(untracked(|| {
                overlay()
                    .anchor_bounds(move || bounds)
                    .placement(Placement::Bottom)
                    .align(Align::Start)
                    .on_press_outside(move |_: &Point<Points>| at.set(None))
                    .on_cancel(move || at.set(None))
                    .child(panel().min_w(px(230.0)).child(menu(id, picked, holds, Rc::new(move || at.set(None)))))
            }))
        })
    }
}

/// A row's box: shown on a picked row, and on the one under the pointer.
pub(crate) fn pick_box(id: String, name: String, picked: Picked, shown: Signal<Shown>) -> View {
    let of = id.clone();
    let on = computed(move || picked.has(&of));
    spot(format!("Pick {name}"))
        .group()
        .items_center()
        .justify_center()
        .on_press(move |e: &PressEvent| {
            if !picked.held(&id, e.modifiers, shown) {
                picked.flip(&id);
            }
        })
        .child(
            view()
                .opacity(move || if on.get() { 1.0_f32 } else { 0.25 })
                .group_hover(|s| s.opacity(1.0))
                .child(tick_box(move || on.get())),
        )
}

/// All of a cell, as something to press. A button would not say which keys were held.
pub(crate) fn spot(label: impl Into<SharedString>) -> View {
    view().flex_1().h_full().role(AccessibilityRole::Button).label(label.into())
}

/// Runs `task` to its end whether or not what asked for it stays; its answer comes while it does.
pub(crate) fn finished<T: 'static>(task: Task<anyhow::Result<T>>) -> impl Future<Output = anyhow::Result<T>> {
    let (tell, told) = futures::channel::oneshot::channel();
    act(|s| {
        s.rt.spawn(async move |_| {
            let _ = tell.send(task.await);
        })
        .detach();
    });
    async move { told.await? }
}

/// Which list of the menu shows.
#[derive(Clone, PartialEq)]
enum At {
    Top,
    Types,
    Properties,
    Edit(Rc<RelationDef>),
    Collections,
}

/// The bar over the table while rows are picked.
pub(crate) fn bar(view_id: Rc<str>, picked: Picked, holds: bool) -> impl IntoElement {
    let open = signal(false);
    let count = move || SharedString::from(format!("{} picked", picked.ids.with(Vec::len)));
    let sign = view()
        .px(px(10.0))
        .h(px(26.0))
        .justify_center()
        .rounded(px(7.0))
        .bg(|| theme().muted)
        .child(plain("Change…"));
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .child(plain(count))
        .child(popped(open, sign, move || menu(view_id.clone(), picked, holds, Rc::new(move || open.set(false)))))
        .child(
            button()
                .accessibility_label("Pick none")
                .tooltip(crate::tips::tip("Pick none"))
                .on_press(move || picked.none())
                .child(text("×").text_color(|| theme().muted_foreground)),
        )
}

fn menu(view_id: Rc<str>, picked: Picked, holds: bool, close: Rc<dyn Fn()>) -> impl IntoElement {
    let ids: Rc<Vec<String>> = Rc::new(picked.ids.get_untracked());
    let space = peek(|s| s.store.object(&view_id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default());
    let at = signal(At::Top);
    let trouble = signal(String::new());
    // What Roostr or a query relies on can't go to the bin.
    let blocked = signal(HashMap::<String, String>::new());
    let asked = act(|s| blockers_for(&ids, s));
    spawn(async move {
        if let Ok(why) = asked.await {
            blocked.set(why);
        }
    });
    let done = close.clone();
    // Does it, then lets go of the rows.
    let finish = Rc::new(move |task: Task<anyhow::Result<()>>| {
        let done = done.clone();
        Owner::detached().run(|| {
            spawn(async move {
                match task.await {
                    Ok(()) => {
                        picked.none();
                        done();
                    }
                    Err(why) => trouble.set(why.to_string()),
                }
            })
        });
    });
    let body = dynamic(move || {
        let (ids, space, finish) = (ids.clone(), space.clone(), finish.clone());
        Some(match at.get() {
            At::Top => top(view_id.clone(), ids, holds, at, blocked, finish, close.clone()).into_element(),
            At::Types => {
                let types = move |q: &str| {
                    peek(|s| {
                        let here = s.store.types.iter().filter(|t| t.space.is_empty() || t.space == space);
                        here.filter(|t| t.name.to_lowercase().contains(q)).map(|t| Pick {
                            id: t.key.clone(),
                            icon: if t.icon.is_empty() { type_glyph(&s.store, &t.key, &space) } else { t.icon.clone() },
                            name: if t.name.is_empty() { t.key.clone() } else { t.name.clone() },
                            color: None,
                            chosen: false,
                        }).collect()
                    })
                };
                picks(types, move |p| finish(peek(|s| bulk::retype(ids.to_vec(), p.id, s))), None).into_element()
            }
            At::Properties => {
                let named = space.clone();
                let relations = move || -> Vec<RelationDef> {
                    let fits = |r: &&RelationDef| !r.hidden && !r.read_only && !is_reserved_key(&r.key);
                    peek(|s| space_relations(&s.store.relations, &space).into_iter().filter(fits).cloned().collect())
                };
                let every = relations.clone();
                let all = move |q: &str| {
                    let icon = |r: &RelationDef| peek(|s| relation_emoji(&s.store, r, None, &named)).unwrap_or_default();
                    let hits = every().into_iter().filter(|r| row_label(r).to_lowercase().contains(q));
                    hits.map(|r| Pick { id: r.id.clone(), icon: icon(&r), name: row_label(&r), color: None, chosen: false }).collect()
                };
                let pick = move |p: Pick| {
                    if let Some(rel) = relations().into_iter().find(|r| r.id == p.id) {
                        at.set(At::Edit(Rc::new(rel)));
                    }
                };
                picks(all, pick, None).into_element()
            }
            At::Edit(rel) => edit(ids, rel, at, trouble).into_element(),
            At::Collections => {
                let of = ids.clone();
                let all = move |q: &str| {
                    let found = peek(|s| bulk::collections(&space, &of, s));
                    let hits = found.into_iter().filter(|r| row_name(r).to_lowercase().contains(q));
                    hits.map(|r| Pick { icon: "🗂️".into(), name: row_name(&r), id: r.id, color: None, chosen: false }).collect()
                };
                picks(all, move |p| finish(peek(|s| bulk::add_to(p.id, ids.to_vec(), s))), None).into_element()
            }
        })
    });
    view().p(px(4.0)).child(body).child(says(trouble, true))
}

fn top(
    view_id: Rc<str>,
    ids: Rc<Vec<String>>,
    holds: bool,
    at: Signal<At>,
    blocked: Signal<HashMap<String, String>>,
    finish: Rc<impl Fn(Task<anyhow::Result<()>>) + 'static>,
    close: Rc<dyn Fn()>,
) -> impl IntoElement {
    let many = if ids.len() > 1 { format!(" ({})", ids.len()) } else { String::new() };
    let named = |name: &str| plain(format!("{name}{many}"));
    let (here, tabs) = (ids.clone(), ids.clone());
    let shut = close.clone();
    let opened = (ids.len() == 1).then(|| {
        menu_row(move || {
            let id = here[0].clone();
            shut();
            act(|s| navigate(Route::Object(id), s));
        })
        .child(plain("Open"))
    });
    let goes = |to: At| move || at.set(to.clone());
    let taken = {
        let (ids, finish) = (ids.clone(), finish.clone());
        holds.then(|| {
            menu_row(move || {
                let task = act(|s| remove_members(&view_id, &ids, s));
                finish(peek(|s| s.rt.spawn(async move |_| task.await.map(|_| ()))));
            })
            .child(named("Remove from this collection"))
        })
    };
    let bin = dynamic(move || {
        let (blocked, finish) = (blocked.get(), finish.clone());
        let free: Vec<String> = ids.iter().filter(|id| !blocked.contains_key(*id)).cloned().collect();
        if free.is_empty() {
            let why = blocked.into_values().next().unwrap_or_default();
            return Some(plain(format!("Can't delete: {why}")).p(px(8.0)).max_w(px(260.0)).into_element());
        }
        let kept = if blocked.is_empty() { String::new() } else { format!(", {} protected kept", blocked.len()) };
        let label = if free.len() > 1 || !kept.is_empty() { format!("Move to bin ({}{kept})", free.len()) } else { "Move to bin".into() };
        Some(
            menu_row(move || finish(peek(|s| bulk::to_bin(free.clone(), s))))
                .child(plain(label).text_color(|| theme().destructive))
                .into_element(),
        )
    });
    view()
        .child(opened)
        .child(
            menu_row(move || {
                close();
                act(|s| {
                    for id in tabs.iter() {
                        s.nav.open_tab(Route::Object(id.clone()), true, &mut s.ui);
                    }
                });
            })
            .child(named("Open in new tab")),
        )
        .child(menu_row(goes(At::Types)).child(named("Change type")))
        .child(menu_row(goes(At::Properties)).child(named("Edit a property")))
        .child(menu_row(goes(At::Collections)).child(named("Add to a collection")))
        .child(taken)
        .child(view().h(px(1.0)).my(px(4.0)).bg(|| theme().border))
        .child(bin)
}

/// One property of every picked row, changed at once.
fn edit(ids: Rc<Vec<String>>, rel: Rc<RelationDef>, at: Signal<At>, trouble: Signal<String>) -> impl IntoElement {
    let shared = signal(None);
    let ready = signal(false);
    let (asked, of) = (peek(|s| bulk::fields_of(&ids, s)), rel.clone());
    spawn(async move {
        match asked.await {
            Ok(fields) => {
                shared.set(bulk::shared(&of, &fields));
                ready.set(true);
            }
            Err(why) => trouble.set(why.to_string()),
        }
    });
    let back = menu_row(move || at.set(At::Properties)).child(plain(format!("‹ {}", row_label(&rel))));
    let cell = Cell {
        object: ids[0].as_str().into(),
        rel,
        locked: false,
        opened: false,
        bulk: Some(Bulk { ids, shared, trouble }),
    };
    view().child(back).child(view().px(px(10.0)).py(px(6.0)).child(dynamic(move || {
        Some(if ready.get() { untracked(|| editor(cell.clone())) } else { faint("Loading…").into_element() })
    })))
}
