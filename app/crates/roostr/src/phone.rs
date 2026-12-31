//! The phone: the spaces, over them a space's home, over that an object, over that its chat.
//! The pages are the platform's own navigation stack, so its back swipe and button are too.
//! A window as narrow as a phone (Roostr Ext's side panel) shows the same.

use std::collections::HashMap;
use std::time::Duration;

use nsh_base::{nav_page, nav_stack, progress, theme};
use nsh_core::platform::Os;
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::dates::short_date;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::object_icon;
use roostr_core::sync_status::first_load;
use roostr_core::types::SyncPhase;

use crate::motion::{button, Moves};
use crate::live::{act, computed, peek, read};
use crate::palette::{self, Palette};
use crate::shell::{icon, listed, token};
use crate::sidebar::{self, Carried, dropping, ghost};
use crate::sync_dot::{sync_dot, sync_now};
use crate::{chat, finder, gate, page, props, settings, tabs, tags};

/// A page over the spaces.
#[derive(Clone, Debug, Hash, PartialEq, Eq)]
enum Screen {
    NewSpace,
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

/// Leaves all but `depth` pages, and tells the navigator what shows now.
fn leave(depth: usize) {
    if stack().with_untracked(|s| s.0.len() > depth) {
        crate::sound::play(crate::sound::Cue::Go);
    }
    stack().update(|s| s.0.truncate(depth));
    let shown = stack().with_untracked(|s| s.0.last().cloned());
    act(|s| match shown {
        Some(Screen::Object(id) | Screen::Properties(id)) => navigate(Route::Object(id), s),
        Some(Screen::Chat(id)) => navigate(Route::Chat(id), s),
        Some(Screen::Graph(focus)) => navigate(Route::Graph { focus }, s),
        Some(Screen::Home(_) | Screen::NewSpace) | None => navigate(Route::Home, s),
    });
}

/// Opens a space at its home: which of its tabs was open last is for a window that has room
/// for a page beside the list.
fn enter(space: String) {
    act(|s| {
        s.nav.use_space(&space, &mut s.ui);
        s.nav.navigate(Route::Home, &mut s.ui);
    });
    stack().set(Stack(vec![Screen::Home(space)]));
}

/// Where the navigator is: its route, the space that is in, and whether its object is a chat of
/// its own, with no page behind it.
#[derive(Clone, PartialEq)]
struct Place {
    route: Route,
    space: String,
    own_chat: bool,
}

impl Place {
    fn of(s: &State) -> Self {
        let route = s.nav.route().clone();
        let object = route.object_id().and_then(|id| s.store.summary(id));
        let space = object.map(|o| o.channel_id.as_str()).filter(|c| !c.is_empty()).unwrap_or(s.nav.space());
        Self { space: space.to_owned(), own_chat: route.object_id().is_some_and(|id| chat::is_chat(id, s)), route }
    }
}

/// The pages open once the navigator went to `to`: back to its page when that is open already,
/// else a new one over what is open in that space.
fn followed(open: &[Screen], to: &Place) -> Vec<Screen> {
    let home = Screen::Home(to.space.clone());
    let here = open.first() == Some(&home);
    let mut to_open = match &to.route {
        // A chat's page is its chat.
        Route::Object(id) | Route::Chat(id) if to.own_chat => vec![Screen::Chat(id.clone())],
        Route::Object(id) => vec![Screen::Object(id.clone())],
        Route::Chat(id) => vec![Screen::Object(id.clone()), Screen::Chat(id.clone())],
        Route::Graph { focus } => vec![Screen::Graph(focus.clone())],
        // The home of the space, or the spaces themselves.
        Route::Home | Route::Site(_) => {
            return match open.first() {
                Some(Screen::Home(_)) if !here => Vec::new(),
                first => first.cloned().into_iter().collect(),
            };
        }
    };
    let screen = to_open.last().cloned();
    if here {
        // Its properties are part of the object shown.
        if let (Some(Screen::Properties(top)), Some(Screen::Object(id))) = (open.last(), &screen)
            && top == id
        {
            return open.to_vec();
        }
        if let Some(at) = open.iter().position(|s| Some(s) == screen.as_ref()) {
            return open[..=at].to_vec();
        }
    }
    let mut next = if here { open.to_vec() } else { vec![home] };
    to_open.retain(|s| !next.contains(s));
    next.extend(to_open);
    next
}

/// The pages under one opened from the chat Roostr Ext's side panel frames: going back from it
/// leads to that chat.
fn over_framed(s: &State) -> Option<Vec<Screen>> {
    let chat = &s.get::<crate::boot::Framed>()?.0;
    let space = s.store.summary(chat)?.channel_id.clone();
    Some(vec![Screen::Home(space), Screen::Chat(chat.clone())])
}

pub(crate) fn phone() -> impl IntoElement {
    if let Some(under) = peek(over_framed) {
        stack().set(Stack(under));
    }
    crate::shell::shortcuts();
    act(|s| s.nav.set_phone(true, &mut s.ui));
    cleanup(|| act(|s| s.nav.set_phone(false, &mut s.ui)));
    // A page opened anywhere (a link, a notification, a tab, the address asked for at launch)
    // comes on top of its space's home.
    let place = computed(|| read(Place::of));
    effect(move || {
        let place = place.get();
        spawn(async move {
            let next = stack().with_untracked(|s| followed(&s.0, &place));
            if stack().with_untracked(|s| s.0 != next) {
                stack().set(Stack(next));
            }
        });
    });
    let pages = nav_stack().flex_1().child(spaces()).child(each(
        || stack().with(|s| s.0.clone()),
        Clone::clone,
        |screen, depth| {
            let made = match screen.get_untracked() {
                Screen::NewSpace => new_space(),
                Screen::Home(space) => home(space),
                Screen::Object(id) => object(id),
                Screen::Properties(id) => properties_page(id),
                Screen::Chat(id) => chat_page(id),
                Screen::Graph(focus) => bar(|| "Graph".to_owned(), view()).child(under_tabs(crate::graph::graph(focus))),
            };
            made.on_dismiss(move || leave(depth.get_untracked()))
        },
    ));
    // An iPhone's and an Android's pages go back with a finger from the edge by themselves.
    let by_hand = os() == Os::Web && !is_desktop();
    view().flex_1().child(pages).child(by_hand.then(edge))
}

/// The left edge of the pages, which goes back when it is pulled in.
fn edge() -> impl IntoElement {
    when(
        || !stack().with(|s| s.0.is_empty()),
        || {
            view()
                .test_id("edge")
                .absolute()
                .left(px(0.0))
                // Under the header, whose back button is there.
                .top(px(56.0))
                .bottom(px(0.0))
                .w(px(16.0))
                .claim_touches(TouchClaim::on_start())
                .on_responder_release(|e: &ResponderEvent| {
                    let by = e.gesture.delta;
                    if by.x.0 > 80.0 && by.x.0 > 2.0 * by.y.0.abs() {
                        back();
                    }
                })
        },
    )
}

fn back() {
    leave(stack().with_untracked(|s| s.0.len().saturating_sub(1)));
}

/// A page with its name and its buttons: in the phone's own bar, or in ours where there is none.
fn bar(title: impl Fn() -> String + Clone + 'static, tools: impl IntoElement) -> NavPage {
    let shown = title.clone();
    let page = nav_page()
        .title(move || SharedString::from(shown()))
        .header_style_with(|s| s.bg(|| theme().background))
        .header_shadow_visible(false);
    if matches!(os(), Os::Ios | Os::Android) { page.header_right(tools) } else { page.header(header(title, tools)) }
}

fn header(title: impl Fn() -> String + 'static, tools: impl IntoElement) -> impl IntoElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .h(px(48.0))
        .pl(px(14.0))
        .pr(px(8.0))
        .bg(|| theme().background)
        .child(when(
            || !stack().with(|s| s.0.is_empty()),
            || {
                button()
                    .size(px(28.0))
                    .items_center()
                    .justify_center()
                    .accessibility_label("Back")
                    .on_press(back)
                    .child(text("‹").text_size(px(26.0)).text_color(|| theme().primary))
            },
        ))
        .child(text(title).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).flex_1())
        .child(tools)
}

