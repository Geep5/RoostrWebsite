//! How a page's blocks look: the mark before a list item, and the blocks the text editor holds
//! sealed (a table, a bookmark, a file).

use std::collections::{BTreeMap, HashSet};
use std::sync::{Arc, Mutex};

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{
    Decoration, DecorationSet, EditorState, Plugin, PluginSpec,
};
use nsh_base::rich_editor::view::{EditorSession, NodeView, NodeViewCx, NodeViews};
use nsh_base::{button, checkbox, theme};
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::object_icon;
use roostr_core::types::{Block, layout, style};
use serde_json::json;

use crate::live::{act, peek, read};
use crate::shell::icon;

pub(crate) fn views(toggles: Toggles) -> NodeViews {
    NodeViews::new()
        .with("line", Arc::new(Line { toggles }))
        .with("sealed", Arc::new(Sealed))
}

/// The open toggles of a page, kept on this device under the web app's key.
#[derive(Clone)]
pub(crate) struct Toggles {
    key: Arc<str>,
    open: Arc<Mutex<HashSet<String>>>,
}

impl Toggles {
    pub(crate) fn of(object: &str) -> Toggles {
        let key = format!("toggles-{object}");
        let kept: BTreeMap<String, bool> = peek(|s| s.ui.get(&key)).unwrap_or_default();
        Toggles { key: key.into(), open: Arc::new(Mutex::new(kept.into_keys().collect())) }
    }

    pub(crate) fn is_open(&self, block: &str) -> bool {
        self.open.lock().expect("no panic holds this").contains(block)
    }

    fn flip(&self, block: &str) {
        let kept: BTreeMap<String, bool> = {
            let mut open = self.open.lock().expect("no panic holds this");
            if !open.remove(block) {
                open.insert(block.to_owned());
            }
            open.iter().map(|id| (id.clone(), true)).collect()
        };
        act(|s| s.ui.set(&self.key, &kept));
    }

    /// Sets blocks in under the one they are in, and hides those of a closed toggle.
    pub(crate) fn plugin(&self) -> Plugin {
        Arc::new(Nested(self.clone()))
    }
}

struct Nested(Toggles);

impl PluginSpec for Nested {
    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        let mut nested = Vec::new();
        state.doc().descendants(&mut |node, pos, _, _| {
            if node.ty().name() != "block" {
                return false;
            }
            let body = node.child(0);
            let shut = number(body, "style") == style::TOGGLE && !self.0.is_open(id_of(node));
            let class = if shut { "hidden" } else { "pl-6" };
            let mut at = pos + 1 + body.node_size();
            for i in 1..node.child_count() {
                let end = at + node.child(i).node_size();
                let class = BTreeMap::from([("class".to_owned(), json!(class))]);
                nested.push(Decoration::node(at, end, class));
                at = end;
            }
            !shut
        });
        (!nested.is_empty()).then(|| DecorationSet::create(state.doc(), nested))
    }
}

fn id_of(block: &Node) -> &str {
    block.attrs().get("id").and_then(|v| v.as_str()).unwrap_or("")
}

fn number(node: &Node, name: &str) -> u32 {
    node.attrs().get(name).and_then(|v| v.as_u64()).unwrap_or(0) as u32
}

/// The block a line is in, and its place among its siblings' numbers.
fn block_of(session: &EditorSession, pos: usize) -> Option<(String, usize)> {
    let state = session.state();
    let at = state.doc().resolve(pos).ok()?;
    let block = at.parent();
    let (siblings, index) = (at.node(at.depth - 1), at.index(at.depth - 1));
    let numbered = |i: &usize| {
        siblings.maybe_child(*i).is_some_and(|b| {
            b.ty().name() == "block" && number(b.child(0), "style") == style::NUMBERED
        })
    };
    let run = (0..=index).rev().take_while(numbered).count();
    Some((id_of(block).to_owned(), run))
}

