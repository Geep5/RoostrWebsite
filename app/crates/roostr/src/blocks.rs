//! How a page's blocks look: the mark before a list item, code, and the blocks the text editor
//! holds sealed (a bookmark, a file, a link to an object).

use std::cell::Cell;
use std::collections::{BTreeMap, HashSet};
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{
    Decoration, DecorationSet, EditorState, Plugin, PluginSpec, Transaction,
};
use nsh_base::rich_editor::view::{EditorSession, NodeView, NodeViewCx, NodeViews};
use nsh_base::{checkbox, theme};
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate, open_tab};
use roostr_core::objects::object_icon;
use roostr_core::page_find;
use roostr_core::relations::{object_space_id, space_relations};
use roostr_core::types::{Block, style};
use roostr_doc::embed::Processor;
use roostr_page::insert;
use serde_json::{Value, json};

use crate::editor::change;
use crate::live::{act, computed, peek, read};
use crate::motion::{button, arrow, springs, tap, tick_mark, unfold};
use crate::notes::problems;
use crate::pictures::{picture, player};
use crate::shell::icon;
use crate::uploads;

/// What a sealed block says of itself.
pub(crate) type Meta = BTreeMap<String, String>;

pub(crate) fn views(page: &str, toggles: Toggles) -> NodeViews {
    NodeViews::new()
        .with("line", Arc::new(Line { toggles }))
        .with("code", Arc::new(Code))
        .with("sealed", Arc::new(Sealed { page: page.into() }))
}

/// The open toggles of a page, kept on this device under the web app's key.
#[derive(Clone)]
pub(crate) struct Toggles {
    key: Arc<str>,
    open: Arc<Mutex<HashSet<String>>>,
    /// The page is being written in: the caret's line may show a hint.
    focused: Arc<AtomicBool>,
}

impl Toggles {
    pub(crate) fn of(object: &str) -> Toggles {
        let key = format!("toggles-{object}");
        let kept: BTreeMap<String, bool> = peek(|s| s.ui.get(&key)).unwrap_or_default();
        Toggles { key: key.into(), open: Arc::new(Mutex::new(kept.into_keys().collect())), focused: Arc::default() }
    }

    pub(crate) fn focus(&self, on: bool, session: &EditorSession) {
        self.focused.store(on, Ordering::Relaxed);
        redraw(session);
    }

