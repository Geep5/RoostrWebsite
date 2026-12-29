//! The window: spaces, the open space's pins, its tabs, and the page shown.

use std::time::Duration;

use nsh_base::theme;
use nsh_core::element::desktop::title_bar;
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_core::mode::Mode;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{is_image_icon, object_icon};
use roostr_core::pane::{Column, MIN_WIDTH, PaneLayout, PaneTab, max_width};
use roostr_core::sync_status::{boot_progress, sync_tip};
use roostr_core::types::SyncPhase;
use roostr_core::{Connection, State};

use crate::boot::Stage;
use crate::live::{act, computed, later, peek, read};
use crate::motion::{button, Moves, curtain};
use crate::palette::{self, Palette};
use crate::sidebar::{Carried, dropping, ghost};
use crate::tips::{self, tip};
use crate::{chat, find, finder, gate, install, join, page, props, settings, sidebar, sync_dot, tabs, tags};

const RAIL: &str = "rail-width";
/// The spaces' width with their icons alone, and the most it takes with their names.
const NARROW: f32 = 56.0;
const WIDEST: f32 = 320.0;
/// The width it opens to when it was never widened by hand.
const WIDE: f32 = 236.0;
const HIDDEN: &str = "nav-hidden";
/// Between the columns.
const GAP: f32 = 6.0;
/// How long the pointer rests on an edge before it folds or unfolds what is beside it.
const REST: Duration = Duration::from_millis(700);

pub(crate) fn shell() -> impl IntoElement {
    let ready = computed(|| read(|s| s.store.loaded && !s.nav.space().is_empty()));
    tags::noticing(view())
        .flex_1()
        .bg(|| token("gutter"))
        .text_color(|| theme().foreground)
        // A Mac's window is moved by it, its buttons at its left; nothing elsewhere.
        .child(view().h(move || title_bar().top).window_drag(true))
        .child(when(|| read(join::asked), join::page).otherwise(move || {
            when(|| read(gate::no_account), gate::sign_in).otherwise(move || {
                when(ready, || {
                    // Roostr Ext's side panel has its own header over the chat it frames.
                    when(|| read(framed), chat_alone)
                        .otherwise(|| view().flex_1().child(when(is_phone, crate::phone::phone).otherwise(workspace)).child(finder::finder()))
                })
                .otherwise(|| when(unpaired, gate::pair).otherwise(|| when(no_space, looking).otherwise(opening)))
            })
        }))
        .child(palette::palette())
        .child(settings::settings())
}

/// Whether the chat Roostr Ext's side panel frames is what shows. Another object's chat, opened
/// from it, is not under the panel's header: it has the app's, with its name and the way back.
pub(crate) fn framed(s: &State) -> bool {
    s.get::<crate::boot::Framed>().is_some_and(|chat| matches!(s.nav.route(), Route::Chat(id) if *id == chat.0))
}

/// A phone, or a window as narrow as one (Roostr Ext's side panel).
pub(crate) fn is_phone() -> bool {
    window().width < px(720.0)
}

/// Whether fingers may be all there is: nothing hovers, and what is pressed has to be bigger.
pub(crate) fn touch() -> bool {
    is_phone() || !is_desktop()
}

/// How tall a line of a menu is at least: a finger needs more than a pointer.
pub(crate) fn menu_line() -> Points {
    px(if touch() { 40.0 } else { 0.0 })
}

/// The room at a page's sides.
pub(crate) fn margin() -> Points {
    px(if is_phone() { 16.0 } else { 48.0 })
}

/// Small words, `size` points tall beside a pointer; a phone is read at arm's length.
pub(crate) fn words(size: f32) -> Points {
    px(if touch() { size + 2.5 } else { size })
}

pub(crate) fn token(name: &str) -> AdaptiveColor {
    let theme = theme();
    theme.color(name).unwrap_or(theme.background)
}

/// The person's own color, as in their chat bubbles: it marks where they are.
pub(crate) fn mine() -> AdaptiveColor {
    read(|s| crate::color::of(&s.store.chat_color)).map_or(theme().primary, Into::into)
}

/// Behind the tab, the row or the space that is open.
pub(crate) fn here_fill() -> AdaptiveColor {
    mine().opacity(0.2)
}

fn no_space() -> bool {
    read(|s| s.store.loaded && s.store.channels.is_empty() && matches!(s.store.connection, Connection::Ready))
}

