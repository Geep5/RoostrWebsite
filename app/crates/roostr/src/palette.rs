//! Finding an object of the space, or making one: a field over a list, opened by Cmd-K and
//! Cmd-N and the sidebar's buttons.

use std::time::Duration;

use nsh_base::{button, dialog, input, theme};
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_core::create::{
    creatable_types, create_collection, create_query, create_typed, default_type_key,
};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::{object_icon, type_glyph, type_icon};
use roostr_core::page_find::matches;
use roostr_core::relations::current_space_id;
use roostr_core::search::{Chip, asks, chips, grouped, matching_types, narrowed, type_name};
use roostr_core::types::{QueryRow, field_str};
use roostr_core::{State, api, lite_ui};

use crate::live::{act, computed, peek, read};
use crate::settings::quiet;
use crate::shell::{icon, is_phone};
use crate::{join, shell};

/// A typed query waits this long for the next key before it asks the store.
const TYPED: Duration = Duration::from_millis(150);
fn row_line() -> Points {
    px(crate::shell::menu_line().0.max(34.0))
}

/// What the palette is open for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Palette {
    #[default]
    Shut,
    Find,
    Make,
}

pub(crate) fn open(what: Palette) {
    // There is a space to look in, or to make things in.
    if what == Palette::Shut || !peek(|s| s.nav.space().is_empty()) {
        global::<Palette>().set(what);
    }
}

#[derive(Clone, PartialEq)]
enum Row {
    /// A group's icon, name and how many it has.
    Head(String, String, Option<usize>),
    Object { id: String, icon: String, name: String, snippet: String, kind: String },
    /// `usual`: what the space makes by default.
    Make { kind: String, icon: String, name: String, titled: String, usual: bool },
    /// A link to join a space, typed or pasted.
    Join { blob: String, name: String },
}

pub(crate) fn palette() -> impl IntoElement {
    let what = global::<Palette>();
    dynamic(move || {
        let what = what.get();
        (what != Palette::Shut).then(|| untracked(|| shown(what)))
    })
}

fn shut() {
    open(Palette::Shut);
}