fn tools() -> View {
    view().flex_row().items_center().gap(px(4.0))
}

/// A button of a page's bar.
fn act_on(sign: impl IntoReactive<SharedString>, name: impl Fn() -> SharedString + 'static, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .h(px(36.0))
        .min_w(px(36.0))
        .px(px(6.0))
        .items_center()
        .justify_center()
        .rounded(px(8.0))
        .active(|s| s.bg(|| theme().accent))
        .accessibility_label(move || Some(name()))
        .on_press(press)
        .child(text(sign).text_size(px(20.0)).text_color(|| theme().primary))
}

/// `list`, which syncs when it is pulled down.
fn pulled<S: Scrollable>(list: S) -> S {
    let busy = signal(false);
    list.keyboard_taps(KeyboardTaps::Handled).refreshing(move || busy.get()).on_refresh(move || {
        busy.set(true);
        sync_now();
        spawn(async move {
            // From here on the dot says how far it is.
            timer(Duration::from_millis(700)).await;
            busy.set(false);
        });
    })
}

/// A tab as the strip shows it.
#[derive(Clone, PartialEq)]
struct Tab {
    uid: u64,
    route: Route,
    label: (String, String),
    shown: bool,
}

/// A page under the space's open tabs, a row that is there while any is open.
fn under_tabs(page: impl IntoElement) -> View {
    let open = computed(|| {
        read(|s| {
            let shown = s.nav.route();
            let tabs = s.nav.tabs().iter().filter(|t| t.route != Route::Home);
            tabs.map(|t| Tab { uid: t.uid, route: t.route.clone(), label: tabs::label(&t.route, s), shown: t.route == *shown })
                .collect::<Vec<_>>()
        })
    });
    let strip = when(
        move || !open.with(Vec::is_empty),
        move || {
            let row = view().flex_row().items_center().gap(px(6.0)).px(px(12.0));
            view()
                .h(px(46.0))
                .border_b_1()
                .border_color(|| theme().border)
                .role(AccessibilityRole::Tablist)
                .label("Open tabs")
                .child(scroll().horizontal().scrollbar(false).flex_1().child(row.h(px(45.0)).child(each(open, |t| t.uid, |tab, _| pill(tab)))))
        },
    );
    view().flex_1().bg(|| theme().background).child(strip).child(view().flex_1().min_h(px(0.0)).child(page))
}