/// Whether the account is known to have no space: one still syncing may just not have them yet.
/// Only a copy of its own knows that it has everything; the store on this computer doesn't say.
fn surely_empty() -> bool {
    read(|s| {
        let whole = roostr_core::account::account(s).is_some() && s.store.status.bootstrapped;
        s.get::<gate::New>().is_some_and(|n| n.0) || (whole && s.store.status.phase == SyncPhase::Live)
    })
}

/// No space here so far: said, with a way on for an account that is new.
fn looking() -> impl IntoElement {
    let new = signal(false);
    when(move || new.get() || surely_empty(), gate::first_space).otherwise(move || {
        view()
            .flex_1()
            .items_center()
            .justify_center()
            .gap(px(12.0))
            .p(px(24.0))
            .child(text("Looking for your spaces…").text_color(|| theme().muted_foreground))
            .child(working())
            .child(settings::hint("The first time on a device this can take a minute."))
            .child(settings::quiet("This account has none yet", move || new.set(true)).self_center())
    })
}

fn unpaired() -> bool {
    read(|s| matches!(s.get::<Stage>(), Some(Stage::Pair)))
}

/// The first sync at work, as a beating bar.
fn working() -> impl IntoElement {
    view().h(px(4.0)).w(px(240.0)).rounded(px(2.0)).bg(|| theme().muted_foreground).animate_pulse()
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
            let doing = read(|s| boot_progress(&s.store.status));
            doing.unwrap_or_else(|| "Opening your spaces…".to_owned())
        })
    };
    view()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(14.0))
        .p(px(24.0))
        .child(image(gate::logo()).size(px(56.0)).rounded(px(13.0)))
        .child(text(line).max_w(px(480.0)).text_center().text_color(|| theme().muted_foreground))
        .child(when(move || failed.with(Option::is_some), stuck).otherwise(working))
}

/// The ways on when the spaces can't be opened.
fn stuck() -> impl IntoElement {
    let other = match crate::boot::chosen() {
        Mode::Daemon => (Mode::Replica, "Keep a copy in this app instead"),
        Mode::Replica if cfg!(target_family = "wasm") => (Mode::Daemon, "Pair with the Roostr on this computer instead"),
        Mode::Replica => (Mode::Daemon, "Use the Roostr on this computer instead"),
    };
    view()
        .items_center()
        .gap(px(8.0))
        .child(settings::quiet("Try again", crate::boot::again).self_center())
        .child((!cfg!(target_os = "ios")).then(|| settings::quiet(other.1, move || settings::live_in(other.0)).self_center()))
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
    let on = move |name: &str, run: fn()| on_key_with(tips::keys_of(name), keys, move |_| run());
    on("Search", || palette::open(Palette::Find));
    on("Create", || palette::open(Palette::Make));
    on("Back", || act(|s| s.nav.back(&mut s.ui)));
    on("Forward", || act(|s| s.nav.forward(&mut s.ui)));
    on("Settings", settings::open);
    on("Find in page", find::open);
    on("Hide sidebar", flip_sidebar);
    on("Hide chat and properties", flip_columns);
    on("Graph", || act(|s| navigate(Route::Graph { focus: None }, s)));
    on("Close tab", || {
        act(|s| {
            let at = s.nav.active_index();
            s.nav.close(at, &mut s.ui);
        });
    });
}

fn sidebar_hidden(s: &State) -> bool {
    s.ui.get::<String>(HIDDEN).is_some_and(|h| h == "1")
}

/// Hides the spaces and the sidebar, or shows them again; kept on this device.
pub(crate) fn flip_sidebar() {
    curtain();
    act(|s| {
        let hide = !sidebar_hidden(s);
        s.ui.set(HIDDEN, &if hide { "1" } else { "0" });
    });
}

/// Whether the sidebar leaves a page no room for its chat and properties, as on an iPad held
/// upright: they come back once the sidebar is hidden.
fn crowded() -> bool {
    !is_phone() && window().width < px(1000.0) && !read(sidebar_hidden)
}

/// Hides the chat and the properties, or shows both.
pub(crate) fn flip_columns() {
    let away = untracked(crowded);
    curtain();
    make_room();
    act(|s| {
        let open = away || !s.pane.any_open();
        s.pane.set_all(open, &mut s.ui);
    });
}

/// Hides the sidebar where the chat and the properties have no room beside it.
pub(crate) fn make_room() {
    if untracked(crowded) {
        flip_sidebar();
    }
}

