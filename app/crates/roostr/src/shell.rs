//! The window: spaces, the open space's pins, its tabs, and the page shown.

use nsh_base::{button, theme};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, object_icon};
use roostr_core::types::SyncPhase;
use roostr_core::{Connection, State};

use crate::boot::Stage;
use crate::live::{act, read};
use crate::palette::{self, Palette};
use crate::sidebar::{Carried, dropping, ghost};
use crate::{chat, finder, gate, page, props, settings, sidebar, tabs};

pub(crate) fn shell() -> impl IntoElement {
    let ready = computed(|| read(|s| s.store.loaded && !s.nav.space().is_empty()));
    view()
        .flex_1()
        .bg(|| token("gutter"))
        .text_color(|| theme().foreground)
        .child(when(|| read(gate::no_account), gate::sign_in).otherwise(move || {
            when(ready, || {
                // Roostr Ext's side panel has its own header over the chat it frames.
                when(|| read(roostr_core::launch::chat_alone), chat_alone)
                    .otherwise(|| view().flex_1().child(when(is_phone, crate::phone::phone).otherwise(workspace)).child(finder::finder()))
            })
            .otherwise(|| when(unpaired, gate::pair).otherwise(|| when(no_space, looking).otherwise(opening)))
        }))
        .child(palette::palette())
        .child(settings::settings())
}

/// A phone, or a window as narrow as one (Roostr Ext's side panel).
pub(crate) fn is_phone() -> bool {
    window().width < px(720.0)
}

/// How tall a line of a menu is at least: a finger needs more than a pointer.
pub(crate) fn menu_line() -> Points {
    px(if is_phone() { 40.0 } else { 0.0 })
}

pub(crate) fn token(name: &str) -> AdaptiveColor {
    let theme = theme();
    theme.color(name).unwrap_or(theme.background)
}

fn no_space() -> bool {
    read(|s| s.store.loaded && s.store.channels.is_empty() && matches!(s.store.connection, Connection::Ready))
}

/// Whether the account is known to have no space: a copy still syncing may just not have them yet.
fn surely_empty() -> bool {
    read(|s| s.harness.is_some() || (s.store.status.phase == SyncPhase::Live && s.store.status.bootstrapped))
}

/// No space here so far: said, with a way on for an account that is new.
fn looking() -> impl IntoElement {
    let new = signal(false);
    when(move || new.get() || surely_empty(), gate::first_space).otherwise(move || {
        view().flex_1().items_center().justify_center().gap(px(12.0)).p(px(24.0))
            .child(text("Looking for your spaces…").text_color(|| theme().muted_foreground))
            .child(settings::quiet("This account is new", move || new.set(true)).self_center())
    })
}

fn unpaired() -> bool {
    read(|s| matches!(s.get::<Stage>(), Some(Stage::Pair)))
}

fn opening() -> impl IntoElement {
    let failed = computed(|| {
        read(|s| match (s.get::<Stage>(), &s.store.connection) {
            (Some(Stage::Failed(why)), _) => Some(format!("Roostr can't open here: {why}")),
            (_, Connection::Failed(why)) => Some(format!("Roostr can't open your spaces: {why}")),
            _ => None,
        })
    });
    let line = move || {
        failed.get().unwrap_or_else(|| {
            let far = read(|s| roostr_core::sync_status::boot_progress(&s.store.status));
            far.unwrap_or_else(|| "Opening your spaces…".to_owned())
        })
    };
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(24.0))
        .child(text(line).text_center().text_color(|| theme().muted_foreground))
        .child(when(move || failed.with(Option::is_some), || {
            button()
                .px(px(14.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(|| theme().muted)
                .on_press(|| act(|s| s.store.reconnect()))
                .child(text("Try again").text_size(px(13.0)))
        }))
}

fn chat_alone() -> impl IntoElement {
    let shown = computed(|| read(|s| s.nav.route().object_id().map(str::to_owned)));
    view().flex_1().bg(|| theme().background).child(dynamic(move || {
        let id = shown.get()?;
        Some(untracked(|| chat::chat(id)))
    }))
}

/// The window's shortcuts, wherever the caret is.
pub(crate) fn shortcuts() {
    let keys = KeyOptions { when: When::Always, ..Default::default() };
    on_key_with("mod+k", keys, |_| palette::open(Palette::Find));
    on_key_with("mod+n", keys, |_| palette::open(Palette::Make));
    on_key_with("mod+[", keys, |_| act(|s| s.nav.back(&mut s.ui)));
    on_key_with("mod+]", keys, |_| act(|s| s.nav.forward(&mut s.ui)));
    on_key_with("mod+,", keys, |_| settings::open());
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
        .child(sidebar::sidebar())
        .child(view().flex_1().min_w(px(0.0)).gap(px(6.0)).child(tabs::tabs()).child(main()))
}

pub(crate) fn card() -> View {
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
                let (id, sign, name) = space.get_untracked();
                let (of, open, target) = (id.clone(), id.clone(), id.clone());
                let tile = view()
                    .size(px(44.0))
                    .items_center()
                    .justify_center()
                    .rounded(px(10.0))
                    .border_2()
                    .border_color(move || if here.with(|h| *h == of) { theme().primary } else { theme().background })
                    .hover(|s| s.bg(|| theme().accent))
                    .label(name.clone())
                    .on_press(move || act(|s| s.nav.use_space(&open, &mut s.ui)))
                    .drag_value(DragValue::new(Carried::Space(id)))
                    .drag_preview(ghost(sign, name))
                    .child(icon(move || space.with(|c| (c.1.clone(), c.2.clone())), 28.0));
                dropping(tile, |c| matches!(c, Carried::Space(_)), move |c, below| {
                    if let Carried::Space(moved) = c {
                        act(|s| roostr_core::api::space::move_beside(s, &moved, &target, below));
                    }
                })
            },
        )).child(add_space())),
    )
    .child(
        view()
            .items_center()
            .py(px(8.0))
            .child(tool("🧭", "Finder", finder::toggle))
            .child(tool("⌬", "Graph", || act(|s| navigate(Route::Graph { focus: None }, s))))
            .child(tool("⚙", "Settings", settings::open)),
    )
}

