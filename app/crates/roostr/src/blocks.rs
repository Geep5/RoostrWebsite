//! How a page's blocks look: the mark before a list item, and the blocks the text editor holds
//! sealed (a table, a bookmark, a file).

use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::{Arc, Mutex};

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{
    Decoration, DecorationSet, EditorState, Plugin, PluginSpec,
};
use nsh_base::rich_editor::view::{EditorSession, NodeView, NodeViewCx, NodeViews};
use nsh_base::{button, checkbox, context_menu, input, menu_item, theme};
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::object_icon;
use roostr_core::relations::{object_space_id, space_relations};
use roostr_core::types::{Block, style};
use roostr_doc::embed;
use roostr_page::insert;
use serde_json::json;

use crate::live::{act, peek, read};
use crate::shell::icon;

pub(crate) fn views(page: &str, toggles: Toggles) -> NodeViews {
    NodeViews::new()
        .with("line", Arc::new(Line { toggles }))
        .with("sealed", Arc::new(Sealed { page: page.into() }))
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

    pub(crate) fn flip(&self, block: &str) {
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
            let look = look_of(node, body);
            if !look.is_empty() {
                let look = BTreeMap::from([("class".to_owned(), json!(look))]);
                nested.push(Decoration::node(pos + 1, pos + 1 + body.node_size(), look));
            }
            body.descendants(&mut |run, at, _, _| {
                let inks = ["color", "background"].map(|name| run.marks().iter().find(|m| m.ty().name() == name));
                let class: Vec<String> = ["text", "bg"]
                    .iter()
                    .zip(inks)
                    .filter_map(|(what, mark)| color_class(what, mark?.attrs().get("param")?.as_str()?))
                    .collect();
                if !class.is_empty() {
                    let from = pos + 2 + at;
                    let class = BTreeMap::from([("class".to_owned(), json!(class.join(" ")))]);
                    nested.push(Decoration::inline(from, from + run.node_size(), class));
                }
                true
            });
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

/// The classes of a block's own look: its side, its color, its background.
fn look_of(block: &Node, body: &Node) -> String {
    let named = |node: &Node, name: &str| node.attrs().get(name).and_then(|v| v.as_str()).map(str::to_owned);
    let side = match number(block, "align") {
        1 => Some("text-center".to_owned()),
        2 => Some("text-right".to_owned()),
        _ => None,
    };
    let ink = named(body, "color").and_then(|c| color_class("text", &c));
    let back = named(block, "background").and_then(|c| color_class("bg", &c)).map(|c| format!("{c} rounded-md px-2"));
    [side, ink, back].into_iter().flatten().collect::<Vec<_>>().join(" ")
}

/// A stored color as a class of `what`; one that is no color says nothing.
fn color_class(what: &str, color: &str) -> Option<String> {
    let fine = |c: char| c.is_ascii_alphanumeric() || "#(),.%".contains(c);
    let color: String = color.chars().filter(|c| !c.is_whitespace()).collect();
    (!color.is_empty() && color.chars().all(fine)).then(|| format!("{what}-[{color}]"))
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
                    let (of, kept) = (id.clone(), toggles.clone());
                    // Finding text opens toggles too.
                    let open = computed(move || {
                        read(|_| ());
                        kept.is_open(&of)
                    });
                    Some(
                        button()
                            .w(px(24.0))
                            .accessibility_label("Show or hide")
                            .on_press(move || {
                                toggles.flip(&id);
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
struct Sealed {
    page: Arc<str>,
}

impl NodeView for Sealed {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        let node = cx.node();
        let is_table = computed(move || node.with(insert::is_table));
        let (session, pos, page) = (cx.session.clone(), cx.get_pos(), self.page.clone());
        dynamic(move || {
            if is_table.get() {
                let (session, pos) = (session.clone(), pos.clone());
                return untracked(|| table(session, pos, node)).into_element();
            }
            sealed(&held(&node.get()), &page)
        })
        .into_element()
    }

    fn update(&self, _: &Node, _: &[Decoration]) -> bool {
        true
    }
}

fn held(node: &Node) -> Vec<Block> {
    node.attrs().get("blocks").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
}

fn sealed(held: &[Block], page: &str) -> AnyElement {
    let Some(first) = held.first() else {
        return view().into_element();
    };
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
        "embed" if get("processor") == "youtube" => player(get("url")).into_element(),
        "bookmark" | "embed" => web_card(get("url"), get("title")).into_element(),
        "link" => object_link(get("target")).into_element(),
        "file" => {
            let id = get("fileId");
            match id.is_empty() {
                true => label(format!("📎 {}", get("name"))),
                false if get("mime").starts_with("image/") => {
                    view().flex_row().my(px(4.0)).child(crate::files::shown(&id)).into_element()
                }
                false => object_link(id).into_element(),
            }
        }
        "relation" => property(page, get("key")).into_element(),
        other => label(other.to_owned()),
    }
}

/// A video's still; a press plays it where it lives.
fn player(url: String) -> impl IntoElement {
    let id = embed::youtube_path(&url);
    let id = id.split('?').next().unwrap_or_default();
    let still = format!("https://i.ytimg.com/vi/{id}/hqdefault.jpg");
    button()
        .self_start()
        .my(px(4.0))
        .accessibility_label("Play")
        .on_press(move || {
            let _ = open_url(url.clone());
        })
        .child(image(still).object_fit(ResizeMode::Cover).w(px(400.0)).h(px(225.0)).rounded(px(10.0)))
        .child(
            view().absolute().inset(px(0.0)).items_center().justify_center().child(
                view()
                    .size(px(54.0))
                    .rounded(px(27.0))
                    .items_center()
                    .justify_center()
                    .bg(|| AdaptiveColor::from(black().opacity(0.6)))
                    .child(text("▶").text_size(px(22.0)).text_color(|| AdaptiveColor::from(white()))),
            ),
        )
}

/// One of the object's own properties, changed right in the page.
fn property(page: &str, key: String) -> impl IntoElement {
    let id: Rc<str> = page.into();
    let of = key.clone();
    let rel = computed(move || {
        read(|s| {
            let space = s.store.object(&id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default();
            space_relations(&s.store.relations, &space).into_iter().find(|r| r.key == of).cloned()
        })
    });
    let page: Rc<str> = page.into();
    dynamic(move || {
        let Some(rel) = rel.get() else { return label(format!("{key} (property)")) };
        let page = page.clone();
        untracked(|| crate::props::inline(page, rel)).into_element()
    })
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

/// A table: its cells typed in, its rows and columns added at its edges and taken by their menus.
fn table(session: EditorSession, pos: Rc<dyn Fn() -> Option<usize>>, node: ReadSignal<Node>) -> impl IntoElement {
    let held = computed(move || held(&node.get()));
    let columns = computed(move || held.with(|h| insert::columns(h)));
    let rows = computed(move || held.with(|h| insert::rows(h)));
    let change: Rc<dyn Fn(&dyn Fn(&mut Vec<Block>))> = Rc::new(move |f| {
        let Some(at) = pos() else { return };
        let mut next = held.get_untracked();
        f(&mut next);
        let mut tr = session.state().tr();
        if tr.set_node_attribute(at, "blocks", json!(next)).is_ok() {
            let _ = session.dispatch(tr);
        }
    });
    let over = signal(false);
    let edge = move |name: &'static str, press: Rc<dyn Fn()>| {
        button()
            .items_center()
            .justify_center()
            .rounded(px(5.0))
            .opacity(move || if over.get() { 1.0_f32 } else { 0.0 })
            .hover(|s| s.bg(|| theme().accent))
            .accessibility_label(name)
            .on_press(move || press())
            .child(text("+").text_size(px(13.0)).text_color(|| theme().muted_foreground))
    };
    let add = |f: fn(&mut Vec<Block>, String)| {
        let change = change.clone();
        Rc::new(move || change(&|held| f(held, uuid::Uuid::new_v4().to_string()))) as Rc<dyn Fn()>
    };
    let (more_rows, more_columns) = (add(insert::add_row), add(insert::add_column));
    let cells = change.clone();
    view()
        .my(px(6.0))
        .on_mouse_enter(move |_: &MouseEvent| over.set(true))
        .on_mouse_leave(move |_: &MouseEvent| over.set(false))
        .child(
            view()
                .flex_row()
                .child(view().flex_1().min_w(px(0.0)).border_l_1().border_t_1().border_color(|| theme().border).child(each(
                    rows,
                    Clone::clone,
                    move |row, _| table_row(row.get_untracked(), columns, held, cells.clone()),
                )))
                .child(edge("Add column", more_columns).w(px(18.0)).ml(px(2.0))),
        )
        .child(edge("Add row", more_rows).h(px(18.0)).mt(px(2.0)).mr(px(20.0)))
}

type Change = Rc<dyn Fn(&dyn Fn(&mut Vec<Block>))>;

fn table_row(row: String, columns: Memo<Vec<String>>, held: Memo<Vec<Block>>, change: Change) -> impl IntoElement {
    let of = row.clone();
    let head = computed(move || {
        let is = |b: &Block| b.id == of && b.content.table_row.as_ref().is_some_and(|r| r.is_header == Some(true));
        held.with(|h| h.iter().any(is))
    });
    view()
        .flex_row()
        .bg(move || if head.get() { theme().muted } else { theme().background })
        .child(each(columns, Clone::clone, move |column, _| {
            table_cell(row.clone(), column.get_untracked(), held, change.clone())
        }))
}

fn table_cell(row: String, column: String, held: Memo<Vec<Block>>, change: Change) -> impl IntoElement {
    let (r, c) = (row.clone(), column.clone());
    let stored = computed(move || held.with(|h| insert::cell_text(h, &r, &c).to_owned()));
    let height = signal(px(20.0));
    let found = crate::find::wash(roostr_core::page_find::block(&format!("{row}-{column}")));
    let (write, r, c) = (change.clone(), row.clone(), column.clone());
    let item = |name: &'static str, f: Rc<dyn Fn(&mut Vec<Block>)>| {
        let change = change.clone();
        menu_item()
            .on_select(move || change(&|held| f(held)))
            .px(px(10.0))
            .py(px(6.0))
            .rounded(px(6.0))
            .hover(|s| s.bg(|| theme().accent))
            .child(text(name).text_size(px(13.0)))
    };
    let (by_row, by_row2, by_column) = (row.clone(), row, column);
    context_menu()
        .popup_class("min-w-40 rounded-lg border border-border bg-popover p-1 shadow-lg")
        .flex_1()
        .min_w(px(60.0))
        .trigger(
            view().bg(found).px(px(9.0)).py(px(6.0)).border_r_1().border_b_1().border_color(|| theme().border).child(
                input()
                    .multiline(true)
                    .submit_behavior(SubmitBehavior::BlurAndSubmit)
                    .value(move || stored.get())
                    .on_change(move |t: &str| write(&|held| insert::set_cell(held, &r, &c, t)))
                    .on_content_size_change(move |size: &Size<Points>| height.set(px(size.height.0.max(20.0))))
                    .label("Cell")
                    .text_size(px(14.0))
                    .line_height(px(20.0))
                    .h(move || height.get())
                    .text_color(|| theme().foreground),
            ),
        )
        .child(item("Header row", Rc::new(move |h| insert::flip_header(h, &by_row))))
        .child(item("Delete row", Rc::new(move |h| insert::remove_row(h, &by_row2))))
        .child(item("Delete column", Rc::new(move |h| insert::remove_column(h, &by_column))))
}