/// A line of text with what its kind puts before it.
struct Line {
    toggles: Toggles,
}

impl NodeView for Line {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        let node = cx.node();
        let kind = computed(move || node.with(|n| number(n, "style")));
        let ticked = computed(move || {
            node.with(|n| n.attrs().get("checked").and_then(|v| v.as_bool()).unwrap_or(false))
        });
        let (session, pos, toggles) = (cx.session.clone(), cx.get_pos(), self.toggles.clone());
        let mark = dynamic(move || {
            let (session, pos, toggles) = (session.clone(), pos.clone(), toggles.clone());
            let sign = |label: String| {
                text(label).w(px(24.0)).text_color(|| theme().muted_foreground).into_element()
            };
            match kind.get() {
                style::BULLET => Some(sign("•".into())),
                style::NUMBERED => {
                    let at = computed(move || {
                        read(|_| ());
                        pos().and_then(|p| block_of(&session, p)).map_or(1, |b| b.1)
                    });
                    Some(
                        text(move || format!("{}.", at.get()))
                            .min_w(px(24.0))
                            .text_color(|| theme().muted_foreground)
                            .into_element(),
                    )
                }
                style::CHECKBOX => Some(
                    checkbox()
                        .checked(move || ticked.get())
                        .on_change(move |on: &bool| {
                            let Some(at) = pos() else { return };
                            let mut tr = session.state().tr();
                            if tr.set_node_attribute(at, "checked", json!(on)).is_ok() {
                                let _ = session.dispatch(tr);
                            }
                        })
                        .accessibility_label("Done")
                        .size(px(16.0))
                        .mr(px(8.0))
                        .mt(px(3.0))
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(|| theme().muted_foreground)
                        .items_center()
                        .justify_center()
                        .child(when(ticked, || {
                            text("✓").text_size(px(12.0)).text_color(|| theme().primary)
                        }))
                        .into_element(),
                ),
                style::TOGGLE => {
                    let id = pos().and_then(|p| block_of(&session, p)).map(|b| b.0).unwrap_or_default();
                    let open = signal(toggles.is_open(&id));
                    Some(
                        button()
                            .w(px(24.0))
                            .accessibility_label("Show or hide")
                            .on_press(move || {
                                toggles.flip(&id);
                                open.set(toggles.is_open(&id));
                                // The page is drawn again with the change.
                                let _ = session.dispatch(session.state().tr());
                            })
                            .child(text(move || if open.get() { "▾" } else { "▸" }))
                            .into_element(),
                    )
                }
                _ => None,
            }
        });
        view()
            .flex_row()
            .items_start()
            .child(mark)
            .child(view().flex_1().min_w(px(0.0)).child(cx.take_content()))
            .into_element()
    }

    fn update(&self, _: &Node, _: &[Decoration]) -> bool {
        true
    }

    fn editable_content_slot(&self) -> bool {
        true
    }
}

/// A block kept as it is, drawn from its data.
struct Sealed;

impl NodeView for Sealed {
    fn create(&self, _cx: &NodeViewCx, node: &Node) -> AnyElement {
        let held: Vec<Block> = node
            .attrs()
            .get("blocks")
            .and_then(|v| serde_json::from_value(v.clone()).ok())
            .unwrap_or_default();
        let Some(first) = held.first() else {
            return view().into_element();
        };
        if first.content.table.is_some() {
            return table(&held).into_element();
        }
        let Some(custom) = &first.content.custom else {
            return label("A block this version can't show".to_owned());
        };
        let meta = custom.meta.clone().unwrap_or_default();
        let get = |key: &str| meta.get(key).cloned().unwrap_or_default();
        match custom.content_type.as_str() {
            "divider" if get("style") == "dots" => {
                text("· · ·").self_center().text_color(|| theme().primary).into_element()
            }
            "divider" => view().h(px(1.0)).my(px(8.0)).bg(|| theme().border).into_element(),
            "bookmark" | "embed" => {
                let (url, title) = (get("url"), get("title"));
                web_card(url, title).into_element()
            }
            "link" => object_link(get("target")).into_element(),
            "file" => {
                let id = get("fileId");
                if id.is_empty() { label(format!("📎 {}", get("name"))) } else { object_link(id).into_element() }
            }
            "relation" => label(format!("{} (property)", get("key"))),
            other => label(other.to_owned()),
        }
    }
}

