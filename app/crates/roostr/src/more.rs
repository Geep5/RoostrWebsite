//! What can be done with the object shown: its ⋯ menu.

use nsh_base::{menu, menu_item, menu_separator, theme};
use nsh_core::prelude::*;
use roostr_core::cover::can_have_cover;
use roostr_core::nav::{Route, navigate};
use roostr_core::protected::blockers_for;
use roostr_core::relations::object_space_id;
use roostr_core::types::{QueryRow, RelationDef};
use roostr_core::{State, api, create, pins};
use roostr_rt::Task;
use roostr_views::bulk;
use roostr_views::query::{row_icon, row_name};

use crate::motion::{AWAY, MENU};
use crate::live::{act, computed, peek, read};
use crate::property::delete_property;
use crate::props::{Pick, picks, popped, types_of};
use crate::settings::{hint, says};
use crate::shell::{is_phone, menu_line, words};

pub(crate) fn item(label: impl IntoReactive<SharedString>, on_select: impl Fn() + 'static) -> nsh_base::MenuItemElement {
    menu_item()
        .cursor_pointer()
        .on_select(on_select)
        .min_h(menu_line)
        .justify_center()
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .focus(|s| s.bg(|| theme().accent))
        .child(text(label).text_size(|| words(13.0)).text_color(|| theme().popover_foreground))
}

pub(crate) fn rule() -> impl IntoElement {
    menu_separator().h(px(1.0)).my(px(4.0)).bg(|| theme().border)
}

/// What was chosen in the menu and needs more: it is asked for in a list under the ⋯.
#[derive(Clone, Copy, PartialEq)]
enum Ask {
    Collection,
    Type,
    DeleteProperty,
}

/// What an object lets be done with it.
#[derive(Clone, Default, PartialEq)]
struct Can {
    cover: bool,
    /// Pinned, copied, put in a collection: an object of a space, not a space or a property.
    thing: bool,
    retype: bool,
    bin: bool,
    /// It is this property.
    property: Option<RelationDef>,
}

fn can(id: &str, s: &State) -> Can {
    if let Some(rel) = s.store.relations.iter().find(|r| r.id == id) {
        return Can { bin: true, property: Some(rel.clone()), ..Can::default() };
    }
    if s.store.space(id).is_some() {
        return Can::default();
    }
    let kind = s.store.summary(id).map(|o| o.type_key.as_str()).unwrap_or_default();
    Can {
        cover: s.store.object(id).is_some_and(|o| can_have_cover(&o)),
        thing: true,
        // A view holds its columns and filters, a type its key: neither can become a page.
        retype: !matches!(kind, "" | "query" | "collection" | "set" | "type"),
        bin: true,
        property: None,
    }
}

