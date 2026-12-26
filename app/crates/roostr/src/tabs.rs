//! The tabs over the page: pressed to show, dragged to reorder, closed with ×, the middle
//! button or their menu.

use nsh_base::{button, context_menu, theme};
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::nav::Route;

use crate::motion::{AWAY, MENU, Moves};
use crate::live::{act, computed, read};
use crate::more::item;
use crate::shell::{here_fill, icon, listed, token, tool};
use crate::tips::tip;

/// The tab a drag carries.
struct Carried(u64);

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
}

/// Runs `f` with where tab `uid` is now.
pub(crate) fn at(uid: u64, f: impl FnOnce(&mut State, usize)) {
    act(|s| {
        if let Some(at) = s.nav.tabs().iter().position(|t| t.uid == uid) {
            f(s, at);
        }
    });
}

pub(crate) fn close(uid: u64) {
    at(uid, |s, at| s.nav.close(at, &mut s.ui));
}

pub(crate) fn tabs() -> impl IntoElement {
    let tabs = computed(|| {
        read(|s| {
            let shown = s.nav.active_index();
            let tab = |(at, t): (usize, &roostr_core::nav::Tab)| Tab { uid: t.uid, at, shown: at == shown, label: label(&t.route, s) };
            s.nav.tabs().iter().enumerate().map(tab).collect::<Vec<_>>()
        })
    });
    let step = |sign, name, can: fn(&State) -> bool, go: fn(&mut State)| {
        view()
            .opacity(move || if read(can) { 1.0_f32 } else { 0.35 })
            .child(tool(sign, name, move || act(go)))
    };
    view()
        .flex_row()
        .items_center()
        .h(px(30.0))
        .child(step("‹", "Back", |s| s.nav.can_go_back(), |s| s.nav.back(&mut s.ui)))
        .child(step("›", "Forward", |s| s.nav.can_go_forward(), |s| s.nav.forward(&mut s.ui)))
        .child(scroll().horizontal().flex_1().child(view().flex_row().gap(px(4.0)).pl(px(4.0)).child(each(tabs, |t| t.uid, |tab, _| one(tab)))))
}

fn one(tab: ReadSignal<Tab>) -> impl IntoElement {
    let uid = tab.with_untracked(|t| t.uid);
    // The side a tab dragged over this one lands on.
    let side = signal(None::<bool>);
    let after = |e: &DragEvent| e.position.x.0 > e.size.width.0 / 2.0;
    let edge = move |right: bool| {
        view()
            .absolute()
            .top(px(4.0))
            .bottom(px(4.0))
            .w(px(2.0))
            .rounded(px(1.0))
            .bg(|| theme().primary)
            .opacity(move || if side.get() == Some(right) { 1.0_f32 } else { 0.0 })
    };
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
    };
    let preview = tab.with_untracked(|t| t.label.clone());
    let named = preview.1.clone();
    context_menu()
        .popup_class(MENU)
        .popup_starting_class(AWAY)
        .popup_ending_class(AWAY)
        .trigger(
            shape()
                .bg(move || if tab.with(|t| t.shown) { here_fill() } else { token("gutter") })
                .role(AccessibilityRole::Tab)
                .accessibility_state(move || AccessibilityState { selected: tab.with(|t| t.shown), ..Default::default() })
                .hover(|s| s.bg(|| theme().accent))
                .yields()
                .on_press(move || at(uid, |s, at| s.nav.activate(at, &mut s.ui)))
                .on_mouse_up(move |e: &MouseEvent| {
                    if e.button == Some(MouseButton::Middle) {
                        close(uid);
                    }
                })
                .drag_value(DragValue::new(Carried(uid)))
                .drag_preview(
                    view()
                        .flex_row()
                        .items_center()
                        .gap(px(6.0))
                        .h(px(28.0))
                        .px(px(10.0))
                        .rounded(px(8.0))
                        .bg(|| theme().accent)
                        .child(icon(move || preview.clone(), 14.0))
                        .child(text(named).text_size(px(12.5)).number_of_lines(1)),
                )
                .can_drop(move |v: &DragValue| v.downcast_ref::<Carried>().is_some_and(|c| c.0 != uid))
                .on_drag_over(move |e: &DragEvent| {
                    if side.get_untracked() != Some(after(e)) {
                        side.set(Some(after(e)));
                    }
                })
                .on_drag_leave(move |_: &DragEvent| side.set(None))
                .on_drop(move |e: &DragEvent| {
                    side.set(None);
                    let (Some(carried), right) = (e.value.downcast_ref::<Carried>(), after(e)) else { return };
                    at(carried.0, |s, from| {
                        let Some(to) = s.nav.tabs().iter().position(|t| t.uid == uid) else { return };
                        // Taken out first, what was after it moves up one.
                        let to = to + usize::from(right) - usize::from(from < to + usize::from(right));
                        s.nav.move_tab(from, to, &mut s.ui);
                    });
                })
                .child(
                    button()
                        .accessibility_label("Close tab")
                        .tooltip(tip("Close tab"))
                        .on_press(move || close(uid))
                        .child(text("×").text_color(|| theme().muted_foreground)),
                )
                .child(edge(false).left(px(-1.0)))
                .child(edge(true).right(px(-1.0))),
        )
        .child(item("Close", move || close(uid)))
        .child(item("Close other tabs", move || {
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