    /// Opens the toggle, if it is shut.
    pub(crate) fn show(&self, block: &str) {
        if !self.is_open(block) {
            self.flip(block);
        }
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

/// Draws a page again without changing it.
fn redraw(session: &EditorSession) {
    let _ = session.dispatch(session.state().tr());
}

struct Nested(Toggles);

impl PluginSpec for Nested {
    /// What is written in shows: Tab and Backspace can take a line under a shut toggle.
    fn append_transaction(&self, trs: &[Transaction], _: &EditorState, new: &EditorState) -> Option<Transaction> {
        let caret = new.selection().cursor().filter(|_| trs.iter().any(|tr| tr.doc_changed() && tr.add_to_history()))?;
        for shut in crate::find::shut_around(new.doc(), caret.pos, &self.0) {
            self.0.show(&shut);
        }
        None
    }

    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        let mut nested = Vec::new();
        let class = |class: String| BTreeMap::from([("class".to_owned(), json!(class))]);
        let caret = state.selection().cursor().filter(|_| self.0.focused.load(Ordering::Relaxed));
        let written = || state.doc().child_count() > 1 || !state.doc().text_content().is_empty();
        state.doc().descendants(&mut |node, pos, _, _| {
            if node.ty().name() == "row" {
                let mut at = pos + 1;
                for column in node.content().iter() {
                    if let Some(share) = share_of(column) {
                        let wide = class(format!("flex-[{}]", share * node.child_count() as f64));
                        nested.push(Decoration::node(at, at + column.node_size(), wide));
                    }
                    at += column.node_size();
                }
                return true;
            }
            if !matches!(node.ty().name(), "block" | "cell" | "head") {
                return matches!(node.ty().name(), "column" | "table" | "tr");
            }
            let body = node.child(0);
            let end = pos + 1 + body.node_size();
            let look = look_of(node, body);
            if !look.is_empty() {
                // What is no text has no side of its own to stand at: its view is told.
                let side = BTreeMap::from([("side".to_owned(), json!(number(node, "align")))]);
                nested.push(Decoration::node(pos + 1, end, class(look)).with_spec(side));
            }
            if number(body, "style") == style::CHECKBOX && truth(body, "checked") {
                nested.push(Decoration::inline(pos + 2, end - 1, class("line-through opacity-60".into())));
            }
            body.descendants(&mut |run, at, _, _| {
                let inks = ["color", "background"].map(|name| run.marks().iter().find(|m| m.ty().name() == name));
                let inks: Vec<String> = ["text", "bg"]
                    .iter()
                    .zip(inks)
                    .filter_map(|(what, mark)| color_class(what, mark?.attrs().get("param")?.as_str()?))
                    .collect();
                if !inks.is_empty() {
                    let from = pos + 2 + at;
                    nested.push(Decoration::inline(from, from + run.node_size(), class(inks.join(" "))));
                }
                true
            });
            if node.ty().name() != "block" {
                return false;
            }
            if body.ty().name() == "table" {
                return true;
            }
            let toggle = number(body, "style") == style::TOGGLE;
            let shut = toggle && !self.0.is_open(id_of(node));
            // What the line says when there is nothing to see.
            let here = caret.is_some_and(|c| c.pos == pos + 2) && body.content().size() == 0;
            let hint = if toggle && !shut && node.child_count() == 1 {
                Some("empty")
            } else if here && body.ty().name() == "line" && written() {
                Some("write")
            } else {
                None
            };
            if let Some(hint) = hint {
                let spec = BTreeMap::from([("hint".to_owned(), json!(hint))]);
                nested.push(Decoration::node(pos + 1, end, BTreeMap::new()).with_spec(spec));
            }
            let under = if shut { "hidden" } else { "pl-6" };
            let mut at = end;
            for i in 1..node.child_count() {
                let end = at + node.child(i).node_size();
                nested.push(Decoration::node(at, end, class(under.into())));
                at = end;
            }
            !shut
        });
        (!nested.is_empty()).then(|| DecorationSet::create(state.doc(), nested))
    }
}

/// How much of its row a column was given, when it was.
fn share_of(column: &Node) -> Option<f64> {
    let width = column.attrs().get("fields")?.pointer("/entries/width")?;
    let width = ["numberValue", "floatValue", "intValue"].iter().find_map(|k| width.get(*k)?.as_f64())?;
    (width > 0.0).then_some(width)
}

fn truth(node: &Node, name: &str) -> bool {
    node.attrs().get(name).and_then(Value::as_bool) == Some(true)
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

/// The hint among a line's decorations.
fn hint_of(marks: &[Decoration]) -> Option<&str> {
    marks.iter().find_map(|d| d.spec.get("hint")?.as_str())
}

impl NodeView for Line {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        let node = cx.node();
        let marks = cx.decorations();
        let kind = computed(move || node.with(|n| number(n, "style")));
        let ticked = computed(move || node.with(|n| truth(n, "checked")));
        let hint = computed(move || marks.with(|m| hint_of(m).map(str::to_owned)));
        let (session, pos, toggles) = (cx.session.clone(), cx.get_pos(), self.toggles.clone());
        let (inside, at, inside_open) = (cx.session.clone(), cx.get_pos(), cx.session.clone());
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
                    springs(checkbox())
                        .checked(move || ticked.get())
                        .on_change(move |on: &bool| {
                            tap(*on, crate::sound::Cue::Tick);
                            let Some(at) = pos() else { return };
                            change(&session, |tr| tr.set_node_attribute(at, "checked", json!(on)).is_ok());
                        })
                        .accessibility_label("Done")
                        .self_start()
                        .mr(px(8.0))
                        .mt(px(3.0))
                        .child(tick_mark(16.0, move || ticked.get()))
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
                                unfold();
                                toggles.flip(&id);
                                redraw(&session);
                            })
                            .child(arrow(20.0, None, move || open.get()))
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
            .child(
                view()
                    .flex_1()
                    .min_w(px(0.0))
                    .child(when(move || hint.with(|h| h.as_deref() == Some("write")), || {
                        view()
                            .absolute()
                            .left(px(0.0))
                            .top(px(0.0))
                            .pointer_events(PointerEvents::None)
                            .child(text("Type / for commands").text_color(|| theme().muted_foreground).opacity(0.6_f32))
                    }))
                    .child(cx.take_content())
                    .child(when(move || inside_open.is_editable() && hint.with(|h| h.as_deref() == Some("empty")), move || {
                        let (inside, at) = (inside.clone(), at.clone());
                        button()
                            .self_start()
                            .py(px(2.0))
                            .on_press(move || {
                                if let Some(at) = at() {
                                    change(&inside, |tr| insert::first_under(tr, at));
                                    inside.focus();
                                }
                            })
                            .child(
                                text("Empty toggle. Click or drop a block inside.")
                                    .text_size(px(14.0))
                                    .text_color(|| theme().muted_foreground),
                            )
                    })),
            )
            .into_element()
    }

    fn update(&self, _: &Node, _: &[Decoration]) -> bool {
        true
    }

    fn editable_content_slot(&self) -> bool {
        true
    }
}

