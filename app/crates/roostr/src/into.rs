//! Turning what is written into an object of its own.

use nsh_base::rich_editor::model::{Attrs, Node};
use nsh_base::rich_editor::state::TextSelection;
use nsh_core::prelude::*;
use roostr_core::create::{creatable_types, from_type};
use roostr_core::pages::{Kind, kind_of};
use roostr_core::types::{Fields, Object, Value};
use roostr_page::{Page, diff, insert, read as read_doc, schema};
use serde_json::json;

use crate::editor::{Paper, is_open, write};
use crate::live::{act, peek, read};
use crate::props::{Pick, picks};

/// The types something can become.
pub(crate) fn types(pick: impl Fn(String) + 'static) -> impl IntoElement {
    let all = |q: &str| {
        read(creatable_types)
            .into_iter()
            .filter(|t| t.name.to_lowercase().contains(q))
            .map(|t| Pick { id: t.key, icon: t.icon, name: t.name, color: None, chosen: false })
            .collect()
    };
    picks(all, move |p: Pick| pick(p.id), None)
}

/// A new object of `kind` in the page's space, named by the first words of `text`.
fn make(paper: &Paper, text: &str, kind: &str) -> impl Future<Output = anyhow::Result<String>> + use<> {
    let name: String = text.trim().chars().take(NAME).collect();
    let name = if name.is_empty() { "Untitled".to_owned() } else { name };
    let fields = Fields::from([("channel".to_owned(), Value::string(paper.space()))]);
    act(|s| from_type(&name, kind, fields, s))
}

/// Says what went wrong, unless the page is closed.
fn say(paper: &Paper, why: String) {
    if !paper.trouble.try_set(why.clone()) {
        log::error!("{why}");
    }
}

/// The selected words become an object's name, and here a mention of it.
pub(crate) fn words(paper: &Paper, kind: String) {
    let state = paper.session.state();
    let (from, to) = (state.selection().from(), state.selection().to());
    let words = state.doc().text_between(from, to, Some(" "), None);
    let (made, paper) = (make(paper, &words, &kind), paper.clone());
    Owner::detached().run(|| {
        spawn(async move {
            let id = match made.await {
                Ok(id) => id,
                Err(why) => return say(&paper, format!("“{words}” was not made an object: {why:#}")),
            };
            let same = |doc: &Node| to <= doc.content().size() && doc.text_between(from, to, Some(" "), None) == words;
            let marked = is_open(&paper.session)
                && paper.change(|tr| {
                    let mark = schema().mark("mention", Some(Attrs::from([("param".to_owned(), json!(id))])));
                    let done = same(tr.doc()) && tr.add_mark(from, to, mark.expect("a mention")).is_ok();
                    // The bar goes with the selection.
                    let caret = TextSelection::create(tr.doc(), to, None);
                    tr.set_selection(caret);
                    done
                });
            if !marked {
                say(&paper, format!("“{words}” is an object now, but the page changed meanwhile: link to it with / Link to object."));
            }
            act(|s| s.store.refresh_all());
        })
    });
}

/// The block starting at `at` becomes an object: its line the name, what is under it the page.
/// What a name can't hold, as a picture or a long line, goes into the page too.
/// A link to the object takes its place.
pub(crate) fn block(paper: &Paper, at: usize, kind: String) {
    let Some(block) = paper.session.state().doc().node_at(at) else { return };
    let text = block.child(0).text_content();
    let (made, paper) = (make(paper, &text, &kind), paper.clone());
    Owner::detached().run(|| {
        spawn(async move {
            let id = match made.await {
                Ok(id) => id,
                Err(why) => return say(&paper, format!("“{text}” was not made an object: {why:#}")),
            };
            let first = if named(block.child(0)) { 1 } else { 0 };
            for op in diff(&Page::default(), &page_of(&block, first)) {
                if let Err(why) = act(|s| write(&id, op, s)).await {
                    act(|s| s.store.refresh_all());
                    return say(&paper, format!("Not all of “{text}” is in its object, so it stays here too: {why:#}"));
                }
            }
            act(|s| s.store.refresh_all());
            let replaced = is_open(&paper.session)
                && paper.change(|tr| {
                    let link = insert::node_of(&insert::object_link(&id));
                    let end = at + block.node_size();
                    // Its blocks may have been given their ids since; the words are what counts.
                    tr.doc().node_at(at).is_some_and(|now| now.node_size() == block.node_size() && now.text_content() == block.text_content())
                        && tr.replace(at, end, nsh_base::rich_editor::model::Slice::new(link.into(), 0, 0)).is_ok()
                });
            if !replaced {
                say(&paper, format!("“{text}” is an object now, but the page changed meanwhile, so it stays here too."));
            }
        })
    });
}