pub(crate) fn more(id: String) -> impl IntoElement {
    let of = id.clone();
    let pinned = computed(move || {
        read(|s| {
            let space = pins::space_of(&s.store, &s.store.summary(&of)?.channel_id)?;
            Some(space.pinned_ids.contains(&of))
        })
        .unwrap_or(false)
    });
    // Deleting a type or a property in use would take it from what uses it.
    let blocked = signal(String::new());
    let asked = act(|s| blockers_for(std::slice::from_ref(&id), s));
    let of = id.clone();
    spawn(async move {
        if let Ok(why) = asked.await
            && let Some(why) = why.get(&of)
        {
            blocked.set(why.clone());
        }
    });
    let of = id.clone();
    // The lists of objects and properties can come after the page.
    let can = computed(move || read(|s| can(&of, s)));
    let ask = signal(Ask::Type);
    let asking = signal(false);
    let asks = move |what: Ask| {
        move || {
            ask.set(what);
            asking.set(true);
        }
    };
    let (tab, pin, copy, link, twin, bin) =
        (id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let (graph, cover) = (id.clone(), id.clone());
    let menu = menu()
        .offset(px(4.0))
        .popup_class(format!("{MENU} min-w-52 origin-top-right"))
        .popup_starting_class(AWAY)
        .popup_ending_class(AWAY)
        .accessibility_label("More")
        .trigger(
            view()
                .cursor_pointer()
                .tooltip(crate::tips::tip("More"))
                .size(px(28.0))
                .items_center()
                .justify_center()
                .rounded(px(7.0))
                .hover(|s| s.bg(|| theme().accent))
                .child(text("⋯").text_size(px(17.0)).text_color(|| theme().muted_foreground)),
        )
        .child(item("Open in new tab", move || {
            let route = Route::Object(tab.clone());
            act(|s| s.nav.open_tab(route, true, &mut s.ui));
        }))
        .child(when(move || can.with(|c| c.thing), move || {
            let pin = pin.clone();
            item(move || SharedString::from(if pinned.get() { "Unpin from space" } else { "Pin to space" }), move || {
                act(|s| {
                    let space = s.store.summary(&pin).and_then(|o| pins::space_of(&s.store, &o.channel_id));
                    if let Some(space) = space {
                        pins::set_pinned(&pin, &space, !pinned.get_untracked(), s).detach_and_log_err(&s.rt);
                    }
                });
            })
        }))
        .child(item("Show in graph", move || {
            let focus = Some(graph.clone());
            act(|s| navigate(Route::Graph { focus }, s));
        }))
        .child(when(move || can.with(|c| c.cover), move || {
            let cover = cover.clone();
            item("Cover", move || crate::cover::ask(&cover))
        }))
        .child(when(move || can.with(|c| c.thing), move || item("Add to collection…", asks(Ask::Collection))))
        .child(when(move || can.with(|c| c.retype), move || item("Change type…", asks(Ask::Type))))
        .child(when(move || can.with(|c| c.thing), move || {
            let twin = twin.clone();
            item("Duplicate", move || act(|s| create::duplicate(&twin, s)))
        }))
        .child(rule())
        .child(item("Copy link", move || {
            let _ = set_clipboard_text(format!("https://roostr.space/app/object/{link}"));
        }))
        .child(item("Copy ID", move || {
            let _ = set_clipboard_text(copy.clone());
        }))
        .child(when(move || can.with(|c| c.bin), rule))
        .child(dynamic(move || {
            if !can.with(|c| c.bin) {
                return None;
            }
            let why = blocked.get();
            if !why.is_empty() {
                let why = text(format!("🔒 Can't delete: {why}")).text_size(|| words(12.0)).px(px(10.0)).py(px(6.0)).max_w(px(230.0));
                return Some(why.text_color(|| theme().muted_foreground).into_element());
            }
            Some(match can.with(|c| c.property.is_some()) {
                true => gone("Delete property…", asks(Ask::DeleteProperty)).into_element(),
                false => {
                    let id = bin.clone();
                    gone("Move to bin", move || to_bin(&id)).into_element()
                }
            })
        }))
        // On a phone it is a sheet: its last item stands clear of the home indicator.
        .child(view().h(|| if is_phone() { safe_area().bottom } else { px(0.0) }));
    // The lists open where the menu was.
    let anchor = view().absolute().right(px(0.0)).bottom(px(0.0)).w(px(1.0));
    view().child(menu).child(anchor.child(popped(asking, view(), move || {
        let id = id.clone();
        let close = move || {
            let _ = asking.try_set(false);
        };
        match ask.get_untracked() {
            Ask::Collection => collections(id, close).into_element(),
            Ask::Type => types(id, close).into_element(),
            Ask::DeleteProperty => match can.with_untracked(|c| c.property.clone()) {
                Some(rel) => delete_property(rel, close).into_element(),
                None => view().into_element(),
            },
        }
    })))
}

/// An item that takes something away.
fn gone(name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    menu_item()
        .cursor_pointer()
        .on_select(press)
        .min_h(menu_line)
        .justify_center()
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .focus(|s| s.bg(|| theme().accent))
        .child(text(name).text_size(|| words(13.0)).text_color(|| theme().destructive))
}

/// Runs what a list was for and closes it, or says there why it failed.
fn finish(task: Task<anyhow::Result<()>>, trouble: Signal<String>, close: impl Fn() + 'static) {
    trouble.set(String::new());
    Owner::detached().run(|| {
        spawn(async move {
            match task.await {
                Ok(()) => close(),
                Err(why) => drop(trouble.try_set(why.to_string())),
            }
        })
    });
}

fn space_of(id: &str) -> String {
    peek(|s| s.store.object(id).map(|o| object_space_id(&s.store, &o.fields))).unwrap_or_default()
}

fn collections(id: String, close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let trouble = signal(String::new());
    let (space, ids) = (space_of(&id), vec![id]);
    let of = ids.clone();
    let found = computed(move || read(|s| bulk::collections(&space, &of, s)));
    let all = move |q: &str| {
        let pick = |r: &QueryRow| Pick { id: r.id.clone(), icon: peek(|s| row_icon(s, r)), name: row_name(r), color: None, chosen: false };
        found.with(|rows| rows.iter().map(pick).filter(|p| p.name.to_lowercase().contains(q)).collect())
    };
    let pick = move |p: Pick| finish(peek(|s| bulk::add_to(p.id, ids.clone(), s)), trouble, close.clone());
    view()
        .child(picks(all, pick, None))
        .child(when(move || found.with(Vec::is_empty), || view().p(px(8.0)).child(hint("No collections in this space."))))
        .child(says(trouble, true))
}

fn types(id: String, close: impl Fn() + Clone + 'static) -> impl IntoElement {
    let trouble = signal(String::new());
    let space = space_of(&id);
    let now = peek(|s| s.store.object(&id).map(|o| o.type_key.clone())).unwrap_or_default();
    let all = move |q: &str| types_of(&space, q).into_iter().filter(|t| t.1 != now).map(|t| t.2).collect();
    let pick = move |p: Pick| finish(peek(|s| bulk::retype(vec![id.clone()], p.id, s)), trouble, close.clone());
    view().child(picks(all, pick, None)).child(says(trouble, true))
}

fn to_bin(id: &str) {
    let gone = act(|s| api::note::delete(id, s));
    let was = peek(|s| s.nav.route().clone());
    spawn(async move {
        match gone.await {
            // Unless the reader went on already.
            Ok(_) if peek(|s| *s.nav.route() == was) => act(|s| navigate(Route::Home, s)),
            Ok(_) => {}
            Err(why) => log::error!("move to bin: {why:#}"),
        }
    });
}
