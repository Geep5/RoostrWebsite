//! The phone: the spaces, over them a space's home, over that an object, over that its chat.
//! The pages are the platform's own navigation stack, so its back swipe and button are too.

use nsh_base::{button, nav_page, nav_stack, theme};
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::nav::{Route, navigate};

use crate::live::{act, peek, read};
use crate::shell::{icon, listed, token, tool};
use crate::{chat, finder, page, props};

/// A page over the spaces.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Screen {
    Home(String),
    Object(String),
    Properties(String),
    Chat(String),
    Graph(Option<String>),
}

/// The pages open over the spaces, from the space's home up.
#[derive(Clone, Default)]
struct Stack(Vec<Screen>);

fn stack() -> Signal<Stack> {
    global::<Stack>()
}

fn push(screen: Screen) {
    stack().update(|s| {
        if s.0.last() != Some(&screen) {
            s.0.push(screen);
        }
    });
}

/// Leaves `depth` pages, and tells the navigator what shows now.
fn leave(depth: usize) {
    stack().update(|s| s.0.truncate(depth));
    let shown = stack().with_untracked(|s| s.0.last().cloned());
    act(|s| match shown {
        Some(Screen::Object(id) | Screen::Properties(id)) => navigate(Route::Object(id), s),
        Some(Screen::Chat(id)) => navigate(Route::Chat(id), s),
        Some(Screen::Graph(focus)) => navigate(Route::Graph { focus }, s),
        Some(Screen::Home(_)) | None => navigate(Route::Home, s),
    });
}

pub(crate) fn phone() -> impl IntoElement {
    act(|s| s.nav.set_phone(true, &mut s.ui));
    cleanup(|| act(|s| s.nav.set_phone(false, &mut s.ui)));
    // A page opened anywhere (a link, a notification, the address asked for at launch) comes
    // on top of its space's home.
    let route = computed(|| read(|s| s.nav.route().clone()));
    effect(move || {
        let (screen, id) = match route.get() {
            // A chat's page is its chat.
            Route::Object(id) if peek(|s| chat::is_chat(&id, s)) => (Screen::Chat(id.clone()), id),
            Route::Object(id) => (Screen::Object(id.clone()), id),
            Route::Chat(id) => (Screen::Chat(id.clone()), id),
            Route::Graph { focus } => (Screen::Graph(focus.clone()), focus.unwrap_or_default()),
            _ => return,
        };
        untracked(|| {
            if stack().with(|s| s.0.contains(&screen)) {
                return;
            }
            let space = read(|s| space_of(&id, s));
            if stack().with(|s| s.0.first() != Some(&Screen::Home(space.clone()))) {
                stack().set(Stack(vec![Screen::Home(space)]));
            }
            push(screen);
        });
    });
    nav_stack().flex_1().child(spaces()).child(each(
        || stack().with(|s| s.0.clone()),
        Clone::clone,
        |screen, depth| {
            let made = match screen.get_untracked() {
                Screen::Home(space) => home(space),
                Screen::Object(id) => object(id),
                Screen::Properties(id) => properties_page(id),
                Screen::Chat(id) => chat_page(id),
                Screen::Graph(focus) => nav_page()
                    .title("Graph")
                    .header(header(|| "Graph".to_owned()))
                    .child(crate::graph::graph(focus)),
            };
            made.on_dismiss(move || leave(depth.get_untracked()))
        },
    ))
}

fn space_of(id: &str, s: &State) -> String {
    match s.store.summary(id) {
        Some(o) if !o.channel_id.is_empty() => o.channel_id.clone(),
        _ => s.nav.space().to_owned(),
    }
}

/// The header off the phone itself, where the platform draws none.
fn header(title: impl Fn() -> String + 'static) -> impl IntoElement {
    let over = move || !stack().with(|s| s.0.is_empty());
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .h(px(46.0))
        .px(px(14.0))
        .child(when(over, || {
            button()
                .accessibility_label("Back")
                .on_press(|| leave(stack().with_untracked(|s| s.0.len().saturating_sub(1))))
                .child(text("‹").text_size(px(26.0)).text_color(|| theme().primary))
        }))
        .child(text(title).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).flex_1())
        .child(when(|| stack().with(|s| s.0.len() < 2), ways_in))
}