fn label(line: String) -> AnyElement {
    text(line).text_color(|| theme().muted_foreground).into_element()
}

fn framed() -> nsh_base::ButtonElement {
    button()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .my(px(3.0))
        .px(px(12.0))
        .py(px(9.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(|| theme().border)
        .hover(|s| s.bg(|| theme().accent))
}

fn web_card(url: String, title: String) -> impl IntoElement {
    let host = url
        .split_once("://")
        .map_or(url.as_str(), |(_, rest)| rest)
        .split(['/', '?', '#'])
        .next()
        .unwrap_or_default()
        .to_owned();
    let title = if title.is_empty() { host.clone() } else { title };
    let favicon = format!("https://www.google.com/s2/favicons?domain={host}&sz=32");
    framed()
        .on_press(move || {
            let _ = open_url(url.clone());
        })
        .child(image(favicon).size(px(18.0)).rounded(px(4.0)))
        .child(text(title).number_of_lines(1).flex_1())
        .child(text(host).text_size(px(12.0)).text_color(|| theme().muted_foreground))
}

fn object_link(id: String) -> impl IntoElement {
    let of = id.clone();
    let shown = computed(move || {
        read(|s| {
            s.store.summary(&of).map(|o| {
                let name = if o.name.is_empty() { "Untitled" } else { &o.name };
                (object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id), name.to_owned())
            })
        })
        .unwrap_or_else(|| ("⌀".to_owned(), "Deleted object".to_owned()))
    });
    framed()
        .on_press(move || {
            let id = id.clone();
            act(|s| navigate(Route::Object(id), s));
        })
        .child(icon(move || shown.get(), 18.0))
        .child(text(move || shown.get().1).number_of_lines(1).flex_1())
}

/// A table's cells: each row's children, by the ids of the columns they are in.
fn table(held: &[Block]) -> impl IntoElement {
    let kids = |kind: u32| {
        held.iter()
            .find(|b| b.content.layout.as_ref().is_some_and(|l| l.style == kind))
            .map(|b| b.children_ids.clone())
            .unwrap_or_default()
    };
    let (columns, rows) = (kids(layout::TABLE_COLUMNS), kids(layout::TABLE_ROWS));
    let rows: Vec<AnyElement> = rows
        .iter()
        .map(|row| {
            let head = held
                .iter()
                .find(|b| b.id == *row)
                .and_then(|b| b.content.table_row.as_ref()?.is_header)
                .unwrap_or(false);
            let cells: Vec<AnyElement> = columns
                .iter()
                .map(|column| {
                    let id = format!("{row}-{column}");
                    let line = held
                        .iter()
                        .find(|b| b.id == id)
                        .and_then(|b| b.content.text.as_ref())
                        .map(|t| t.text.clone())
                        .unwrap_or_default();
                    let weight = if head { FontWeight::SEMIBOLD } else { FontWeight::NORMAL };
                    view()
                        .flex_1()
                        .px(px(10.0))
                        .py(px(7.0))
                        .border_r_1()
                        .border_b_1()
                        .border_color(|| theme().border)
                        .child(text(line).text_size(px(14.0)).font_weight(weight))
                        .into_element()
                })
                .collect();
            let row = view().flex_row().child(cells);
            if head { row.bg(|| theme().muted) } else { row }.into_element()
        })
        .collect();
    view().my(px(6.0)).border_l_1().border_t_1().border_color(|| theme().border).child(rows)
}