fn workspace() -> impl IntoElement {
    shortcuts();
    let hidden = computed(|| read(sidebar_hidden));
    let aside = computed(|| !crowded() && read(|s| s.pane.any_open()));
    let beside = |on: bool| if on { "Hide sidebar" } else { "Show sidebar" };
    let along = |on: bool| if on { "Hide chat and properties" } else { "Show chat and properties" };
    let has_columns = computed(|| read(|s| matches!(s.nav.route(), Route::Object(_))));
    view()
        .flex_1()
        .flex_row()
        .gap(px(GAP))
        .px(px(GAP))
        .pb(|| px(GAP.max(safe_area().bottom.0)))
        .pt(move || if title_bar().top.0 > 0.0 { px(0.0) } else { px(GAP.max(safe_area().top.0)) })
        .child(when(move || !hidden.get(), || view().flex_row().gap(px(GAP)).child(rail()).child(sidebar::sidebar())))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .gap(px(GAP))
                .child(tabs::tabs())
                .child(main())
                .child(edge(move || beside(!hidden.get()), flip_sidebar).left(px(-10.0)))
                .child(when(move || has_columns.get(), move || {
                    edge(move || along(aside.get()), flip_columns).right(px(-10.0))
                })),
        )
}

/// A thin handle at the side of the page: a press, or the pointer resting on it, runs `flip`.
fn edge(name: impl Fn() -> &'static str + Copy + 'static, flip: fn()) -> View {
    let over = signal(false);
    // Counts the times the pointer came, so that leaving and coming back starts the rest again.
    let came = signal(0u32);
    view()
        .absolute()
        .top(relative(0.5))
        .w(px(14.0))
        .h(px(72.0))
        .items_center()
        .justify_center()
        .hit_slop(EdgeInsets { left: px(8.0), right: px(8.0), ..EdgeInsets::default() })
        .label(move || SharedString::from(name()))
        .tooltip(tips::says(move || tips::with_keys(name(), &name().replace("Show", "Hide"))))
        .on_mouse_enter(move |_: &MouseEvent| {
            over.set(true);
            came.update(|c| *c += 1);
            let now = came.get_untracked();
            spawn(async move {
                timer(REST).await;
                if over.get_untracked() && came.get_untracked() == now {
                    over.set(false);
                    flip();
                }
            });
        })
        .on_mouse_leave(move |_: &MouseEvent| over.set(false))
        .on_press(move || {
            over.set(false);
            flip();
        })
        .child(
            view()
                .w(px(3.0))
                .h(move || px(if over.get() { 44.0 } else { 32.0 }))
                .rounded(px(2.0))
                .bg(move || if over.get() { mine() } else { theme().border }),
        )
}