fn shown(what: Palette) -> impl IntoElement {
    let query = signal(String::new());
    let results = signal(Vec::<QueryRow>::new());
    let default = signal(String::new());
    let error = signal(String::new());
    let searching = signal(what == Palette::Find);
    let picked_types = signal(Vec::<String>::new());
    let asked = peek(|s| default_type_key(&current_space_id(s), s));
    spawn(async move { default.set(asked.await) });
    if what == Palette::Find {
        // Types picked over a typed search narrow its answer here; else the store is asked.
        let wanted = computed(move || {
            let q = query.get();
            let types = if q.trim().is_empty() { picked_types.get() } else { Vec::new() };
            (q, types)
        });
        // A device that holds part of the space asks again once more of it came.
        let held = computed(|| read(|s| lite_ui::space_held(s.nav.space(), s)));
        // The next key drops the question before it.
        effect(move || {
            let (q, types) = wanted.get();
            held.get();
            spawn(async move {
                searching.set(true);
                if !q.is_empty() {
                    timer(TYPED).await;
                }
                match act(|s| api::query(asks(&q, &types, s), s)).await {
                    Ok(found) => {
                        results.set(found.records);
                        error.set(String::new());
                    }
                    Err(why) => error.set(why.to_string()),
                }
                searching.set(false);
            });
        });
    }
    let rows = computed(move || {
        let q = query.get();
        read(|s| match what {
            Palette::Make => makes(&q, &default.get(), s),
            _ => finds(&q, results.get(), &picked_types.get(), &default.get(), s),
        })
    });
    let picked = signal(0usize);
    // The first row that does something, whenever the rows change.
    effect(move || {
        let first = rows.with(|r| r.iter().position(|r| !matches!(r, Row::Head(..))).unwrap_or(0));
        spawn(async move { picked.set(first) });
    });
    let scroller = element_ref();
    let step = move |by: isize| {
        rows.with_untracked(|r| {
            let mut at = picked.get_untracked() as isize;
            loop {
                at += by;
                match r.get(at.max(0) as usize) {
                    Some(Row::Head(..)) if at > 0 => {}
                    Some(row) if at >= 0 && !matches!(row, Row::Head(..)) => {
                        picked.set(at as usize);
                        // As far down the view as it is in the list: always in sight.
                        let far = Percentage(at as f32 / r.len() as f32);
                        return scroller.scroll_to_index(at as u32, far, Points(0.0), false);
                    }
                    _ => return,
                }
            }
        });
    };
    let keys = KeyOptions { when: When::Always, repeat: true, ..Default::default() };
    on_key_with("down", keys, move |_| step(1));
    on_key_with("up", keys, move |_| step(-1));
    let take = move |at: usize| {
        if let Some(row) = rows.with_untracked(|r| r.get(at).cloned()) {
            choose(row, error);
        }
    };
    let phone = is_phone();
    let offered = computed(move || match what {
        Palette::Find => read(|s| chips(&query.get(), &results.get(), s)),
        _ => Vec::new(),
    });
    let held = computed(move || read(|s| lite_ui::space_notice(s.nav.space(), s).filter(|_| what == Palette::Find)));
    let space = peek(|s| s.store.space(s.nav.space()).map(|c| c.name.clone()).unwrap_or_default());
    dialog()
        .presentation(if phone { ModalPresentation::PageSheet } else { ModalPresentation::FullScreen })
        .label(if what == Palette::Make { "Create" } else { "Search" })
        .animation(if phone { ModalAnimation::Slide } else { ModalAnimation::Fade })
        .on_cancel(shut)
        .flex_1()
        .items_center()
        .pt(px(if phone { 0.0 } else { 90.0 }))
        // A press beside the card closes it.
        .child(
            view()
                .absolute()
                .inset(px(0.0))
                .bg(move || if phone { theme().popover } else { black().opacity(0.35).into() })
                .on_press(shut),
        )
        .child(
            view()
                .w(if phone { relative(1.0) } else { px(620.0).into() })
                .h(px(if phone { 640.0 } else { 460.0 }))
                .rounded(px(14.0))
                .bg(|| theme().popover)
                .border_1()
                .border_color(|| theme().border)
                .shadow_lg()
                .overflow_hidden()
                .child(view().flex_row().items_center().px(px(18.0)).gap(px(10.0)).child(
                    input()
                        .flex_1()
                        .value(move || query.get())
                        .on_change(move |q: &str| query.set(q.to_owned()))
                        .on_submit(move |_: &str| take(picked.get_untracked()))
                        .submit_behavior(SubmitBehavior::Submit)
                        .auto_focus(true)
                        .auto_correct(false)
                        .placeholder(if what == Palette::Make { "What to create…" } else { "Search this space…" })
                        .label(if what == Palette::Make { "What to create" } else { "Search this space" })
                        .text_size(px(16.0))
                        .text_color(|| theme().foreground)
                        .h(px(52.0)),
                ).child(when(move || query.with(|q| !q.is_empty()), move || {
                    shell::tool("×", "Clear", move || query.set(String::new()))
                })).child(
                    text(space)
                        .text_size(px(12.0))
                        .number_of_lines(1)
                        .max_w(px(150.0))
                        .text_color(|| theme().muted_foreground),
                ))
                .child(view().h(px(1.0)).bg(|| theme().border))
                .child(when(move || offered.with(|o| !o.is_empty()), move || {
                    let row = view().test_id("search-types").flex_row().gap(px(6.0)).px(px(14.0)).py(px(8.0));
                    scroll().horizontal().flex_grow(0.0).flex_shrink(0.0).child(row.child(each(offered, |c| c.key.clone(), move |chip, _| {
                        type_chip(chip, picked_types)
                    })))
                }))
                .child(dynamic(move || {
                    let notice = held.get()?;
                    let action = notice.action.map(|a| {
                        let label = a.label();
                        quiet(label, move || act(|s| a.run(s)))
                    });
                    let line = text(notice.text).text_size(px(12.0)).text_color(|| theme().muted_foreground);
                    Some(view().flex_row().items_center().gap(px(10.0)).px(px(18.0)).pb(px(6.0)).child(line).child(action))
                }))
                .child(when(move || error.with(|e| !e.is_empty()), move || {
                    text(move || SharedString::from(error.get())).p(px(14.0)).text_color(|| theme().destructive)
                }))
                .child(when(move || rows.with(Vec::is_empty), move || {
                    text(move || match what {
                        Palette::Make => "No matching type",
                        _ if searching.get() => "Searching…",
                        _ => "Nothing here yet",
                    })
                        .p(px(18.0))
                        .text_size(px(13.0))
                        .text_color(|| theme().muted_foreground)
                }))
                .child(
                    list(move || rows.with(Vec::len), move |at| {
                        let row = computed(move || rows.with(|r| r.get(at.index()).cloned()));
                        dynamic(move || {
                            let row = row.get()?;
                            Some(drawn(row, at.index(), picked, query.with_untracked(|q| q.trim().to_owned()), take))
                        })
                    }).keyboard_taps(KeyboardTaps::Handled)
                    .element_ref(&scroller)
                    .estimated_item_size(row_line())
                    .p(px(6.0))
                    .flex_1(),
                )
                .child((!phone).then(|| {
                    let hint = |line: &'static str| text(line).text_size(px(11.0)).text_color(|| theme().muted_foreground);
                    view()
                        .flex_row()
                        .gap(px(16.0))
                        .px(px(18.0))
                        .py(px(8.0))
                        .border_t_1()
                        .border_color(|| theme().border)
                        .child(hint("↑↓ move"))
                        .child(hint("↵ open"))
                        .child(hint("esc close"))
                })),
        )
}

