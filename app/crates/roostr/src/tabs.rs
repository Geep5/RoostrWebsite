//! The tabs over the page: pressed to show, dragged to reorder, closed with ×, the middle
//! button or their menu.

use std::time::Duration;

use nsh_base::{context_menu, theme};
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::nav::Route;

use crate::motion::{button, AWAY, MENU, Moves, curtain, glide, grown};
use crate::live::{act, computed, peek, read};
use crate::more::item;
use crate::shell::{here_fill, icon, listed, token, tool, touch};
use crate::strip::Strip;
use crate::tips::tip;

pub(crate) fn label(route: &Route, s: &State) -> (String, String) {
    match route.object_id() {
        Some(id) => match s.store.space(id) {
            Some(space) => (space.icon.clone(), space.name.clone()),
            None => {
                let (sign, name) = listed(id, s);
                // A task's tick, in the place of its icon.
                let task = s.store.summary(id).filter(|o| s.store.layout_of(&o.type_key) == "task");
                let tick = task.map(|o| if o.done == Some(true) { "☑" } else { "☐" });
                (tick.map_or(sign, str::to_owned), name)
            }
        },
        None if matches!(route, Route::Graph { .. }) => ("⌬".to_owned(), "Graph".to_owned()),
        None => (String::new(), route.title(None)),
    }
}

#[derive(Clone, PartialEq)]
struct Tab {
    uid: u64,
    at: usize,
    shown: bool,
    label: (String, String),
    object: Option<String>,
}

/// Runs `f` with where tab `uid` is now.
pub(crate) fn at(uid: u64, f: impl FnOnce(&mut State, usize)) {
    act(|s| {
        if let Some(at) = s.nav.tabs().iter().position(|t| t.uid == uid) {
            f(s, at);
        }
    });
}

/// The tab picked shows.
pub(crate) fn pick(uid: u64) {
    if peek(|s| s.nav.tabs().get(s.nav.active_index()).is_none_or(|t| t.uid != uid)) {
        crate::sound::play(crate::sound::Cue::Go);
    }
    at(uid, |s, at| s.nav.activate(at, &mut s.ui));
}

/// Where this tab was before what it shows, if it was anywhere.
pub(crate) fn back() {
    if peek(|s| s.nav.can_go_back()) {
        crate::sound::play(crate::sound::Cue::Go);
        act(|s| s.nav.back(&mut s.ui));
    }
}

pub(crate) fn forward() {
    if peek(|s| s.nav.can_go_forward()) {
        crate::sound::play(crate::sound::Cue::Go);
        act(|s| s.nav.forward(&mut s.ui));
    }
}

pub(crate) fn close(uid: u64) {
    curtain();
    at(uid, |s, at| s.nav.close(at, &mut s.ui));
}

pub(crate) fn tabs() -> impl IntoElement {
    let tabs = computed(|| {
        read(|s| {
            let shown = s.nav.active_index();
            let tab = |(at, t): (usize, &roostr_core::nav::Tab)| Tab {
                uid: t.uid,
                at,
                shown: at == shown,
                label: label(&t.route, s),
                object: t.route.object_id().map(str::to_owned),
            };
            s.nav.tabs().iter().enumerate().map(tab).collect::<Vec<_>>()
        })
    });
    let step = |sign, name, can: fn(&State) -> bool, go: fn()| {
        view()
            .opacity(move || if read(can) { 1.0_f32 } else { 0.35 })
            .child(tool(sign, name, go))
    };
    let strip = Strip::new(computed(move || tabs.with(|t| t.iter().map(|t| t.uid).collect::<Vec<_>>())), 1, 4.0, || theme().accent);
    let put = |uid, to| at(uid, |s: &mut State, from| s.nav.move_tab(from, to, &mut s.ui));
    // Those there at first are; one opened later grows in.
    let opened = stored(false);
    spawn(async move {
        timer(Duration::from_millis(300)).await;
        opened.try_with(|o| *o = true);
    });
    let names = view().flex_row().gap(px(4.0)).pl(px(4.0)).child(highlight(tabs, strip)).child(each(tabs, |t| t.uid, move |tab, _| {
        let inside = view().child(one(tab, strip, put));
        strip.name(tab.with_untracked(|t| t.uid), if opened.get() { grown(inside) } else { inside })
    }));
    let names = strip.line(names, put);
    view()
        .flex_row()
        .items_center()
        .h(px(30.0))
        .child(step("‹", "Back", |s| s.nav.can_go_back(), back))
        .child(step("›", "Forward", |s| s.nav.can_go_forward(), forward))
        .child(scroll().horizontal().scrollbar(false).flex_1().child(names))
}

