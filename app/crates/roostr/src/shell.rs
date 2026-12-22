//! The window: spaces, the open space's pins, its tabs, and the page shown.

use nsh_base::{button, theme};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_core::nav::Route;
use roostr_core::objects::{is_image_icon, object_icon};
use roostr_core::{Connection, State};

use crate::boot::Stage;
use crate::live::{act, read};
use crate::palette::{self, Palette};
use crate::{chat, page, props};

pub(crate) fn shell() -> impl IntoElement {
    let ready = computed(|| read(|s| s.store.loaded && !s.nav.space().is_empty()));
    view()
        .flex_1()
        .bg(|| token("gutter"))
        .text_color(|| theme().foreground)
        .child(
            when(ready, || {
                // Roostr Ext's side panel has its own header over the chat it frames.
                when(|| read(roostr_core::launch::chat_alone), chat_alone)
                    .otherwise(|| when(is_phone, crate::phone::phone).otherwise(workspace))
            })
            .otherwise(opening),
        )
        .child(palette::palette())
}

/// A phone, or a window as narrow as one (Roostr Ext's side panel).
pub(crate) fn is_phone() -> bool {
    window().width < px(720.0)
}

pub(crate) fn token(name: &str) -> AdaptiveColor {
    let theme = theme();
    theme.color(name).unwrap_or(theme.background)
}

fn opening() -> impl IntoElement {
    view().flex_1().items_center().justify_center().child(
        text(|| {
            read(|s| match (s.get::<Stage>(), &s.store.connection) {
                (Some(Stage::Failed(why)), _) => format!("Roostr can't open here: {why}"),
                (Some(Stage::Pair), _) => "Pair this browser with the Roostr on this computer.".to_owned(),
                (_, Connection::Failed(why)) => format!("Roostr can't open your spaces: {why}"),
                _ => "Opening your spaces…".to_owned(),
            })
        })
        .text_color(|| theme().muted_foreground),
    )
}

fn chat_alone() -> impl IntoElement {
    let shown = computed(|| read(|s| s.nav.route().object_id().map(str::to_owned)));
    view().flex_1().bg(|| theme().background).child(dynamic(move || {
        let id = shown.get()?;
        Some(untracked(|| chat::chat(id)))
    }))
}

/// The window's shortcuts, wherever the caret is.
fn shortcuts() {
    let keys = KeyOptions { when: When::Always, ..Default::default() };
    on_key_with("mod+k", keys, |_| palette::open(Palette::Find));
    on_key_with("mod+n", keys, |_| palette::open(Palette::Make));
    on_key_with("mod+w", keys, |_| {
        act(|s| {
            let at = s.nav.active_index();
            s.nav.close(at, &mut s.ui);
        });
    });
}

fn workspace() -> impl IntoElement {
    shortcuts();
    view()
        .flex_1()
        .flex_row()
        .gap(px(6.0))
        .px(px(6.0))
        .pb(px(6.0))
        .pt(px(34.0))
        .child(rail())
        .child(sidebar())
        .child(view().flex_1().min_w(px(0.0)).gap(px(6.0)).child(tabs()).child(main()))
}

fn card() -> View {
    view().rounded(px(12.0)).bg(|| theme().background).overflow_hidden()
}

/// An emoji, an image, or the first letter of `name`.
pub(crate) fn icon(at: impl Fn() -> (String, String) + 'static, size: f32) -> impl IntoElement {
    let shown = computed(at);
    dynamic(move || {
        let (icon, name) = shown.get();
        if is_image_icon(&icon) {
            return image(icon).size(px(size)).rounded(px(size / 4.0)).into_element();
        }
        let label = if icon.is_empty() {
            name.chars().next().map(|c| c.to_uppercase().to_string()).unwrap_or_default()
        } else {
            icon
        };
        text(label).text_size(px(size * 0.8)).into_element()
    })
}

fn rail() -> impl IntoElement {
    let spaces = computed(|| {
        read(|s| {
            s.store
                .ordered_spaces()
                .into_iter()
                .map(|c| (c.id.clone(), c.icon.clone(), c.name.clone()))
                .collect::<Vec<_>>()
        })
    });
    let here = computed(|| read(|s| s.nav.space().to_owned()));
    card().w(px(56.0)).child(
        scroll().flex_1().child(view().items_center().gap(px(4.0)).py(px(10.0)).child(each(
            spaces,
            |c| c.0.clone(),
            move |space, _| {
                let id = move || space.with(|c| c.0.clone());
                button()
                    .size(px(44.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(10.0))
                    .border_2()
                    .border_color(move || {
                        if here.get() == id() { theme().primary } else { theme().background }
                    })
                    .hover(|s| s.bg(|| theme().accent))
                    .accessibility_label(move || Some(SharedString::from(space.with(|c| c.2.clone()))))
                    .on_press(move || act(|s| s.nav.use_space(&id(), &mut s.ui)))
                    .child(icon(move || space.with(|c| (c.1.clone(), c.2.clone())), 28.0))
            },
        ))),
    )
}

/// An object's icon and name as lists show them.
pub(crate) fn listed(id: &str, s: &State) -> (String, String) {
    match s.store.summary(id) {
        Some(o) => {
            let name = if o.name.is_empty() { "Untitled" } else { &o.name };
            (object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id), name.to_owned())
        }
        None => (String::new(), "…".to_owned()),
    }
}

/// A small button of the shell.
pub(crate) fn tool(sign: &'static str, name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .hover(|s| s.bg(|| theme().accent))
        .accessibility_label(name)
        .on_press(press)
        .child(text(sign).text_size(px(18.0)).text_color(|| theme().muted_foreground))
}