/// A block of code: a button that copies it, and what is wrong with it when it is a Tool's.
struct Code;

impl NodeView for Code {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        let (node, marks) = (cx.node(), cx.decorations());
        let (over, copied) = (signal(false), signal(false));
        let found = computed(move || marks.with(|m| problems(m)));
        let copy = button()
            .absolute()
            .right(px(0.0))
            .top(px(0.0))
            .px(px(8.0))
            .py(px(3.0))
            .rounded(px(6.0))
            .border_1()
            .border_color(|| theme().border)
            .bg(|| theme().background)
            .opacity(move || if over.get() || copied.get() || crate::shell::touch() { 1.0_f32 } else { 0.0 })
            .accessibility_label("Copy code")
            .on_press(move || {
                let _ = set_clipboard_text(node.with_untracked(Node::text_content));
                copied.set(true);
                spawn(async move {
                    timer(Duration::from_millis(1200)).await;
                    copied.set(false);
                });
            })
            .child(text(move || if copied.get() { "Copied" } else { "Copy" }).text_size(px(11.0)));
        view()
            .on_mouse_enter(move |_: &MouseEvent| over.set(true))
            .on_mouse_leave(move |_: &MouseEvent| over.set(false))
            .child(view().min_w(px(0.0)).child(cx.take_content()))
            .child(copy)
            .child(when(move || found.with(|f| !f.is_empty()), move || {
                view().mt(px(8.0)).pt(px(6.0)).gap(px(3.0)).border_t_1().border_color(|| theme().border).child(each(
                    move || found.get(),
                    |p| (p.place.clone(), p.says.clone()),
                    |problem, _| {
                        let p = problem.get_untracked();
                        let ink = move || if p.error { theme().destructive } else { AdaptiveColor::from(rgb(0xd97706)) };
                        view()
                            .flex_row()
                            .gap(px(8.0))
                            .child(text(p.place).text_size(px(12.0)).text_color(ink))
                            .child(text(p.says).flex_1().text_size(px(12.0)).text_color(|| theme().muted_foreground))
                    },
                ))
            }))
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

/// What a sealed block is drawn as.
#[derive(Clone, Debug, PartialEq)]
enum Drawn {
    Line,
    Dots,
    Arriving(String),
    Picture,
    Object(String),
    Player(Processor),
    Web,
    Property(String),
    /// A block this version doesn't know: its kind, and the text in it, each with its block's id.
    Other(String, Vec<(String, String)>),
}

fn drawn(held: &[Block]) -> Drawn {
    let texts = || held.iter().filter_map(|b| Some((b.id.clone(), b.content.text.as_ref()?.text.clone()))).filter(|t| !t.1.is_empty());
    let Some(custom) = held.first().and_then(|b| b.content.custom.as_ref()) else {
        return Drawn::Other("A block this version can't edit".to_owned(), texts().collect());
    };
    let get = |key: &str| custom.meta.as_ref().and_then(|m| m.get(key)).cloned().unwrap_or_default();
    match custom.content_type.as_str() {
        "divider" if get("style") == "dots" => Drawn::Dots,
        "divider" => Drawn::Line,
        "bookmark" | "embed" => match Processor::from_key(&get("processor")).filter(|_| custom.content_type == "embed") {
            Some(processor) => Drawn::Player(processor),
            None => Drawn::Web,
        },
        "link" => Drawn::Object(get("target")),
        "file" if !get("uploading").is_empty() => Drawn::Arriving(get("upload")),
        "file" if get("mime").starts_with("image/") => Drawn::Picture,
        "file" => Drawn::Object(get("fileId")),
        "relation" => Drawn::Property(get("key")),
        other => Drawn::Other(other.to_owned(), texts().collect()),
    }
}

/// The object a block's `body` links to, when it is such a link.
pub(crate) fn linked(body: &Node) -> Option<String> {
    let custom = body.attrs().get("blocks")?.pointer("/0/content/custom")?;
    (custom["contentType"] == "link").then(|| custom["meta"]["target"].as_str().map(str::to_owned))?
}

/// What the sealed `node` holds says of itself.
pub(crate) fn meta_of(node: &Node) -> Meta {
    let meta = node.attrs().get("blocks").and_then(|b| b.pointer("/0/content/custom/meta"));
    meta.and_then(|m| serde_json::from_value(m.clone()).ok()).unwrap_or_default()
}

impl NodeView for Sealed {
    fn create(&self, cx: &NodeViewCx, _node: &Node) -> AnyElement {
        let (node, marks) = (cx.node(), cx.decorations());
        let side = computed(move || marks.with(|m| m.iter().find_map(|d| d.spec.get("side")?.as_u64()).unwrap_or(0)));
        let drawn = computed(move || node.with(|n| drawn(&held(n))));
        let meta = computed(move || node.with(meta_of));
        let (session, pos, page) = (cx.session.clone(), cx.get_pos(), self.page.clone());
        // Its block starts right before it.
        let pos: Rc<dyn Fn() -> Option<usize>> = Rc::new(move || pos()?.checked_sub(1));
        let tall = Cell::new(Size::default());
        let of = session.clone();
        let shown = dynamic(move || {
            let session = session.clone();
            let get = |key: &str| untracked(|| meta.with(|m| m.get(key).cloned().unwrap_or_default()));
            match drawn.get() {
                Drawn::Dots => text("· · ·").self_center().text_color(|| theme().primary).into_element(),
                Drawn::Line => view().h(px(1.0)).my(px(8.0)).bg(|| theme().border).into_element(),
                Drawn::Player(processor) => untracked(|| player(processor, get("url"))).into_element(),
                Drawn::Web => web_card(get("url"), get("title")).into_element(),
                Drawn::Object(id) if id.is_empty() => label(format!("📎 {}", get("name"))),
                Drawn::Object(id) => {
                    let link = untracked(|| object_link(id, meta));
                    let row = view().flex_row();
                    match side.get() {
                        1 => row.justify_center(),
                        2 => row.justify_end(),
                        _ => row,
                    }
                    .child(link)
                    .into_element()
                }
                Drawn::Picture => untracked(|| picture(session, pos.clone(), meta)).into_element(),
                Drawn::Arriving(key) => {
                    let (of, pos) = (key.clone(), pos.clone());
                    let remove = move || match of.is_empty() {
                        true => drop(change(&session, |tr| pos().is_some_and(|at| insert::remove(tr, &[at])))),
                        false => uploads::forget(&session, &of),
                    };
                    untracked(|| uploads::arriving(key, get("name"), remove)).into_element()
                }
                Drawn::Property(key) => property(&page, key).into_element(),
                Drawn::Other(kind, texts) => view()
                    .child(label(kind))
                    .children(texts.into_iter().map(|(id, line)| {
                        // What is looked for is marked here: the text is no part of the document.
                        view().pl(px(24.0)).child(text(line).self_start().bg(crate::find::wash(page_find::block(&id))))
                    }))
                    .into_element(),
            }
        });
        view()
            // A picture comes in later than the page: what stands beside the blocks moves then.
            .on_layout(move |b: &Bounds<Points>| {
                if tall.replace(b.size) != b.size {
                    let of = of.clone();
                    spawn(async move {
                        timer(Duration::from_millis(16)).await;
                        redraw(&of);
                    });
                }
            })
            .child(shown)
            .into_element()
    }