fn pill(tab: ReadSignal<Tab>) -> impl IntoElement {
    let uid = tab.with_untracked(|t| t.uid);
    let shown = move || tab.with(|t| t.shown);
    let go = move || {
        // It takes the place of the pages open over the home.
        stack().update(|s| s.0.truncate(1));
        tabs::pick(uid);
    };
    view()
        .flex_row()
        .items_center()
        .rounded(px(8.0))
        .bg(move || if shown() { theme().accent } else { theme().muted })
        .soft()
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(px(32.0))
                .max_w(px(180.0))
                .px(px(10.0))
                .role(AccessibilityRole::Tab)
                .label(move || SharedString::from(tab.with(|t| t.label.1.clone())))
                .accessibility_state(move || AccessibilityState { selected: shown(), ..Default::default() })
                .cursor_pointer()
                .on_press(go)
                .child(icon(move || tab.with(|t| t.label.clone()), 14.0))
                .child(
                    text(move || tab.with(|t| t.label.1.clone()))
                        .text_size(px(13.0))
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .text_color(move || if shown() { theme().foreground } else { theme().muted_foreground }),
                )
                .child(tags::dot_of(move || tab.with(|t| t.route.object_id().map(str::to_owned)))),
        )
        .child(when(shown, move || {
            button()
                .size(px(32.0))
                .items_center()
                .justify_center()
                .accessibility_label("Close tab")
                .on_press(move || tabs::close(uid))
                .child(text("×").text_size(px(17.0)).text_color(|| theme().muted_foreground))
        }))
}

/// A space in the list, with what changed in it last.
#[derive(Clone, PartialEq)]
struct Card {
    id: String,
    face: (String, String),
    latest: Option<(String, i64)>,
}