fn sidebar() -> impl IntoElement {
    let pins = computed(|| {
        read(|s| {
            let space = s.store.space(s.nav.space());
            let pins = space.map(|c| c.pinned_ids.clone()).unwrap_or_default();
            pins.into_iter().filter(|id| s.store.summary(id).is_some()).collect::<Vec<_>>()
        })
    });
    let open = computed(|| read(|s| s.nav.route().object_id().map(str::to_owned)));
    card()
        .w(px(220.0))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(2.0))
                .pl(px(14.0))
                .pr(px(8.0))
                .py(px(9.0))
                .child(
                    text(|| read(|s| s.store.space(s.nav.space()).map(|c| c.name.clone()).unwrap_or_default()))
                        .font_weight(FontWeight::BOLD)
                        .number_of_lines(1)
                        .flex_1(),
                )
                .child(tool("⌕", "Search", || palette::open(Palette::Find)))
                .child(tool("+", "Create", || palette::open(Palette::Make))),
        )
        .child(scroll().flex_1().child(view().gap(px(2.0)).px(px(8.0)).pb(px(8.0)).child(each(
            pins,
            Clone::clone,
            move |pin, _| {
                button()
                    .flex_row()
                    .items_center()
                    .gap(px(8.0))
                    .px(px(8.0))
                    .py(px(7.0))
                    .rounded(px(8.0))
                    .bg(move || {
                        if open.get().as_ref() == Some(&pin.get()) { theme().accent } else { theme().background }
                    })
                    .hover(|s| s.bg(|| theme().accent))
                    .on_press(move || {
                        let id = pin.get_untracked();
                        act(|s| roostr_core::nav::navigate(Route::Object(id), s));
                    })
                    .child(icon(move || read(|s| listed(&pin.get(), s)), 16.0))
                    .child(text(move || read(|s| listed(&pin.get(), s).1)).text_size(px(13.0)).number_of_lines(1).flex_1())
            },
        ))))
}

fn tab_label(route: &Route, s: &State) -> (String, String) {
    match route.object_id() {
        Some(id) => listed(id, s),
        None => (String::new(), "Home".to_owned()),
    }
}

fn tabs() -> impl IntoElement {
    let tabs = computed(|| {
        read(|s| {
            let shown = s.nav.active_index();
            s.nav
                .tabs()
                .iter()
                .enumerate()
                .map(|(i, t)| (t.uid, i, i == shown, tab_label(&t.route, s)))
                .collect::<Vec<_>>()
        })
    });
    scroll().horizontal().h(px(30.0)).child(view().flex_row().gap(px(4.0)).child(each(
        tabs,
        |t| t.0,
        |tab, _| {
            button()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(28.0))
                .max_w(px(220.0))
                .px(px(10.0))
                .rounded(px(8.0))
                .bg(move || if tab.with(|t| t.2) { theme().accent } else { token("gutter") })
                .hover(|s| s.bg(|| theme().accent))
                .on_press(move || {
                    let at = tab.with(|t| t.1);
                    act(|s| s.nav.activate(at, &mut s.ui));
                })
                .child(icon(move || tab.with(|t| t.3.clone()), 14.0))
                .child(text(move || tab.with(|t| t.3.1.clone())).text_size(px(12.5)).number_of_lines(1))
                .child(
                    button()
                        .accessibility_label("Close tab")
                        .on_press(move || {
                            let at = tab.with(|t| t.1);
                            act(|s| s.nav.close(at, &mut s.ui));
                        })
                        .child(text("×").text_color(|| theme().muted_foreground)),
                )
        },
    )))
}

/// A section beside the page, folded by a press on its name and kept so on this device.
fn folding<C: IntoElement>(name: &'static str, key: &'static str, body: impl Fn() -> C + 'static) -> (Signal<bool>, View) {
    let open = signal(crate::live::peek(|s| s.ui.get(key)).unwrap_or(true));
    let head = button()
        .p(px(12.0))
        .on_press(move || {
            open.set(!open.get_untracked());
            act(|s| s.ui.set(key, &open.get_untracked()));
        })
        .child(text(name).font_weight(FontWeight::BOLD).text_size(px(13.0)));
    (open, card().child(head).child(when(open, body)))
}

/// An object's properties over its chat.
fn aside(id: String) -> impl IntoElement {
    let of = id.clone();
    let (_, properties) = folding("Properties", "pane-props-open", move || {
        scroll().flex_shrink(1.0).child(props::properties(of.clone()))
    });
    let (talking, talk) = folding("Chat", "pane-chat-open", move || chat::chat(id.clone()));
    view()
        .w(px(340.0))
        .min_h(px(0.0))
        .gap(px(6.0))
        .child(properties.max_h(move || if talking.get() { relative(0.5) } else { relative(0.9) }))
        .child(talk.flex_grow(move || if talking.get() { 1.0_f32 } else { 0.0 }).flex_shrink(1.0).min_h(px(44.0)))
}

/// The page shown and its chat, made again for another object.
fn main() -> impl IntoElement {
    let shown = computed(|| read(|s| s.nav.route().object_id().map(str::to_owned)));
    view().flex_1().min_h(px(0.0)).child(dynamic(move || {
        let id = shown.get()?;
        Some(untracked(|| {
            view()
                .flex_1()
                .flex_row()
                .gap(px(6.0))
                .child(card().flex_1().min_w(px(0.0)).child(page::page(id.clone())))
                .child(aside(id))
        }))
    }))
}
