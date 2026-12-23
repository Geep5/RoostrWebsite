//! What can be done with the object shown: its ⋯ menu.

use nsh_base::{menu, menu_item, menu_separator, theme};
use nsh_core::prelude::*;
use roostr_core::cover::can_have_cover;
use roostr_core::nav::{Route, navigate};
use roostr_core::protected::blockers_for;
use roostr_core::{api, create, pins};

use crate::live::{act, peek, read};
use crate::shell::menu_line;

pub(crate) fn item(label: impl IntoReactive<SharedString>, on_select: impl Fn() + 'static) -> nsh_base::MenuItemElement {
    menu_item()
        .on_select(on_select)
        .min_h(menu_line)
        .justify_center()
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .focus(|s| s.bg(|| theme().accent))
        .child(text(label).text_size(px(13.0)).text_color(|| theme().popover_foreground))
}

pub(crate) fn rule() -> impl IntoElement {
    menu_separator().h(px(1.0)).my(px(4.0)).bg(|| theme().border)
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
    let (tab, pin, copy, link, twin, bin) =
        (id.clone(), id.clone(), id.clone(), id.clone(), id.clone(), id.clone());
    let covers = peek(|s| s.store.object(&id).is_some_and(|o| can_have_cover(&o)));
    let (graph, cover) = (id.clone(), id.clone());
    menu()
        .offset(px(4.0))
        .popup_class("min-w-52 rounded-lg border border-border bg-popover p-1 shadow-lg")
        .accessibility_label("More")
        .trigger(
            view()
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
        .child(item(move || SharedString::from(if pinned.get() { "Unpin from space" } else { "Pin to space" }), move || {
            act(|s| {
                let space = s.store.summary(&pin).and_then(|o| pins::space_of(&s.store, &o.channel_id));
                if let Some(space) = space {
                    pins::set_pinned(&pin, &space, !pinned.get_untracked(), s).detach_and_log_err(&s.rt);
                }
            });
        }))
        .child(item("Show in graph", move || {
            let focus = Some(graph.clone());
            act(|s| navigate(Route::Graph { focus }, s));
        }))
        .child(covers.then(|| item("Cover", move || crate::cover::ask(&cover))))
        .child(item("Duplicate", move || act(|s| create::duplicate(&twin, s))))
        .child(rule())
        .child(item("Copy link", move || {
            let _ = set_clipboard_text(format!("https://roostr.space/app/object/{link}"));
        }))
        .child(item("Copy ID", move || {
            let _ = set_clipboard_text(copy.clone());
        }))
        .child(rule())
        .child(dynamic(move || {
            let why = blocked.get();
            if !why.is_empty() {
                let why = text(why).text_size(px(12.0)).px(px(10.0)).py(px(6.0)).max_w(px(230.0));
                return why.text_color(|| theme().muted_foreground).into_element();
            }
            let id = bin.clone();
            menu_item()
                .on_select(move || to_bin(&id))
                .min_h(menu_line)
                .justify_center()
                .px(px(10.0))
                .py(px(6.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().accent))
                .focus(|s| s.bg(|| theme().accent))
                .child(text("Move to bin").text_size(px(13.0)).text_color(|| theme().destructive))
                .into_element()
        }))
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