fn cards(s: &State) -> Vec<Card> {
    // The newest object comes first.
    let mut latest = HashMap::new();
    for o in &s.store.summaries {
        latest.entry(o.channel_id.as_str()).or_insert(o);
    }
    let card = |c: &roostr_core::types::Space| Card {
        id: c.id.clone(),
        face: (c.icon.clone(), c.name.clone()),
        latest: latest.get(c.id.as_str()).map(|o| {
            let name = if o.name.is_empty() { "Untitled" } else { &o.name };
            (format!("{} {name}", object_icon(&s.store, &o.icon, &o.type_key, &c.id)), o.updated_at)
        }),
    };
    s.store.ordered_spaces().into_iter().map(card).collect()
}

fn spaces() -> NavPage {
    let spaces = computed(|| read(cards));
    let list = view()
        .gap(px(8.0))
        .px(px(14.0))
        .py(px(10.0))
        .pb_safe_area_plus(px(16.0))
        .child(loading())
        .child(each(spaces, |c| c.id.clone(), |space, _| space_card(space)))
        .child(text(format!("Built {}", crate::BUILT)).text_size(px(11.0)).text_center().mt(px(8.0)).text_color(|| theme().muted_foreground));
    let tools = tools()
        .child(sync_dot())
        .child(act_on("🧭", || "Finder".into(), finder::toggle))
        .child(act_on("+", || "New space".into(), || push(Screen::NewSpace)))
        .child(act_on("⚙︎", || "Settings".into(), settings::open));
    bar(|| "Spaces".to_owned(), tools).child(pulled(scroll().flex_1().bg(|| token("gutter")).child(list)))
}

fn space_card(space: ReadSignal<Card>) -> impl IntoElement {
    let (id, face) = space.with_untracked(|c| (c.id.clone(), c.face.clone()));
    let (open, target) = (id.clone(), id.clone());
    let number = tags::number(id.clone(), 22.0);
    let latest = move || space.with(|c| c.latest.clone());
    let faint = |line: Text| line.text_size(px(13.0)).number_of_lines(1).text_color(|| theme().muted_foreground);
    let names = view().flex_1().min_w(px(0.0)).gap(px(2.0)).child(text(move || space.with(|c| c.face.1.clone())).text_size(px(16.0)).font_weight(FontWeight::SEMIBOLD).number_of_lines(1)).child(
        when(move || latest().is_some(), move || faint(text(move || latest().map(|l| l.0).unwrap_or_default()))),
    );
    let card = view()
        .flex_row()
        .items_center()
        .gap(px(12.0))
        .p(px(14.0))
        .rounded(px(12.0))
        .bg(|| theme().card)
        .active(|s| s.bg(|| theme().accent))
        .label(face.1.clone())
        .cursor_pointer()
        .on_press(move || {
            crate::sound::play(crate::sound::Cue::Go);
            enter(open.clone());
        })
        // Held, it moves among the others.
        .drag_value(DragValue::new(Carried::Space(id)))
        .drag_preview(ghost(face.0, face.1))
        .child(view().w(px(38.0)).items_center().child(icon(move || space.with(|c| c.face.clone()), 34.0)))
        .child(names)
        .child(faint(text(move || latest().map(|l| short_date(l.1)).unwrap_or_default())))
        .child(number);
    dropping(card, |c: &Carried| matches!(c, Carried::Space(_)), move |c, below| {
        if let Carried::Space(moved) = c {
            act(|s| roostr_core::api::space::move_beside(s, &moved, &target, below));
        }
    })
}