/// What is behind the tab shown: it glides to the next one. A tab has its own while they move.
fn highlight(tabs: Memo<Vec<Tab>>, strip: Strip<u64>) -> impl IntoElement {
    let to = computed(move || strip.place(&tabs.with(|t| t.iter().find(|t| t.shown).map(|t| t.uid))?));
    let (me, now) = (element_ref(), signal(None::<(f32, f32)>));
    effect(move || {
        let to = to.get();
        if to.is_some() && now.get_untracked() != to {
            if now.with_untracked(Option::is_some) && !untracked(|| strip.moving()) {
                me.animate_layout(glide());
            }
            now.set(to);
        }
    });
    view()
        .element_ref(&me)
        .absolute()
        .top_0()
        .bottom_0()
        .left(move || px(now.get().map_or(0.0, |n| n.0)))
        .w(move || px(now.get().map_or(0.0, |n| n.1)))
        .rounded(px(8.0))
        .pointer_events(PointerEvents::None)
        .bg(here_fill)
        .transition_opacity()
        .duration(120.0)
        .opacity(move || if strip.moving() { 0.0_f32 } else { 1.0 })
}

fn one(tab: ReadSignal<Tab>, strip: Strip<u64>, put: impl Fn(u64, usize) + 'static) -> impl IntoElement {
    let uid = tab.with_untracked(|t| t.uid);
    let shape = move || {
        view()
            .flex_row()
            .items_center()
            .gap(px(6.0))
            .h(px(28.0))
            .max_w(px(220.0))
            .px(px(10.0))
            .rounded(px(8.0))
            .child(icon(move || tab.with(|t| t.label.clone()), 14.0))
            .child(text(move || tab.with(|t| t.label.1.clone())).text_size(px(12.5)).number_of_lines(1).flex_shrink(1.0))
            .child(crate::tags::dot_of(move || tab.with(|t| t.object.clone())))
    };
    let preview = tab.with_untracked(|t| t.label.clone());
    let named = preview.1.clone();
    context_menu()
        .popup_class(MENU)
        .popup_starting_class(AWAY)
        .popup_ending_class(AWAY)
        .trigger(
            shape()
                .bg(move || if strip.moving() && !strip.lifted(&uid) && tab.with(|t| t.shown) { here_fill() } else { token("gutter").opacity(0.0) })
                .role(AccessibilityRole::Tab)
                .accessibility_state(move || AccessibilityState { selected: tab.with(|t| t.shown), ..Default::default() })
                .hover(|s| s.bg(|| theme().accent))
                .yields()
                .cursor_pointer()
                .on_press(move || pick(uid))
                .on_mouse_up(move |e: &MouseEvent| {
                    if e.button == Some(MouseButton::Middle) {
                        close(uid);
                    }
                })
                .map(|v| match untracked(touch) {
                    false => strip.pulled(uid, v, put),
                    true => {
                            v.drag_value(strip.carried(uid)).drag_preview(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(|| theme().accent)
                        .shadow_lg()
                        .child(icon(move || preview.clone(), 14.0))
                        .child(text(named).text_size(px(12.5)).number_of_lines(1)),
                )
                    }
                })
                .child(
                    button()
                        .accessibility_label("Close tab")
                        .tooltip(tip("Close tab"))
                        .on_press(move || close(uid))
                        .child(text("×").text_color(|| theme().muted_foreground)),
                )
        )
        .child(item("Close", move || close(uid)))
        .child(item("Close other tabs", move || {
            curtain();
            act(|s| {
                // The first tab always stays.
                for other in (1..s.nav.tabs().len()).rev() {
                    if s.nav.tabs()[other].uid != uid {
                        s.nav.close(other, &mut s.ui);
                    }
                }
            });
        }))
}