/// The rail's last tile: a new space.
fn add_space() -> impl IntoElement {
    let open = signal(false);
    let sign = view()
        .size(px(44.0))
        .items_center()
        .justify_center()
        .rounded(px(10.0))
        .hover(|s| s.bg(|| theme().accent))
        .child(text("+").text_size(px(20.0)).text_color(|| theme().muted_foreground));
    props::popped(open, sign, move || view().p(px(8.0)).child(gate::new_space(move || open.set(false))))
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

/// A section beside the page, folded by a press on its name and kept so on this device. Folded,
/// it says how many things are in it.
fn folding<C: IntoElement>(name: &'static str, key: &'static str, count: Option<Memo<usize>>, body: impl Fn() -> C + 'static) -> (Signal<bool>, View) {
    let open = signal(crate::live::peek(|s| s.ui.get(key)).unwrap_or(true));
    let head = button()
        .p(px(12.0))
        .on_press(move || {
            open.set(!open.get_untracked());
            act(|s| s.ui.set(key, &open.get_untracked()));
        })
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(text(name).font_weight(FontWeight::BOLD).text_size(px(13.0)))
        .child(count.map(|count| {
            when(move || !open.get() && count.get() > 0, move || chat::quiet(move || SharedString::from(chat::badge(count.get()))))
        }));
    (open, card().child(head).child(when(open, body)))
}

/// An object's properties over its chat, unless its page is the chat.
fn aside(id: String) -> impl IntoElement {
    let talks = !crate::live::peek(|s| chat::is_chat(&id, s));
    let of = id.clone();
    let (_, properties) = folding("Properties", "pane-props-open", None, move || {
        scroll().flex_shrink(1.0).child(props::properties(of.clone()))
    });
    let messages = chat::count(&id);
    let (talking, talk) = folding("Chat", "pane-chat-open", Some(messages), move || chat::chat(id.clone()));
    view()
        .w(px(340.0))
        .min_h(px(0.0))
        .gap(px(6.0))
        .child(properties.max_h(move || if talks && talking.get() { relative(0.5) } else { relative(0.9) }))
        .child(talks.then(|| talk.flex_grow(move || if talking.get() { 1.0_f32 } else { 0.0 }).flex_shrink(1.0).min_h(px(44.0))))
}

/// The page shown and its chat, made again for another object.
fn main() -> impl IntoElement {
    let route = computed(|| read(|s| s.nav.route().clone()));
    view().test_id("page").flex_1().min_h(px(0.0)).child(dynamic(move || {
        let route = route.get();
        if let Route::Graph { focus } = route {
            return card().flex_1().child(untracked(|| crate::graph::graph(focus))).into_element();
        }
        if let Route::Chat(id) = route {
            return card().flex_1().child(untracked(|| chat::chat_page(id))).into_element();
        }
        let Some(id) = route.object_id().map(str::to_owned) else {
            return untracked(nothing_open).into_element();
        };
        untracked(|| {
            view()
                .flex_1()
                .flex_row()
                .gap(px(6.0))
                .child(card().flex_1().min_w(px(0.0)).child(page::page(id.clone())))
                .child(aside(id))
        })
        .into_element()
    }))
}

fn nothing_open() -> impl IntoElement {
    let offer = |name: &'static str, what: Palette| {
        button()
            .px(px(14.0))
            .py(px(8.0))
            .rounded(px(8.0))
            .bg(|| theme().muted)
            .on_press(move || palette::open(what))
            .child(text(name).text_size(px(13.0)))
    };
    card()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .child(text("Nothing open").text_color(|| theme().muted_foreground))
        .child(view().flex_row().gap(px(8.0)).child(offer("Create", Palette::Make)).child(offer("Search", Palette::Find)))
}