/// How far the first load of the account is, while it runs.
fn loading() -> impl IntoElement {
    let load = computed(|| read(|s| first_load(&s.store.status)));
    when(
        move || load.with(Option::is_some),
        move || {
            // Nothing more comes until it connects again.
            let stopped = computed(|| read(|s| s.store.status.phase == SyncPhase::Error));
            let title = move || SharedString::from(if stopped.get() { "Can't sync right now" } else { "Loading your spaces" });
            let detail = move || {
                let said = load.get().unwrap_or_default();
                if stopped.get() { said } else { format!("{said}. Spaces appear as they arrive.") }
            };
            let muted = || theme().muted_foreground;
            view()
                .gap(px(10.0))
                .p(px(14.0))
                .rounded(px(12.0))
                .bg(|| theme().card)
                .role(AccessibilityRole::Status)
                .child(text(title).text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD))
                .child(when(move || !stopped.get(), move || {
                    progress()
                        .indeterminate(true)
                        .accessibility_label("Loading your spaces")
                        .track_style(|s| s.h(px(6.0)).rounded(px(3.0)).overflow_hidden().bg(|| theme().muted))
                        .indicator_style(|s| s.h_full().rounded(px(3.0)).bg(|| theme().primary))
                }))
                .child(text(detail).text_size(px(12.0)).text_color(muted))
        },
    )
}

fn new_space() -> NavPage {
    let made = || enter(read(|s| s.nav.space().to_owned()));
    bar(|| "New space".to_owned(), view())
        .child(view().flex_1().bg(|| theme().background).p(px(20.0)).child(gate::new_space(made)))
}

fn home(space: String) -> NavPage {
    let (of, shared, pictured, opens) = (space.clone(), space.clone(), space.clone(), space);
    let name = move || {
        read(|s| s.store.space(&of).map(|c| format!("{} {}", if is_picture(&c.icon) { "" } else { &c.icon }, c.name).trim().to_owned()).unwrap_or_default())
    };
    let who = move || {
        SharedString::from(match read(|s| s.store.space(&shared).map_or(0, |c| c.members.len())) {
            0 => "Private space".to_owned(),
            1 => "Shared with 1 person".to_owned(),
            n => format!("Shared with {n} people"),
        })
    };
    let picture = move || read(|s| s.store.space(&pictured).map(|c| (c.icon.clone(), c.name.clone())).unwrap_or_default());
    let head = view()
        .child(view().px(px(16.0)).pt(px(14.0)).items_start().child(icon(picture, 56.0)))
        .child(text(who).text_size(px(13.0)).px(px(16.0)).py(px(8.0)).text_color(|| theme().muted_foreground));
    let list = pulled(sidebar::contents(sidebar::FINGER, || window().width.0).header(head));
    let tools = tools().child(sync_dot()).child(act_on("⋯", || "Space settings".into(), move || {
        let id = opens.clone();
        act(|s| navigate(Route::Object(id), s));
    }));
    // Darker than the cards of the list.
    bar(name, tools).child(under_tabs(view().flex_1().bg(|| token("gutter")).child(list).child(below())))
}

fn is_picture(icon: &str) -> bool {
    roostr_core::objects::is_image_icon(icon)
}

/// Under a space's home, where the thumb is: finding something and making something.
fn below() -> impl IntoElement {
    let search = button()
        .flex_1()
        .h(px(46.0))
        .flex_row()
        .items_center()
        .px(px(16.0))
        .rounded(px(23.0))
        .bg(|| theme().muted)
        .active(|s| s.bg(|| theme().accent))
        .accessibility_label("Search")
        .on_press(|| palette::open(Palette::Find))
        .child(text("Search").text_size(px(15.0)).text_color(|| theme().muted_foreground));
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .px(px(14.0))
        .pt(px(8.0))
        .pb_safe_area_plus(px(10.0))
        .border_t_1()
        .border_color(|| theme().border)
        .child(search)
        .child(round("🧭", "Finder", finder::toggle))
        .child(round("+", "New object", || palette::open(Palette::Make)))
}

fn round(sign: &'static str, name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .size(px(46.0))
        .items_center()
        .justify_center()
        .rounded(px(23.0))
        .bg(|| theme().muted)
        .soft()
        .active(|s| s.bg(|| theme().accent).scale(0.93))
        .accessibility_label(name)
        .on_press(press)
        .child(text(sign).text_size(px(22.0)))
}

/// What a page's header says: the object's name.
fn name_of(id: &str) -> impl Fn() -> String + Clone + 'static {
    let id = id.to_owned();
    move || {
        read(|s| match s.store.space(&id) {
            Some(space) => space.name.clone(),
            None => listed(&id, s).1,
        })
    }
}