/// A type the search can be narrowed to; several can be on at once.
fn type_chip(chip: ReadSignal<Chip>, on: Signal<Vec<String>>) -> impl IntoElement {
    let key = chip.with_untracked(|c| c.key.clone());
    let (of, pressed) = (key.clone(), key.clone());
    let picked = computed(move || on.with(|o| o.contains(&of)));
    let sign = peek(|s| type_icon(&s.store, &key, s.nav.space()));
    button()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .h(px(26.0))
        .px(px(10.0))
        .rounded(px(13.0))
        .bg(move || if picked.get() { theme().primary } else { theme().muted })
        .accessibility_state(move || AccessibilityState { selected: picked.get(), ..Default::default() })
        .on_press(move || {
            on.update(|o| match o.iter().position(|k| *k == pressed) {
                Some(at) => drop(o.remove(at)),
                None => o.push(pressed.clone()),
            });
        })
        .child(icon(move || (sign.clone(), String::new()), 13.0))
        .child(
            text(move || {
                chip.with(|c| match c.count {
                    Some(n) => format!("{} {n}", c.name),
                    None => c.name.clone(),
                })
            })
            .text_size(px(12.5))
            .text_color(move || if picked.get() { theme().primary_foreground } else { theme().foreground }),
        )
}

/// `line` with the first place `q` is in it made to stand out.
fn marked(line: String, q: &str) -> Text {
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    let Some(at) = matches(&line, q).into_iter().next() else { return text(line) };
    let part = |s: &str| SharedString::from(s.to_owned());
    text(part(&line[..at.start]))
        .child(text(part(&line[at.clone()])).font_weight(FontWeight::BOLD).text_color(|| theme().primary))
        .child(text(part(&line[at.end..])))
}

fn drawn(row: Row, at: usize, picked: Signal<usize>, q: String, take: impl Fn(usize) + 'static) -> AnyElement {
    let mut under = String::new();
    let makes = !matches!(row, Row::Object { .. });
    let (sign, name, kind) = match row {
        Row::Head(sign, name, count) => {
            let line = |line: String| {
                text(line).text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().muted_foreground)
            };
            return view()
                .flex_row()
                .gap(px(5.0))
                .px(px(12.0))
                .pt(px(10.0))
                .pb(px(4.0))
                .child((!sign.is_empty()).then(|| icon(move || (sign.clone(), String::new()), 12.0)))
                .child(line(name).role(AccessibilityRole::Header))
                .child(count.map(|n| line(n.to_string())))
                .into_element();
        }
        Row::Object { icon, name, snippet, kind, .. } => {
            under = snippet;
            (icon, name, kind)
        }
        Row::Make { icon, name, titled, usual, .. } if titled.is_empty() => {
            (icon, name, if usual { "Default".to_owned() } else { String::new() })
        }
        Row::Make { icon, name, titled, .. } => (icon, format!("Create {} “{titled}”", name.to_lowercase()), String::new()),
        Row::Join { name, .. } => ("🔗".to_owned(), format!("Ask to join {name}"), String::new()),
    };
    let label = name.clone();
    button()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .min_h(row_line())
        .py(px(5.0))
        .px(px(12.0))
        .rounded(px(8.0))
        .accessibility_state(move || AccessibilityState { selected: picked.get() == at, ..Default::default() })
        .bg(move || if picked.get() == at { theme().accent } else { theme().popover })
        .hover(|s| s.bg(|| theme().accent))
        .on_press(move || take(at))
        .child(icon(move || (sign.clone(), label.clone()), 17.0))
        .child(
            view()
                .flex_1()
                .min_w(px(0.0))
                .child(marked(name, if makes { "" } else { &q }).text_size(px(14.0)).number_of_lines(1))
                .child((!under.is_empty()).then(|| {
                    marked(under, &q).text_size(px(12.0)).number_of_lines(1).text_color(|| theme().muted_foreground)
                })),
        )
        .child(text(kind).text_size(px(12.0)).text_color(|| theme().muted_foreground))
        .into_element()
}

