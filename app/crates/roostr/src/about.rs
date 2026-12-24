//! The line under an object's title: its type, who runs it, and what links to it.

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::objects::object_icon;
use roostr_core::relations::object_space_id;
use roostr_core::types::{QueryRow, field_str};
use roostr_core::{lite, lite_ui};
use roostr_props::meta;

use crate::live::{act, computed, peek, read};
use crate::props::{Pick, picks, popped};
use crate::table::{follow_commits, open};

/// The room the line takes; a page's text leaves it free under the title.
pub(crate) const TALL: f32 = 40.0;

/// The line under the title of `id`, [`TALL`] high.
pub(crate) fn about(id: String) -> impl IntoElement {
    let of = id.clone();
    let what = computed(move || {
        read(|s| {
            let object = s.store.object(&of)?;
            let space = object_space_id(&s.store, &object.fields);
            Some((meta::kind(&object, &space, s), meta::runner(&object, s)))
        })
    });
    let kind = dynamic(move || {
        let kind = what.with(|w| w.as_ref().map(|w| w.0.clone()))?;
        Some(badge(kind.icon, kind.name, "Type".to_owned(), kind.id))
    });
    let runner = dynamic(move || {
        let runner = what.with(|w| w.as_ref().and_then(|w| w.1.clone()))?;
        Some(badge(runner.icon, runner.name, runner.says, runner.id))
    });
    scroll()
        .keyboard_taps(KeyboardTaps::Handled)
        .horizontal()
        .h(px(TALL))
        .flex_grow(0.0)
        .child(view().h(px(28.0)).flex_row().items_center().gap(px(6.0)).px(crate::shell::margin).child(kind).child(runner).child(backlinks(id.clone())).child(held(id)))
}

fn look() -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(5.0))
        .h(px(24.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(|| theme().muted)
}

fn small(line: impl IntoReactive<SharedString>) -> Text {
    text(line).text_size(px(12.5)).number_of_lines(1).text_color(|| theme().foreground)
}

/// `says` in full what `name` is short for; a press opens `to`.
fn badge(icon: String, name: String, says: String, to: Option<String>) -> impl IntoElement {
    let shown = look().label(format!("{says}: {name}")).tooltip(small(says)).child((!icon.is_empty()).then(|| small(icon))).child(small(name));
    match to {
        Some(id) => shown.hover(|s| s.bg(|| theme().accent)).on_press(move || open(id.clone())),
        None => shown,
    }
}

/// How many objects link here, and which.
fn backlinks(id: String) -> impl IntoElement {
    let rows = signal(Vec::<QueryRow>::new());
    let load = move || {
        let asked = act(|s| meta::backlinks(&id, s));
        spawn(async move {
            match asked.await {
                Ok(found) if rows.with_untracked(|r| *r != found) => rows.set(found),
                Ok(_) => {}
                Err(why) => log::error!("backlinks: {why:#}"),
            }
        });
    };
    spawn({
        let load = load.clone();
        async move { load() }
    });
    follow_commits(load);
    let opened = signal(false);
    when(move || rows.with(|r| !r.is_empty()), move || {
        let sign = look().hover(|s| s.bg(|| theme().accent)).child(small(move || SharedString::from(meta::backlinks_label(rows.with(Vec::len)))));
        popped(opened, sign, move || {
            let all = move |q: &str| {
                rows.with(|rows| {
                    peek(|s| {
                        let pick = |r: &QueryRow| Pick {
                            id: r.id.clone(),
                            icon: object_icon(&s.store, field_str(&r.fields, "iconEmoji"), &r.type_key, field_str(&r.fields, "channel")),
                            name: roostr_views::query::row_name(r),
                            color: None,
                            chosen: false,
                        };
                        rows.iter().map(pick).filter(|p| p.name.to_lowercase().contains(q)).collect()
                    })
                })
            };
            view()
                .child(text("Linked from").text_size(px(11.0)).font_weight(FontWeight::SEMIBOLD).px(px(8.0)).pt(px(4.0)).text_color(|| theme().muted_foreground))
                .child(picks(all, move |p| {
                    opened.set(false);
                    open(p.id);
                }, None))
        })
    })
}

/// A device that holds part of the account knows only the backlinks it holds: this gets the rest.
fn held(id: String) -> impl IntoElement {
    let space = peek(|s| s.store.object(&id).map(|o| object_space_id(&s.store, &o.fields))).unwrap_or_default();
    let of = space.clone();
    let says = computed(move || {
        read(|s| {
            let status = lite::status(s).filter(|l| !l.is_full(&of))?;
            Some(status.loading(&of).map_or_else(|| lite_ui::LOAD_SPACE.to_owned(), lite_ui::loading_text))
        })
    });
    dynamic(move || {
        let (line, space) = (says.get()?, space.clone());
        Some(look().tooltip(small("Backlinks are from what this device holds")).on_press(move || act(|s| lite_ui::load_space(&space, s))).child(small(line)))
    })
}