fn object(id: String) -> NavPage {
    let (talk, about) = (id.clone(), id.clone());
    let said = chat::count(&id);
    let sign = move || SharedString::from(format!("💬 {}", chat::badge(said.get())).trim_end().to_owned());
    let named = move || {
        SharedString::from(match said.get() {
            0 => "Chat".to_owned(),
            1 => "Chat, 1 message".to_owned(),
            n => format!("Chat, {} messages", chat::badge(n)),
        })
    };
    let tools = tools()
        .child(sync_dot())
        .child(act_on("⚙︎", || "Properties".into(), move || push(Screen::Properties(about.clone()))))
        .child(act_on(sign, named, move || {
            let id = talk.clone();
            act(|s| navigate(Route::Chat(id), s));
        }));
    bar(name_of(&id), tools).child(under_tabs(page::page(id)))
}

fn properties_page(id: String) -> NavPage {
    let inside = view().pt(px(10.0)).pb_safe_area().child(props::properties(id));
    bar(|| "Properties".to_owned(), view()).child(pulled(scroll().flex_1().bg(|| theme().background).child(inside)))
}

/// What a title of our own leaves on each side of the phone's bar for the round button there.
const BESIDE_TITLE: f32 = 72.0;

/// `title` in the phone's bar, which gives it all the width it asks for: no wider than what is
/// between the bar's buttons.
fn fitted(title: impl IntoElement) -> impl IntoElement {
    view().items_center().max_w(move || px(window().width.0 - 2.0 * BESIDE_TITLE)).child(title)
}

fn chat_page(id: String) -> NavPage {
    bar(name_of(&id), tools().child(sync_dot())).header_title(fitted(chat::heading(id.clone()))).child(under_tabs(view().flex_1().pb_safe_area().child(chat::chat(id))))
}

#[cfg(test)]
mod tests {
    use std::rc::Rc;

    use nsh_core::geometry::{point, size};
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{DragOptions, Headless};
    use roostr_core::layout::SyncNow;

    use super::*;

    /// A list that is pulled, and how often the device was asked to sync.
    #[component]
    fn Pulls() -> impl IntoElement {
        let asked = signal(0);
        let mut s = State::unopened();
        s.sync_now = Some(SyncNow(Rc::new(move |_| asked.update(|n| *n += 1))));
        crate::live::start(s);
        let list = scroll().flex_1().child(view().h(px(300.0)).child(text("A line")));
        view().flex_1().child(text(move || format!("Synced {}", asked.get()))).child(sync_dot()).child(pulled(list))
    }