fn choose(row: Row, error: Signal<String>) {
    match row {
        Row::Head(..) => {}
        Row::Join { blob, .. } => {
            shut();
            act(|s| join::ask(s, blob));
        }
        Row::Object { id, .. } => {
            shut();
            act(|s| navigate(Route::Object(id), s));
        }
        Row::Make { kind, titled, .. } => {
            let made = act(|s| {
                let space = current_space_id(s);
                match kind.as_str() {
                    "collection" => create_collection(&space, s),
                    "query" => create_query(&space, s),
                    _ => create_typed(&kind, &space, &titled, s),
                }
            });
            spawn(async move {
                match made.await {
                    Ok(_) => shut(),
                    Err(why) => error.set(why.to_string()),
                }
            });
        }
    }
}

/// What can be made: the space's usual type first, then a query and a collection, then the rest.
/// A type is found by its name or its key.
fn makes(q: &str, default: &str, s: &State) -> Vec<Row> {
    let q = q.trim().to_lowercase();
    let make = |kind: &str, icon: String, name: &str| Row::Make {
        kind: kind.to_owned(),
        icon,
        name: name.to_owned(),
        titled: String::new(),
        usual: kind == default,
    };
    let types = creatable_types(s);
    let space = s.nav.space();
    let (usual, rest): (Vec<_>, Vec<_>) = types.iter().partition(|t| t.key == default);
    let of = |t: &&roostr_core::create::CreatableType| make(&t.key, t.icon.clone(), &t.name);
    let fixed = [("query", "Query"), ("collection", "Collection")];
    let fixed = fixed.map(|(key, name)| make(key, type_glyph(&s.store, key, space), name));
    let all = usual.iter().map(of).chain(fixed).chain(rest.iter().map(of));
    let hit = |r: &Row| matches!(r, Row::Make { name, kind, .. } if name.to_lowercase().contains(&q) || kind.to_lowercase().contains(&q));
    all.filter(hit).collect()
}

/// What matches in the space: its types, then its objects by type, then an object named as
/// typed. A link to join a space is that and nothing else.
fn finds(q: &str, found: Vec<QueryRow>, types: &[String], default: &str, s: &State) -> Vec<Row> {
    if let Some((blob, link)) = join::link_in(q) {
        return vec![Row::Join { blob, name: join::called(&link) }];
    }
    let mut out = Vec::new();
    let space = s.nav.space();
    let named = matching_types(q, types, s);
    if !named.is_empty() {
        out.push(Row::Head(String::new(), "Types".to_owned(), None));
        out.extend(named.into_iter().map(|t| Row::Object {
            icon: if t.icon.is_empty() { type_icon(&s.store, &t.key, space) } else { t.icon },
            name: if t.name.is_empty() { t.key } else { t.name },
            id: t.id,
            snippet: String::new(),
            kind: "Type".to_owned(),
        }));
    }
    let asked = !q.trim().is_empty();
    for group in grouped(narrowed(&found, q, types), q, s) {
        let sign = if group.key.is_empty() { String::new() } else { type_icon(&s.store, &group.key, space) };
        out.push(Row::Head(sign, group.name, asked.then_some(group.rows.len())));
        out.extend(group.rows.into_iter().map(|r| {
            let name = r.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled".to_owned());
            let icon = object_icon(&s.store, field_str(&r.fields, "iconEmoji"), &r.type_key, space);
            Row::Object { icon, name, snippet: r.snippet.unwrap_or_default(), kind: type_name(s, &r.type_key), id: r.id }
        }));
    }
    // One type picked: that is what is made.
    let kind = if let [one] = types { one } else { default };
    if asked && !kind.is_empty() {
        out.push(Row::Make {
            kind: kind.to_owned(),
            icon: type_glyph(&s.store, kind, space),
            name: type_name(s, kind),
            titled: q.trim().to_owned(),
            usual: false,
        });
    }
    out
}