/// A side that is dragged to resize what it is on: `drag` hears how far it went, `done` whether
/// it moved at all.
fn grip(start: impl Fn() + 'static, drag: impl Fn(f32) + 'static, done: impl Fn(bool) + 'static) -> View {
    let moved = signal(false);
    view()
        .absolute()
        .top(px(0.0))
        .bottom(px(0.0))
        .w(px(6.0))
        .cursor(Cursor::EwResize)
        .label("Resize")
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(move |_: &ResponderEvent| {
            moved.set(false);
            start();
        })
        .on_responder_move(move |e: &ResponderEvent| {
            let by = e.gesture.delta.x.0;
            if moved.get_untracked() || by.abs() > 4.0 {
                moved.set(true);
                drag(by);
            }
        })
        .on_responder_release(move |_: &ResponderEvent| done(moved.get_untracked()))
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

/// A width kept on this device, as the older app wrote it.
fn kept_width(key: &str) -> Option<f32> {
    peek(|s| s.ui.get::<String>(key))?.parse().ok()
}

/// Where the spaces end, from the window's left.
pub(crate) fn rail_ends() -> f32 {
    read(|s| match sidebar_hidden(s) {
        true => 0.0,
        false => GAP + s.ui.get::<String>(RAIL).and_then(|w| w.parse().ok()).unwrap_or(NARROW).clamp(NARROW, WIDEST),
    })
}

/// The spaces, and under them how sync stands, the graph and the person's settings: icons alone,
/// or with their names once widened.
fn rail() -> impl IntoElement {
    let spaces = computed(|| {
        read(|s| {
            s.store
                .ordered_spaces()
                .into_iter()
                .map(|c| (c.id.clone(), c.icon.clone(), c.name.clone(), c.members.len()))
                .collect::<Vec<_>>()
        })
    });
    let here = computed(|| read(|s| s.nav.space().to_owned()));
    let width = signal(kept_width(RAIL).unwrap_or(NARROW).clamp(NARROW, WIDEST));
    let wide = computed(move || width.get() > 100.0);
    let from = signal(0.0f32);
    let keep = move |to: f32| {
        width.set(to);
        act(|s| {
            s.ui.set(RAIL, &to.round().to_string());
            if to > 100.0 {
                s.ui.set("rail-width-wide", &to.round().to_string());
            }
        });
    };
    // A press on the side goes between narrow and wide.
    let side = grip(
        move || from.set(width.get_untracked()),
        move |by| width.set((from.get_untracked() + by).clamp(NARROW, WIDEST)),
        move |moved| {
            keep(match (moved, width.get_untracked()) {
                (true, now) if now < 140.0 => NARROW,
                (true, now) => now,
                (false, now) if now > 100.0 => NARROW,
                (false, _) => kept_width("rail-width-wide").unwrap_or(WIDE).clamp(160.0, WIDEST),
            });
        },
    )
    .right(px(0.0));
    let tile = move || {
        view()
            .h(px(44.0))
            .w(move || if wide.get() { px(width.get() - 12.0) } else { px(44.0) })
            .flex_row()
            .items_center()
            .justify_center()
            .rounded(px(10.0))
            .hover(|s| s.bg(|| theme().accent))
            .gives()
    };
    let called = move |name: Memo<String>| {
        when(move || wide.get(), move || {
            text(move || SharedString::from(name.get())).text_size(px(13.5)).number_of_lines(1).flex_1().ml(px(10.0))
        })
    };
    let sign = move |inside: AnyElement| {
        view().w(px(40.0)).items_center().justify_center().child(inside)
    };
    let go = move |mark: &'static str, name: &'static str, press: fn()| {
        tile()
            .h(px(32.0))
            .label(name)
            .tooltip(tip(name))
            .cursor_pointer()
            .on_press(press)
            .child(sign(text(mark).text_size(px(18.0)).text_color(|| theme().muted_foreground).into_element()))
            .child(called(computed(move || name.to_owned())))
    };
    let person = computed(|| read(|s| (s.profile.picture().to_owned(), s.profile.name().to_owned())));
    let account = computed(move || {
        person.with(|p| if p.1.is_empty() { "Settings".to_owned() } else { format!("@{}", p.1.trim_start_matches('@')) })
    });
    let face = dynamic(move || {
        let picture = person.with(|p| p.0.clone());
        Some(match picture.is_empty() {
            true => text("⚙").text_size(px(18.0)).text_color(|| theme().muted_foreground).into_element(),
            false => image(picture).object_fit(ResizeMode::Cover).size(px(28.0)).rounded(px(14.0)).into_element(),
        })
    });
    card()
        .w(move || px(width.get()))
        .child(
            scroll().flex_1().child(view().items_center().gap(px(4.0)).py(px(10.0)).child(each(
                spaces,
                |c| c.0.clone(),
                move |space, _| {
                    let (id, icon_now, name, _) = space.get_untracked();
                    let (of, open, target, selected) = (id.clone(), id.clone(), id.clone(), id.clone());
                    let named = computed(move || space.with(|c| c.2.clone()));
                    let (tagged, number) = (tags::count(&id), tags::number(id.clone(), 16.0));
                    let says = move || {
                        let mut line = space.with(|c| match c.3 {
                            0 => c.2.clone(),
                            1 => format!("{} · 1 other person", c.2),
                            n => format!("{} · {n} other people", c.2),
                        });
                        if tagged.get() > 0 {
                            line.push_str(&format!(" · {}", tags::said(tagged.get())));
                        }
                        line
                    };
                    let tile = tile()
                        .border_2()
                        .border_color(move || if here.with(|h| *h == of) { mine() } else { theme().background })
                        .label(name.clone())
                        .accessibility_state(move || AccessibilityState { selected: here.with(|h| *h == selected), ..Default::default() })
                        .tooltip(tips::says(says))
                        .cursor_pointer()
                        .on_press(move || {
                            if peek(|s| s.nav.space() != open.as_str()) {
                                crate::sound::play(crate::sound::Cue::Go);
                            }
                            act(|s| s.nav.use_space(&open, &mut s.ui));
                        })
                        .drag_value(DragValue::new(Carried::Space(id)))
                        .drag_preview(ghost(icon_now, name))
                        .child(
                            sign(icon(move || space.with(|c| (c.1.clone(), c.2.clone())), 28.0).into_element())
                                .child(view().absolute().top(px(-6.0)).right(px(0.0)).child(number)),
                        )
                        .child(called(named));
                    dropping(tile, |c: &Carried| matches!(c, Carried::Space(_)), move |c, below| {
                        if let Carried::Space(moved) = c {
                            act(|s| roostr_core::api::space::move_beside(s, &moved, &target, below));
                        }
                    })
                },
            )).child(add_space(move || {
                tile()
                    .tooltip(tip("New space"))
                    .child(sign(text("+").text_size(px(20.0)).text_color(|| theme().muted_foreground).into_element()))
                    .child(called(computed(|| "New space".to_owned())))
            }))),
        )
        .child(
            view()
                .items_center()
                .py(px(8.0))
                .child(view().tooltip(tips::says(|| read(|s| sync_tip(&s.store.status)))).child(sync_dot::sync_dot()))
                .child(go("🧭", "Finder", finder::toggle))
                .child(go("⌬", "Graph", || act(|s| navigate(Route::Graph { focus: None }, s))))
                .child(
                    tile()
                        .label("Settings")
                        .tooltip(tip("Settings"))
                        .cursor_pointer()
                        .on_press(settings::open)
                        .child(sign(face.into_element()))
                        .child(called(account)),
                ),
        )
        .child(side)
}

/// The rail's last tile: a new space.
fn add_space<E: IntoElement>(sign: impl FnOnce() -> E) -> impl IntoElement {
    let open = signal(false);
    props::popped(open, sign(), move || view().p(px(8.0)).child(gate::new_space(move || open.set(false))))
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

/// A small button of the shell; the pointer resting on it shows its name and its keys.
pub(crate) fn tool(sign: &'static str, name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .size(px(28.0))
        .items_center()
        .justify_center()
        .rounded(px(7.0))
        .hover(|s| s.bg(|| theme().accent))
        .gives()
        .accessibility_label(name)
        .tooltip(tip(name))
        .on_press(press)
        .child(text(sign).text_size(px(18.0)).text_color(|| theme().muted_foreground))
}

fn set_open(tab: PaneTab, open: bool) {
    curtain();
    act(|s| s.pane.set_open(tab, open, &mut s.ui));
}

/// The properties and, at the far right, the chat beside the page, each as wide as it was dragged and each folded
/// on its own; an object whose page is its chat has no second one. `room` is what they share
/// with the page.
fn columns(id: String, room: Signal<f32>) -> impl IntoElement {
    let of = id.clone();
    let talks = computed(move || read(|s| !chat::is_chat(&of, s)));
    let messages = chat::count(&id);
    effect(move || {
        let talks = talks.get();
        later(move |s| s.pane.publish(true, talks));
    });
    cleanup(|| act(|s| s.pane.publish(false, false)));
    find::properties(&id);
    let layout = computed(move || {
        if crowded() {
            return PaneLayout::HIDDEN;
        }
        // The gaps between the columns are not theirs.
        let room = room.get() - 2.0 * GAP;
        read(|s| s.pane.layout(room))
    });
    // A column being dragged, and its width so far.
    let dragged = signal(None::<(PaneTab, f32)>);
    let column = move |tab: PaneTab, id: String| {
        #[derive(Clone, Copy, PartialEq)]
        enum How {
            Away,
            Strip,
            Open,
        }
        let how = computed(move || match layout.get().get(tab) {
            Column::Hidden => How::Away,
            Column::Strip => How::Strip,
            Column::Open(_) => How::Open,
        });
        let width = move || match dragged.get() {
            Some((of, width)) if of == tab => width,
            _ => layout.get().get(tab).width(),
        };
        dynamic(move || {
            let id = id.clone();
            match how.get() {
                How::Away => None,
                How::Strip => Some(strip(tab, messages).into_element()),
                How::Open => Some(untracked(|| {
                    let from = signal(0.0f32);
                    let side = grip(
                        move || from.set(untracked(width)),
                        move |by| {
                            let most = max_width(room.get_untracked() - 2.0 * GAP - layout.get_untracked().get(tab.other()).width());
                            dragged.set(Some((tab, (from.get_untracked() - by).clamp(MIN_WIDTH, most))));
                        },
                        move |moved| {
                            if let (true, Some((_, width))) = (moved, dragged.get_untracked()) {
                                act(|s| {
                                    s.pane.set_width(tab, width);
                                    s.pane.save_width(tab, &mut s.ui);
                                });
                            }
                            dragged.set(None);
                        },
                    )
                    .left(px(0.0));
                    let body = match tab {
                        PaneTab::Chat => chat::chat(id).into_element(),
                        PaneTab::Properties => scroll().flex_1().child(props::properties(id)).into_element(),
                    };
                    let name = if tab == PaneTab::Chat { "column-chat" } else { "column-properties" };
                    card().test_id(name).w(move || px(width())).child(column_head(tab, talks, messages)).child(body).child(side).into_element()
                })),
            }
        })
    };
    let (about, talk) = (column(PaneTab::Properties, id.clone()), column(PaneTab::Chat, id));
    view().flex_row().gap(px(GAP)).child(about).child(talk)
}

/// A column's name, the way back for the other when that is folded, and the button that folds it.
fn column_head(tab: PaneTab, talks: Memo<bool>, messages: Memo<usize>) -> impl IntoElement {
    let other = tab.other();
    let folded = computed(move || (other != PaneTab::Chat || talks.get()) && read(|s| !s.pane.is_open(other)));
    let (hide, show) = match tab {
        PaneTab::Chat => ("Hide chat", "Show properties"),
        PaneTab::Properties => ("Hide properties", "Show chat"),
    };
    view()
        .flex_row()
        .items_center()
        .h(px(40.0))
        .pl(px(12.0))
        .pr(px(6.0))
        .child(text(tab.name()).font_weight(FontWeight::BOLD).text_size(px(13.0)).flex_1())
        .child(when(move || folded.get(), move || {
            view()
                .flex_row()
                .items_center()
                .child((other == PaneTab::Chat).then(|| waiting(messages)))
                .child(tool(sign_of(other), show, move || set_open(other, true)))
        }))
        .child(tool("›", hide, move || set_open(tab, false)))
}

fn sign_of(tab: PaneTab) -> &'static str {
    match tab {
        PaneTab::Chat => "◌",
        PaneTab::Properties => "≡",
    }
}

/// How many messages the folded chat has.
fn waiting(messages: Memo<usize>) -> impl IntoElement {
    when(move || messages.get() > 0, move || chat::quiet(move || SharedString::from(chat::badge(messages.get()))))
}

/// A column the window has no room for: a press gives it the place of the other.
fn strip(tab: PaneTab, messages: Memo<usize>) -> impl IntoElement {
    let show = if tab == PaneTab::Chat { "Show chat" } else { "Show properties" };
    card().w(px(36.0)).items_center().pt(px(6.0)).child(tool(sign_of(tab), show, move || {
        act(|s| {
            s.pane.set_open(tab, true, &mut s.ui);
        });
    })).child((tab == PaneTab::Chat).then(|| waiting(messages)))
}

/// The page shown and its chat, made again for another object.
fn main() -> impl IntoElement {
    let route = computed(|| read(|s| s.nav.route().clone()));
    // Until it is measured: what a wide window leaves.
    let room = signal(1000.0f32);
    let measured = move |b: &Bounds<Points>| {
        if room.get_untracked() != b.size.width.0 {
            room.set(b.size.width.0);
        }
    };
    view().test_id("page").flex_1().min_h(px(0.0)).on_layout(measured).child(dynamic(move || {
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
                .gap(px(GAP))
                .child(
                    card()
                        .flex_1()
                        .min_w(px(0.0))
                        .child(page::page(id.clone()))
                        .child(find::bar(id.clone())),
                )
                .child(columns(id, room))
        })
        .into_element()
    }))
}

fn nothing_open() -> impl IntoElement {
    card()
        .flex_1()
        .items_center()
        .justify_center()
        .gap(px(12.0))
        .p(px(24.0))
        .child(install::card())
        .child(text("Nothing open").text_color(|| theme().muted_foreground))
        .child(
            view()
                .flex_row()
                .gap(px(8.0))
                .child(settings::quiet("Create", || palette::open(Palette::Make)))
                .child(settings::quiet("Search", || palette::open(Palette::Find))),
        )
}
