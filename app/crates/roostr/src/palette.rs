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
use roostr_core::objects::{object_icon, type_glyph};
use roostr_core::relations::current_space_id;
use roostr_core::search::{asks, grouped, type_name};
use roostr_core::types::{QueryRow, field_str};
use roostr_core::{State, api};

use crate::live::{act, peek, read};
use crate::shell::icon;

/// A typed query waits this long for the next key before it asks the store.
const TYPED: Duration = Duration::from_millis(150);
const ROW: f32 = 34.0;

/// What the palette is open for.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub(crate) enum Palette {
    #[default]
    Shut,
    Find,
    Make,
}

pub(crate) fn open(what: Palette) {
    global::<Palette>().set(what);
}

#[derive(Clone, PartialEq)]
enum Row {
    Head(String),
    Object { id: String, icon: String, name: String, kind: String },
    Make { kind: String, icon: String, name: String, titled: String },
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
    let asked = peek(|s| default_type_key(&current_space_id(s), s));
    spawn(async move { default.set(asked.await) });
    if what == Palette::Find {
        // The next key drops the question before it.
        effect(move || {
            let q = query.get();
            spawn(async move {
                if !q.is_empty() {
                    timer(TYPED).await;
                }
                match act(|s| api::query(asks(&q, &[], s), s)).await {
                    Ok(found) => {
                        results.set(found.records);
                        error.set(String::new());
                    }
                    Err(why) => error.set(why.to_string()),
                }
            });
        });
    }
    let rows = computed(move || {
        let q = query.get();
        read(|s| match what {
            Palette::Make => makes(&q, &default.get(), s),
            _ => finds(&q, results.get(), &default.get(), s),
        })
    });
    let picked = signal(0usize);
    // The first row that does something, whenever the rows change.
    effect(move || {
        let first = rows.with(|r| r.iter().position(|r| !matches!(r, Row::Head(_))).unwrap_or(0));
        spawn(async move { picked.set(first) });
    });
    let step = move |by: isize| {
        rows.with_untracked(|r| {
            let mut at = picked.get_untracked() as isize;
            loop {
                at += by;
                match r.get(at.max(0) as usize) {
                    Some(Row::Head(_)) if at > 0 => {}
                    Some(row) if at >= 0 && !matches!(row, Row::Head(_)) => return picked.set(at as usize),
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
    let phone = window().width < px(720.0);
    dialog()
        .presentation(if phone { ModalPresentation::PageSheet } else { ModalPresentation::FullScreen })
        .label(if what == Palette::Make { "Create" } else { "Search" })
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
                .child(
                    input()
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
                        .px(px(18.0))
                        .h(px(52.0)),
                )
                .child(view().h(px(1.0)).bg(|| theme().border))
                .child(when(move || error.with(|e| !e.is_empty()), move || {
                    text(move || SharedString::from(error.get())).p(px(14.0)).text_color(|| theme().destructive)
                }))
                .child(
                    list(move || rows.with(Vec::len), move |at| {
                        let row = computed(move || rows.with(|r| r.get(at.index()).cloned()));
                        dynamic(move || Some(drawn(row.get()?, at.index(), picked, take)))
                    }).keyboard_taps(KeyboardTaps::Handled)
                    .estimated_item_size(px(ROW))
                    .p(px(6.0))
                    .flex_1(),
                ),
        )
}

fn drawn(row: Row, at: usize, picked: Signal<usize>, take: impl Fn(usize) + 'static) -> AnyElement {
    let (sign, name, kind) = match row {
        Row::Head(name) => {
            return text(name)
                .text_size(px(11.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(|| theme().muted_foreground)
                .px(px(12.0))
                .pt(px(10.0))
                .pb(px(4.0))
                .into_element();
        }
        Row::Object { icon, name, kind, .. } => (icon, name, kind),
        Row::Make { icon, name, titled, .. } if titled.is_empty() => (icon, name, String::new()),
        Row::Make { icon, name, titled, .. } => (icon, format!("Create {} “{titled}”", name.to_lowercase()), String::new()),
    };
    let label = name.clone();
    button()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .h(px(ROW))
        .px(px(12.0))
        .rounded(px(8.0))
        .bg(move || if picked.get() == at { theme().accent } else { theme().popover })
        .hover(|s| s.bg(|| theme().accent))
        .on_press(move || take(at))
        .child(icon(move || (sign.clone(), label.clone()), 17.0))
        .child(text(name).text_size(px(14.0)).number_of_lines(1).flex_1())
        .child(text(kind).text_size(px(12.0)).text_color(|| theme().muted_foreground))
        .into_element()
}

fn choose(row: Row, error: Signal<String>) {
    match row {
        Row::Head(_) => {}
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
fn makes(q: &str, default: &str, s: &State) -> Vec<Row> {
    let q = q.trim().to_lowercase();
    let make = |kind: &str, icon: String, name: &str| Row::Make {
        kind: kind.to_owned(),
        icon,
        name: name.to_owned(),
        titled: String::new(),
    };
    let types = creatable_types(s);
    let space = s.nav.space();
    let (usual, rest): (Vec<_>, Vec<_>) = types.iter().partition(|t| t.key == default);
    let of = |t: &&roostr_core::create::CreatableType| make(&t.key, t.icon.clone(), &t.name);
    let fixed = [("query", "Query"), ("collection", "Collection")];
    let fixed = fixed.map(|(key, name)| make(key, type_glyph(&s.store, key, space), name));
    let all = usual.iter().map(of).chain(fixed).chain(rest.iter().map(of));
    all.filter(|r| matches!(r, Row::Make { name, .. } if name.to_lowercase().contains(&q))).collect()
}

/// What matches in the space, by type, and an object named as typed.
fn finds(q: &str, found: Vec<QueryRow>, default: &str, s: &State) -> Vec<Row> {
    let mut out = Vec::new();
    for group in grouped(found, q, s) {
        out.push(Row::Head(group.name));
        out.extend(group.rows.into_iter().map(|r| {
            let name = r.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "Untitled".to_owned());
            let icon = object_icon(&s.store, field_str(&r.fields, "iconEmoji"), &r.type_key, s.nav.space());
            Row::Object { id: r.id, icon, name, kind: type_name(s, &r.type_key) }
        }));
    }
    let titled = q.trim();
    if !titled.is_empty() && !default.is_empty() {
        out.push(Row::Make {
            kind: default.to_owned(),
            icon: type_glyph(&s.store, default, s.nav.space()),
            name: type_name(s, default),
            titled: titled.to_owned(),
        });
    }
    out
}