    fn update(&self, _: &Node, _: &[Decoration]) -> bool {
        true
    }
}

pub(crate) fn held(node: &Node) -> Vec<Block> {
    node.attrs().get("blocks").and_then(|v| serde_json::from_value(v.clone()).ok()).unwrap_or_default()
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

/// A link to an object: its name in the text, or a card that also says what it is.
fn object_link(id: String, meta: Memo<Meta>) -> impl IntoElement {
    let card = computed(move || meta.with(|m| m.get("style").is_some_and(|s| s == "card")));
    let of = id.clone();
    let shown = computed(move || {
        read(|s| {
            s.store.summary(&of).map(|o| {
                let name = if o.name.is_empty() { "Untitled" } else { &o.name };
                let kind = s.store.types.iter().find(|t| t.key == o.type_key).map_or(&o.type_key, |t| &t.name);
                (object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id), name.to_owned(), kind.clone())
            })
        })
    });
    let here = move || shown.get().map_or_else(|| ("⌀".to_owned(), "Deleted object".to_owned()), |s| (s.0, s.1));
    let open = move |aside: bool| {
        if untracked(|| shown.with(Option::is_none)) {
            return;
        }
        let route = Route::Object(id.clone());
        act(|s| if aside { open_tab(route, true, s) } else { navigate(route, s) });
    };
    let middle = open.clone();
    dynamic(move || {
        let (open, middle) = (open.clone(), middle.clone());
        let name = text(move || SharedString::from(here().1)).number_of_lines(1).font_weight(FontWeight::MEDIUM);
        let link = view()
            .on_press(move |e: &PressEvent| open(e.modifiers.cmd || e.modifiers.ctrl))
            .on_aux_click(move |e: &AuxClickEvent| {
                if e.button == AuxClickButton::Middle {
                    middle(true);
                }
            })
            .role(AccessibilityRole::Link)
            .cursor(Cursor::Pointer)
            .max_w(relative(1.0));
        let row = view().flex_row().items_center().gap(px(8.0)).child(icon(here, 18.0));
        Some(match card.get() {
            false => link.self_start().my(px(2.0)).child(
                row.child(view().flex_shrink(1.0).border_b_1().border_color(|| theme().border).child(name)),
            ),
            true => link
                .self_start()
                .min_w(px(240.0))
                .my(px(3.0))
                .p(px(14.0))
                .gap(px(3.0))
                .rounded(px(8.0))
                .border_1()
                .border_color(|| theme().border)
                .hover(|s| s.bg(|| theme().accent))
                .child(row.child(name.flex_shrink(1.0)))
                .child(
                    text(move || SharedString::from(shown.get().map(|s| s.2).unwrap_or_default()))
                        .text_size(px(12.0))
                        .text_color(|| theme().muted_foreground),
                ),
        })
    })
}
