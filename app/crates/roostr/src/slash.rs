//! The `/` menu of a page: what a line can become, and what can go under it.

use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use nsh_base::rich_editor::extensions::suggestion::{
    SuggestionOptions, SuggestionTrigger, set_suggestion_open, suggestion, suggestion_state,
};
use nsh_base::rich_editor::state::Plugin;
use nsh_base::rich_editor::view::{EditorSession, SessionEventKind};
use nsh_base::{button, theme};
use nsh_core::prelude::*;
use roostr_core::objects::{object_icon, relation_emoji};
use roostr_core::relations::{empty_value_for, object_space_id, space_relations};
use roostr_core::types::{Block, is_system_type, style};
use roostr_core::{State, api};
use roostr_doc::embed;
use roostr_page::insert::{self, As, Pasted};
use roostr_props::rows::row_label;

use crate::chat::panel;
use crate::editor::{Paper, change};
use crate::files::{Want, choose as choose_files};
use crate::live::{act, computed, read};
use crate::props::{Pick, formats, menu_row, picks, plain};
use crate::table::getting;
use crate::uploads;

const KEY: &str = "slash";
fn line() -> Points {
    px(crate::shell::menu_line().0.max(32.0))
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum What {
    Line(u32),
    Table,
    Divider(&'static str),
    Object,
    File,
    Property,
}

/// Sign, name, other words that find it, and what it does.
pub(crate) type Entry = (&'static str, &'static str, &'static str, What);

pub(crate) const ENTRIES: [Entry; 17] = [
    ("Ag", "Text", "paragraph plain", What::Line(style::PARAGRAPH)),
    ("H1", "Heading 1", "h1 title big", What::Line(style::HEADER1)),
    ("H2", "Heading 2", "h2 medium", What::Line(style::HEADER2)),
    ("H3", "Heading 3", "h3 small", What::Line(style::HEADER3)),
    ("☑", "Checkbox", "todo task check", What::Line(style::CHECKBOX)),
    ("•", "Bulleted list", "bullet ul", What::Line(style::BULLET)),
    ("1.", "Numbered list", "number ol", What::Line(style::NUMBERED)),
    ("▸", "Toggle", "collapse fold", What::Line(style::TOGGLE)),
    ("❝", "Quote", "blockquote", What::Line(style::QUOTE)),
    ("❑", "Callout", "box note", What::Line(style::CALLOUT)),
    ("</>", "Code", "snippet mono", What::Line(style::CODE)),
    ("⊞", "Table", "grid", What::Table),
    ("—", "Line divider", "hr separator", What::Divider("line")),
    ("···", "Dots divider", "separator", What::Divider("dots")),
    ("🔗", "Link to object", "page existing", What::Object),
    ("📎", "Image or file", "picture photo pdf upload attach", What::File),
    ("≔", "Property", "relation field", What::Property),
];

/// Follows a `/` typed at a line's start, after a space, a bracket or a quote.
pub(crate) fn plugin() -> Plugin {
    let mut trigger = SuggestionTrigger::default();
    trigger.char = "/".to_owned();
    trigger.allowed_prefixes = Some([" ", "(", "[", "\"", "'", "“", "‘", "\n"].map(str::to_owned).to_vec());
    let mut options = SuggestionOptions::default();
    options.key = KEY.to_owned();
    options.trigger = trigger;
    // A table's cell and code hold text only.
    options.allow = Some(Arc::new(|state, range, _| {
        state.doc().resolve(range.from).is_ok_and(|at| {
            at.parent().ty().name() == "line" && at.node(at.depth - 1).ty().name() == "block"
        })
    }));
    options.capture_keys = ["ArrowUp", "ArrowDown", "Enter", "Tab"].map(str::to_owned).to_vec();
    suggestion(options)
}

/// What is typed after the `/`, and where.
#[derive(Clone, Debug, PartialEq)]
struct Typed {
    at: Range<usize>,
    query: String,
}

/// A menu that took the `/`'s place: what it puts in goes at `at`.
#[derive(Clone, PartialEq)]
struct Choosing {
    what: What,
    place: Bounds<Points>,
}

pub(crate) fn slash(paper: Paper) -> impl IntoElement {
    let (id, session, trouble) = (paper.id.to_string(), paper.session.clone(), paper.trouble);
    let space = paper.space();
    let typed = signal(None::<Typed>);
    let picked = signal(0usize);
    let choosing = signal(None::<Choosing>);
    let found = computed(move || {
        let q = typed.with(|t| t.as_ref().map(|t| t.query.to_lowercase()));
        let Some(q) = q else { return Vec::new() };
        let mut hits: Vec<Entry> = ENTRIES
            .into_iter()
            .filter(|(_, name, words, _)| name.to_lowercase().contains(&q) || words.split(' ').any(|w| w.starts_with(&q)))
            .collect();
        hits.sort_by_key(|(_, name, ..)| !name.to_lowercase().starts_with(&q));
        hits
    });
    let of = session.clone();
    let take = move |at: usize| {
        let (Some(entry), Some(typed)) = (found.with_untracked(|f| f.get(at).copied()), typed.get_untracked()) else {
            return;
        };
        match entry.3 {
            What::Line(kind) => drop(change(&of, |tr| insert::become_kind(tr, typed.at.clone(), kind))),
            What::Table => put(&of, typed.at, &insert::table(3, 3)),
            What::Divider(look) => put(&of, typed.at, &insert::divider(look)),
            What::File => add_files(paper.clone(), typed.at),
            what => {
                let place = of.page_coords_at_pos(typed.at.start).unwrap_or_default();
                // The `/` goes; the choice comes where the caret is then.
                change(&of, |tr| tr.delete(typed.at.start, typed.at.end).is_ok());
                choosing.set(Some(Choosing { what, place }));
            }
        }
    };
    let take = std::rc::Rc::new(take);

    // The editor says when something changed; its keys come through its state.
    let (tell, mut heard) = unbounded::<()>();
    let listening = session.on(
        SessionEventKind::Transaction,
        Arc::new(move |_| {
            let _ = tell.unbounded_send(());
        }),
    );
    let ended = session.clone();
    cleanup(move || ended.off(listening));
    let (of, chosen) = (session.clone(), take.clone());
    spawn(async move {
        let mut keys = 0;
        while heard.next().await.is_some() {
            let state = suggestion_state(&of.state(), KEY).filter(|s| s.active);
            let now = state.as_ref().map(|s| Typed {
                at: s.range.from..s.range.to,
                query: s.query.clone().unwrap_or_default(),
            });
            if typed.with_untracked(|t| *t != now) {
                picked.set(0);
                typed.set(now);
                // With nothing to offer, Return is the page's again.
                let any = found.with_untracked(|f| !f.is_empty());
                if state.as_ref().is_some_and(|s| s.open != any) {
                    of.run(&set_suggestion_open(KEY, any));
                }
            }
            let Some(state) = state else { continue };
            if state.key_count == keys {
                continue;
            }
            keys = state.key_count;
            let n = found.with_untracked(Vec::len);
            match state.last_key.as_deref() {
                _ if n == 0 => {}
                Some("ArrowDown") => picked.set((picked.get_untracked() + 1) % n),
                Some("ArrowUp") => picked.set((picked.get_untracked() + n - 1) % n),
                Some("Enter" | "Tab") => chosen(picked.get_untracked()),
                _ => {}
            }
        }
    });

    let at = {
        let of = session.clone();
        move || typed.with(|t| t.as_ref().and_then(|t| of.page_coords_at_pos(t.at.start))).unwrap_or_default()
    };
    view()
        .child(when(move || found.with(|f| !f.is_empty()), move || {
            let take = take.clone();
            let rows = move |row: Position| {
                let i = row.index();
                let take = take.clone();
                button()
                    .flex_row()
                    .items_center()
                    .gap(px(10.0))
                    .h(line)
                    .px(px(8.0))
                    .rounded(px(6.0))
                    .bg(move || if picked.get() == i { theme().accent } else { theme().popover })
                    .hover(|s| s.bg(|| theme().accent))
                    .on_press(move || take(i))
                    .child(dynamic(move || {
                        let (sign, name, ..) = found.with(|f| f.get(i).copied())?;
                        let sign = text(sign).text_size(px(12.0)).w(px(26.0)).text_color(|| theme().muted_foreground);
                        Some(view().flex_row().items_center().gap(px(8.0)).child(sign).child(plain(name)))
                    }))
            };
            overlay().anchor_bounds(at.clone()).placement(Placement::Bottom).align(Align::Start).offset(px(4.0)).child(
                panel().w(px(250.0)).child(
                    list(move || found.with(Vec::len), rows).keyboard_taps(KeyboardTaps::Handled)
                        .estimated_item_size(line())
                        .h(move || px((found.with(Vec::len) as f32 * line().0).min(300.0))),
                ),
            )
        }))
        .child(dynamic(move || {
            let now = choosing.get()?;
            let (id, session, space) = (id.clone(), session.clone(), space.clone());
            Some(untracked(|| choose(id, space, session, now, choosing)))
        }))
        .child(when(move || trouble.with(|t| !t.is_empty()), move || {
            button()
                .px(crate::shell::margin)
                .on_press(move || trouble.set(String::new()))
                .child(text(move || SharedString::from(trouble.get())).text_size(px(12.0)).text_color(|| theme().destructive))
        }))
}

fn put(session: &EditorSession, at: Range<usize>, held: &[Block]) {
    change(session, |tr| insert::place(tr, at, held));
}

/// Puts `held` where the caret is now.
fn put_here(session: &EditorSession, held: &[Block]) {
    let at = session.state().selection().to();
    put(session, at..at, held);
}

/// Asks for files, and puts them where the `/` was.
fn add_files(paper: Paper, typed: Range<usize>) {
    paper.change(|tr| tr.delete(typed.start, typed.end).is_ok());
    // The menu is gone by the time they are chosen.
    let put = async move {
        let files = choose_files(Want::Files).await.into_iter().map(|f| (f.name, f.mime, f.bytes)).collect();
        uploads::add_here(&paper, files);
    };
    Owner::detached().run(|| spawn(put));
}

/// What a link that was pasted by itself should be. It is something already: choosing nothing
/// keeps that.
pub(crate) fn paste_as(paper: Paper, pasted: Signal<Option<Pasted>>) -> impl IntoElement {
    // Typing on is choosing nothing. The paste itself is told after it was made.
    let of = paper.session.clone();
    let made = signal(None);
    effect(move || {
        if pasted.with(Option::is_some) {
            let doc = of.state().doc().clone();
            spawn(async move { made.set(Some(doc)) });
        }
    });
    let revision = crate::handle::revisions(&paper.session, || {});
    let of = paper.session.clone();
    dynamic(move || {
        let link = pasted.get()?;
        revision.get();
        let same = made.with(|m| {
            m.as_ref().is_none_or(|doc: &nsh_base::rich_editor::model::Node| {
                doc.text_content() == of.state().doc().text_content() && doc.content().size() == of.state().doc().content().size()
            })
        });
        if !same {
            spawn(async move { pasted.set(None) });
            return None;
        }
        let session = of.clone();
        let at = if link.block { link.at } else { link.at + link.url.encode_utf16().count() };
        let place = match link.block {
            true => session.page_node_rect(at),
            false => session.page_coords_at_pos(at),
        }?;
        let plays = embed::processor_for_url(&link.url).is_some();
        let now = match (link.block, plays) {
            (true, true) => As::Player,
            (true, false) => As::Card,
            (false, _) => As::Link,
        };
        let row = |to: As, name: &'static str| {
            let (session, link) = (session.clone(), link.clone());
            menu_row(move || {
                pasted.set(None);
                if to != now {
                    change(&session, |tr| insert::paste_as(tr, &link, to));
                }
                session.focus();
            })
            .justify_between()
            .child(plain(name))
            .child((to == now).then(|| plain("✓")))
        };
        Some(
            overlay()
                .anchor_bounds(move || place)
                .placement(Placement::Bottom)
                .align(Align::Start)
                .offset(px(4.0))
                .on_press_outside(move |_: &Point<Points>| pasted.set(None))
                .on_cancel(move || pasted.set(None))
                .child(
                    panel()
                        .w(px(170.0))
                        .child(text("Paste as").text_size(px(11.0)).px(px(8.0)).py(px(4.0)).text_color(|| theme().muted_foreground))
                        .child(plays.then(|| row(As::Player, "Player")))
                        .child(row(As::Card, "Bookmark"))
                        .child(row(As::Link, "Link"))
                        .child(row(As::Text, "Text")),
                ),
        )
    })
}

/// The object or the property that goes in, searched for where the `/` was.
fn choose(
    id: String,
    space: String,
    session: EditorSession,
    now: Choosing,
    choosing: Signal<Option<Choosing>>,
) -> impl IntoElement {
    let property = now.what == What::Property;
    let of = id.clone();
    let put = Rc::new(move |key: &str| {
        choosing.set(None);
        if property {
            give(&id, key);
            put_here(&session, &insert::property(key));
        } else {
            put_here(&session, &insert::object_link(key));
        }
        session.focus();
    });
    // A property that isn't there yet: its name, then what it holds.
    let naming = signal(None::<String>);
    let list = dynamic(move || {
        let (put, made, of, home) = (put.clone(), put.clone(), of.clone(), space.clone());
        if let Some(name) = naming.get() {
            return Some(formats(name, home, move |rel| made(&rel.key)).into_element());
        }
        let new = property.then(|| ("property".to_owned(), Rc::new(move |name| naming.set(Some(name))) as Rc<dyn Fn(String)>));
        let getting = (!property).then(|| getting(space.clone()));
        let all = move |q: &str| read(|s| if property { properties(&home, q, s) } else { objects(&of, &home, q, s) });
        Some(untracked(|| view().child(picks(all, move |p| put(&p.id), new)).child(getting)).into_element())
    });
    overlay()
        .anchor_bounds(move || now.place)
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(4.0))
        .on_press_outside(move |_: &Point<Points>| choosing.set(None))
        .on_cancel(move || choosing.set(None))
        .child(panel().w(px(290.0)).child(list))
}

/// A property shown in the page is one the object has.
fn give(id: &str, key: &str) {
    act(|s| {
        let Some(object) = s.store.object(id).filter(|o| o.field(key).is_none()) else { return };
        let space = object_space_id(&s.store, &object.fields);
        let relations = space_relations(&s.store.relations, &space);
        let format = relations.iter().find(|r| r.key == key).map(|r| r.format.clone()).unwrap_or_default();
        api::note::set_field(id, key, empty_value_for(&format), s).detach_and_log_err(&s.rt);
    });
}

fn properties(space: &str, q: &str, s: &State) -> Vec<Pick> {
    space_relations(&s.store.relations, space)
        .into_iter()
        .filter(|r| !r.hidden && !roostr_core::relations::is_reserved_key(&r.key))
        .filter(|r| row_label(r).to_lowercase().contains(q))
        .map(|r| Pick {
            id: r.key.clone(),
            icon: relation_emoji(&s.store, r, None, space).unwrap_or_default(),
            name: row_label(r),
            color: None,
            chosen: false,
        })
        .collect()
}

fn objects(of: &str, space: &str, q: &str, s: &State) -> Vec<Pick> {
    s.store
        .summaries
        .iter()
        .filter(|o| o.id != of && o.channel_id == space && !is_system_type(&o.type_key))
        .filter(|o| !o.name.is_empty() && o.name.to_lowercase().contains(q))
        .take(60)
        .map(|o| Pick {
            id: o.id.clone(),
            icon: object_icon(&s.store, &o.icon, &o.type_key, space),
            name: o.name.clone(),
            color: None,
            chosen: false,
        })
        .collect()
}