/// Whether lines of this page can go into the object `id`: another page of the same space.
pub(crate) fn takes_lines(paper: &Paper, id: &str) -> bool {
    let space = paper.space();
    // What it is, from the list: the object itself may not be loaded. A tool's page may be locked.
    let found = peek(|s| {
        let there = s.store.summary(id)?;
        let of = Object { type_key: there.type_key.clone(), ..Object::default() };
        let page = matches!(kind_of(&of), Kind::Document { .. }) && there.type_key != "tool";
        Some(page && (there.channel_id == space || there.channel_id.is_empty()))
    });
    id != &*paper.id && found == Some(true)
}

/// Puts the blocks starting at `blocks` at the end of the object `id`, and takes them away here
/// once they are there, unless they are only copied.
pub(crate) fn send(paper: &Paper, blocks: &[usize], id: String, copies: bool) {
    let doc = paper.session.state().doc().clone();
    let blocks: Vec<(usize, Node)> = blocks.iter().filter_map(|at| Some((*at, doc.node_at(*at)?))).collect();
    let paper = paper.clone();
    Owner::detached().run(|| {
        spawn(async move {
            let page = page_from(blocks.iter().map(|(_, block)| block.clone()).collect());
            for op in diff(&Page::default(), &page) {
                if let Err(why) = act(|s| write(&id, op, s)).await {
                    act(|s| s.store.refresh_all());
                    return say(&paper, format!("Not all of the lines went into the object, so they stay here too: {why:#}"));
                }
            }
            act(|s| s.store.refresh_all());
            if copies {
                return;
            }
            let starts: Vec<usize> = blocks.iter().map(|(at, _)| *at).collect();
            let gone = is_open(&paper.session)
                && paper.change(|tr| {
                    let same = |(at, was): &(usize, Node)| {
                        tr.doc().node_at(*at).is_some_and(|now| now.node_size() == was.node_size() && now.text_content() == was.text_content())
                    };
                    blocks.iter().all(same) && insert::remove(tr, &starts)
                });
            if !gone {
                say(&paper, "The lines are in the object now, but the page changed meanwhile, so they stay here too.".to_owned());
            }
        })
    });
}

/// How much of a text an object's name takes.
const NAME: usize = 120;

/// Whether an object's name says all that `line` does. A long one, or one with links in it, goes
/// into the object as well.
fn named(line: &Node) -> bool {
    let links = |run: &Node| run.marks().iter().any(|m| matches!(m.ty().name(), "link" | "mention" | "object"));
    line.is_textblock() && line.text_content().trim().chars().count() <= NAME && !line.content().iter().any(links)
}

/// The children of `block` from the `first` on as a page of their own.
fn page_of(block: &Node, first: usize) -> Page {
    let nodes: Vec<Node> = match first {
        // It goes in whole.
        0 => vec![block.clone()],
        _ => (first..block.child_count()).map(|i| block.child(i).clone()).collect(),
    };
    page_from(nodes)
}

fn page_from(nodes: Vec<Node>) -> Page {
    if nodes.is_empty() {
        return Page::default();
    }
    let doc = schema().node("doc", None, nodes.into(), Vec::new()).expect("a page of blocks");
    read_doc(&doc, &Default::default(), &mut || uuid::Uuid::new_v4().to_string())
}