    #[test]
    fn a_pull_and_the_dot_sync_now() {
        let mut config = EngineConfig { viewport: size(px(390.0), px(844.0)), ..EngineConfig::new(Root::of::<Pulls>()) };
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).unwrap();
        app.wait_for("Synced 0").unwrap();
        app.drag("A line", point(px(0.0), px(300.0)), DragOptions::default()).unwrap();
        app.wait_for("Synced 1").unwrap();
        app.press("role:button").unwrap();
        app.wait_for("Synced 2").unwrap();
    }

    const LONG: &str = "Yardy.tv deployment failed v148 help me figure out the issue";

    /// A chat's title as the phone's bar lays it out: at the width it asks for.
    #[component]
    fn LongTitle() -> impl IntoElement {
        let mut s = State::unopened();
        s.store.summaries = vec![
            serde_json::from_value(serde_json::json!({ "id": "o", "typeKey": "task", "channelId": "s", "name": LONG })).unwrap(),
        ];
        crate::live::start(s);
        view().flex_row().child(view().absolute().child(fitted(chat::heading("o".to_owned()))))
    }

    #[test]
    fn a_long_title_stays_between_the_bars_buttons() {
        let mut config = EngineConfig { viewport: size(px(390.0), px(844.0)), ..EngineConfig::new(Root::of::<LongTitle>()) };
        config.environment.os = Os::Ios;
        let mut app = Headless::start(config).unwrap();
        app.wait_for(LONG).unwrap();
        let wide = app.screen().layout(&format!("text:{LONG}")).unwrap().unwrap().bounds.size.width.0;
        assert!((150.0..=390.0 - 2.0 * BESIDE_TITLE).contains(&wide), "{wide}");
    }

    /// Two pages, and the edge that goes back.
    #[component]
    fn TwoPages() -> impl IntoElement {
        crate::live::start(State::unopened());
        stack().set(Stack(vec![Screen::Home("s".to_owned()), Screen::Graph(None)]));
        view().flex_1().child(text(|| format!("{} open", stack().with(|s| s.0.len())))).child(edge())
    }

    #[test]
    fn a_finger_from_the_edge_goes_back_on_the_web() {
        let config = EngineConfig { viewport: size(px(390.0), px(844.0)), ..EngineConfig::new(Root::of::<TwoPages>()) };
        let mut app = Headless::start(config).unwrap();
        app.wait_for("2 open").unwrap();
        // Up and down is no way back, nor is a little.
        app.drag("id:edge", point(px(90.0), px(200.0)), DragOptions::default()).unwrap();
        app.drag("id:edge", point(px(30.0), px(0.0)), DragOptions::default()).unwrap();
        app.wait_for("2 open").unwrap();
        app.drag("id:edge", point(px(160.0), px(10.0)), DragOptions::default()).unwrap();
        app.wait_for("1 open").unwrap();
    }

    fn to(route: Route) -> Place {
        Place { route, space: "s".to_owned(), own_chat: false }
    }

    #[test]
    fn what_opens_from_the_framed_chat_leads_back_to_it() {
        let mut s = State::unopened();
        let named = |id: &str| {
            serde_json::from_value(serde_json::json!({ "id": id, "typeKey": "website", "channelId": "s" })).unwrap()
        };
        s.store.summaries = vec![named("site")];
        assert_eq!(over_framed(&s), None);
        s.put(crate::boot::Framed("site".to_owned()));

        s.nav.navigate(Route::Chat("site".to_owned()), &mut s.ui);
        assert!(crate::shell::framed(&s));
        let under = over_framed(&s).unwrap();
        let page = [&under[..], &[Screen::Object("agent".to_owned())]].concat();
        assert_eq!(followed(&under, &to(Route::Object("agent".to_owned()))), page);
        assert_eq!(under.last(), Some(&Screen::Chat("site".to_owned())));

        // The agent's own chat isn't the framed one: it has a header and a way back.
        s.nav.navigate(Route::Chat("agent".to_owned()), &mut s.ui);
        assert!(!crate::shell::framed(&s));
        assert_eq!(followed(&page, &to(Route::Chat("agent".to_owned()))).len(), page.len() + 1);
    }

    #[test]
    fn pages_follow_the_navigator() {
        let home = Screen::Home("s".to_owned());
        let object = |id: &str| Screen::Object(id.to_owned());
        let page = |id: &str| to(Route::Object(id.to_owned()));
        let chat = Screen::Chat("a".to_owned());

        // Opened from anywhere, a page is over its space's home; a chat over its page.
        assert_eq!(followed(&[], &page("a")), [home.clone(), object("a")]);
        let deep = [home.clone(), object("a"), chat.clone()];
        assert_eq!(followed(&[], &to(Route::Chat("a".to_owned()))), deep);
        let own = Place { own_chat: true, ..page("a") };
        assert_eq!(followed(&[], &own), [home.clone(), chat]);

        // One that is open already is gone back to; its properties stay over it.
        assert_eq!(followed(&deep, &page("a")), [home.clone(), object("a")]);
        assert_eq!(followed(&deep, &page("b")), [&deep[..], &[object("b")]].concat());
        let about = [home.clone(), object("a"), Screen::Properties("a".to_owned())];
        assert_eq!(followed(&about, &page("a")), about);

        // A page moved to the bin leaves its space's home; another space's pages are gone.
        assert_eq!(followed(&deep, &to(Route::Home)), [home.clone()]);
        assert_eq!(followed(&[], &to(Route::Home)), []);
        let elsewhere = [Screen::Home("t".to_owned()), object("c")];
        assert_eq!(followed(&elsewhere, &page("a")), [home, object("a")]);
        assert_eq!(followed(&elsewhere, &to(Route::Home)), []);
    }
}