fn row(shown: impl Fn() -> (String, String) + Clone + 'static, open: impl Fn() + 'static) -> impl IntoElement {
    let name = shown.clone();
    button()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .px(px(14.0))
        .py(px(12.0))
        .rounded(px(12.0))
        .bg(|| theme().card)
        .active(|s| s.bg(|| theme().accent))
        .on_press(open)
        .child(icon(shown, 24.0))
        .child(text(move || name().1).text_size(px(16.0)).number_of_lines(1).flex_1())
}

fn rows() -> View {
    view().gap(px(8.0)).px(px(14.0)).py(px(10.0)).pb_safe_area_plus(px(16.0))
}

fn spaces() -> NavPage {
    let spaces = computed(|| {
        read(|s| {
            let row = |c: &roostr_core::types::Space| (c.id.clone(), (c.icon.clone(), c.name.clone()));
            s.store.ordered_spaces().into_iter().map(row).collect::<Vec<_>>()
        })
    });
    nav_page().title("Spaces").header(header(|| "Spaces".to_owned())).header_right(ways_in()).child(
        scroll().flex_1().bg(|| token("gutter")).child(rows().child(each(
            spaces,
            |c| c.0.clone(),
            |space, _| {
                row(move || space.with(|c| c.1.clone()), move || {
                    let id = space.with_untracked(|c| c.0.clone());
                    act(|s| s.nav.use_space(&id, &mut s.ui));
                    push(Screen::Home(id));
                })
            },
        ))),
    )
}

fn home(space: String) -> NavPage {
    let of = space.clone();
    let name = move || read(|s| s.store.space(&of).map(|c| c.name.clone()).unwrap_or_default());
    let titled = name.clone();
    let pins = computed(move || {
        read(|s| {
            let pins = s.store.space(&space).map(|c| c.pinned_ids.clone()).unwrap_or_default();
            pins.into_iter().filter(|id| s.store.summary(id).is_some()).collect::<Vec<_>>()
        })
    });
    nav_page().title(move || SharedString::from(titled())).header(header(name)).header_right(ways_in()).child(
        scroll().flex_1().bg(|| token("gutter")).child(rows().child(each(pins, Clone::clone, |pin, _| {
            row(move || read(|s| listed(&pin.get(), s)), move || {
                let id = pin.get_untracked();
                act(|s| navigate(Route::Object(id), s));
            })
        }))),
    )
}

/// What the spaces and a space's home open from their header.
fn ways_in() -> impl IntoElement {
    tool("🧭", "Finder", finder::toggle)
}

/// What a page's header says: the object's name.
fn name_of(id: &str) -> impl Fn() -> String + Clone + 'static {
    let id = id.to_owned();
    move || read(|s| listed(&id, s).1)
}

fn object(id: String) -> NavPage {
    let name = name_of(&id);
    let messages = chat::count(&id);
    let (titled, talk, about) = (name.clone(), id.clone(), id.clone());
    nav_page()
        .title(move || SharedString::from(titled()))
        .header(header(name))
        .header_right(
            view()
                .flex_row()
                .gap(px(16.0))
                .child(
                    button()
                        .accessibility_label("Properties")
                        .on_press(move || push(Screen::Properties(about.clone())))
                        .child(text("⚙︎").text_size(px(18.0)).text_color(|| theme().primary)),
                )
                .child(
                    button()
                        .accessibility_label("Chat")
                        .on_press(move || {
                            let id = talk.clone();
                            act(|s| navigate(Route::Chat(id), s));
                        })
                        .flex_row()
                        .items_center()
                        .gap(px(3.0))
                        .child(text("💬").text_size(px(18.0)))
                        .child(when(move || messages.get() > 0, move || {
                            chat::quiet(move || SharedString::from(chat::badge(messages.get())))
                        })),
                ),
        )
        .child(view().flex_1().bg(|| theme().background).child(page::page(id)))
}

fn properties_page(id: String) -> NavPage {
    nav_page().title("Properties").header(header(|| "Properties".to_owned())).child(
        scroll()
            .flex_1()
            .bg(|| theme().background)
            .child(view().pt(px(10.0)).pb_safe_area().child(props::properties(id))),
    )
}

fn chat_page(id: String) -> NavPage {
    let name = name_of(&id);
    let titled = name.clone();
    nav_page()
        .title(move || SharedString::from(titled()))
        .header_title(chat::heading(id.clone()))
        .header(header(name))
        .child(view().flex_1().bg(|| theme().background).pb_safe_area().child(chat::chat(id)))
}
