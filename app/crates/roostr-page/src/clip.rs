//! What a page puts on the clipboard, and what it takes from it.
//!
//! A copy is HTML other apps show with its formatting. Every element of it also says, in
//! `data-roostr` and `data-attrs`, which node of a page it is: pasted in a page again it comes
//! back whole, files, links and tables included. HTML from elsewhere becomes the blocks it looks
//! like.

use std::sync::{Arc, Mutex};

use nsh_base::rich_editor::formats::{DomParser, DomSerializer, ParseOptions, slice_to_text};
use nsh_base::rich_editor::model::{
    Attrs, DomElement, DomNode, DomOutputSpec, DomSource, Fragment, Mark, Node, ParseRule, ResolvedPos, SchemaSpec, Slice,
};
use nsh_base::rich_editor::state::{EditorState, Plugin, PluginSpec, Selection, TextSelection, Transaction};
use nsh_base::rich_editor::tables::is_in_table;
use roostr_core::types::{Block, style};
use serde_json::{Value, json};

use crate::columns::flat;
use crate::insert;
use crate::keys::{Caret, LISTS, TEXT, children, line, put};
use crate::picks;
use crate::schema;
use crate::write::make;

const NODE: &str = "data-roostr";
const ATTRS: &str = "data-attrs";

// ── Out ─────────────────────────────────────────────────────────────

/// Gives every node and mark of the page's schema its HTML.
pub(crate) fn write_html(spec: &mut SchemaSpec) {
    for (name, node) in spec.nodes.iter_mut().filter(|(name, _)| name != "doc" && name != "text") {
        let name = name.clone();
        // The attributes are written once, together.
        node.attrs.iter_mut().for_each(|(_, attr)| attr.rendered = false);
        node.to_dom = Some(DomOutputSpec::render(move |source| match source {
            DomSource::Node(node) => node_html(&name, node),
            _ => DomOutputSpec::tag("div").hole(),
        }));
    }
    for (name, mark) in &mut spec.marks {
        let name = name.clone();
        mark.attrs.iter_mut().for_each(|(_, attr)| attr.rendered = false);
        mark.to_dom = Some(DomOutputSpec::render(move |source| mark_html(&name, source.attrs())));
    }
}

/// `el` as the element of the node or mark `name` with `attrs`, its ids left out.
fn own(el: DomOutputSpec, name: &str, attrs: &Attrs) -> DomOutputSpec {
    let ids = ["id", "column", "columns", "rows", "number"];
    let kept: Attrs = attrs
        .iter()
        .filter(|(k, v)| !v.is_null() && !ids.contains(&k.as_str()))
        .map(|(k, v)| (k.clone(), v.clone()))
        .collect();
    let el = el.attr(NODE, name);
    if kept.is_empty() { el } else { el.attr(ATTRS, json!(kept).to_string()) }
}

fn node_html(name: &str, node: &Node) -> DomOutputSpec {
    let tag = DomOutputSpec::tag;
    let own = |el: DomOutputSpec| own(el, name, node.attrs());
    match name {
        "block" => {
            // A block slice may be cut anywhere: only what is there is looked at.
            let line = node.maybe_child(0).filter(|b| b.ty().name() == "line");
            let item = own(tag("li")).hole();
            match line.map(kind) {
                Some(style::BULLET | style::CHECKBOX) => tag("ul").child(item),
                Some(style::NUMBERED) => {
                    let number = line.and_then(|l| l.attrs().get("number").cloned()).unwrap_or_default();
                    tag("ol").attr("start", number).child(item)
                }
                Some(style::QUOTE) => own(tag("blockquote")).hole(),
                _ => own(tag("div")).hole(),
            }
        }
        "line" => {
            let el = own(tag(match kind(node) {
                style::HEADER1 | style::TITLE => "h1",
                style::HEADER2 => "h2",
                style::HEADER3 => "h3",
                _ => "p",
            }));
            match (kind(node), node.content().size()) {
                (style::CHECKBOX, _) => {
                    let done = node.attrs().get("checked").and_then(Value::as_bool) == Some(true);
                    own(tag("p")).attr("data-checked", done).hole()
                }
                _ => el.hole(),
            }
        }
        "code" => own(tag("pre")).child(tag("code").hole()),
        "sealed" => sealed_html(own(tag("div")), node),
        "row" => own(tag("div")).attr("style", "display: flex; gap: 24px;").hole(),
        "column" => own(tag("div")).attr("style", "flex: 1;").hole(),
        "table" => own(tag("table")).child(tag("tbody").hole()),
        "tr" => own(tag("tr")).hole(),
        "head" => own(tag("th")).hole(),
        "cell" => own(tag("td")).hole(),
        _ => own(tag("div")).hole(),
    }
}

/// What another app sees of a block it can't have: a link to the thing, or its name.
fn sealed_html(el: DomOutputSpec, node: &Node) -> DomOutputSpec {
    let held = node.attrs().get("blocks").and_then(|b| b.get(0)).cloned().unwrap_or_default();
    let custom = &held["content"]["custom"];
    let meta = |key: &str| custom["meta"][key].as_str().unwrap_or("").to_owned();
    let link = |to: String, words: String| {
        let words = if words.is_empty() { to.clone() } else { words };
        DomOutputSpec::tag("a").attr("href", to).child(DomOutputSpec::Text(words))
    };
    match custom["contentType"].as_str().unwrap_or("") {
        "divider" => el.child(DomOutputSpec::tag("hr")),
        "bookmark" | "embed" => el.child(link(meta("url"), meta("title"))),
        "link" => el.child(link(object_url(&meta("target")), String::new())),
        "file" => el.child(DomOutputSpec::Text(meta("name"))),
        _ => el,
    }
}

fn object_url(id: &str) -> String {
    format!("https://roostr.space/app/object/{id}")
}

fn mark_html(name: &str, attrs: &Attrs) -> DomOutputSpec {
    let tag = DomOutputSpec::tag;
    let param = attrs.get("param").and_then(Value::as_str).unwrap_or("");
    let el = match name {
        "bold" => tag("strong"),
        "italic" => tag("em"),
        "strike" => tag("s"),
        "underline" => tag("u"),
        "inline_code" => tag("code"),
        "link" => tag("a").attr("href", param),
        "mention" | "object" => tag("a").attr("href", object_url(param)),
        "color" => tag("span").attr("style", format!("color: {param}")),
        "background" => tag("span").attr("style", format!("background-color: {param}")),
        _ => tag("span"),
    };
    own(el, name, attrs).hole()
}

fn kind(line: &Node) -> u32 {
    line.attrs().get("style").and_then(Value::as_u64).unwrap_or(0) as u32
}

/// `fragment` with every numbered line told its number.
fn numbered(fragment: &Fragment) -> Fragment {
    let mut count = 0;
    let nodes = fragment.iter().map(|node| {
        if !matches!(node.ty().name(), "block" | "row" | "column") {
            return node.clone();
        }
        let node = node.copy(numbered(node.content()));
        let line = node.maybe_child(0).filter(|l| l.ty().name() == "line" && kind(l) == style::NUMBERED).cloned();
        count = if line.is_some() { count + 1 } else { 0 };
        let Some(line) = line else { return node };
        let mut attrs = line.attrs().clone();
        attrs.insert("number".into(), json!(count));
        let line = make("line", attrs, line.content().children().to_vec());
        node.copy(node.content().replace_child(0, line))
    });
    Fragment::from(nodes.collect::<Vec<_>>())
}

/// The blocks of a slice made of whole blocks.
fn blocks_of(content: &Fragment) -> Option<Vec<Block>> {
    let whole = content.child_count() > 0 && content.iter().all(|n| matches!(n.ty().name(), "block" | "row"));
    let doc = whole.then(|| make("doc", Attrs::new(), content.children().to_vec()))?;
    let mut n = 0;
    let page = crate::read(&doc, &Default::default(), &mut || {
        n += 1;
        n.to_string()
    });
    Some(page.blocks)
}

/// What was copied from a page last: the text the clipboard has, and the piece itself.
static LAST: Mutex<Option<(String, Slice)>> = Mutex::new(None);

/// The text `slice` is to other apps.
fn text_of(slice: &Slice) -> String {
    // Words of one line are only themselves.
    let one = slice.content.child_count() == 1 && slice.content.child(0).child_count() == 1;
    let blocks = if one && slice.open_start > 0 { None } else { blocks_of(&slice.content) };
    blocks.map_or_else(|| slice_to_text(slice), |blocks| roostr_doc::slice_text(&blocks))
}

/// `slice` as HTML that comes back as the same piece ([`ours`]).
fn html_of(slice: &Slice) -> String {
    let html = DomSerializer::from_schema(schema()).serialize_fragment(&slice.content);
    match html.find('>') {
        Some(at) if html.starts_with('<') => {
            let cut = format!(" data-pm-slice=\"{} {} []\"", slice.open_start, slice.open_end);
            let at = if html[..at].ends_with('/') { at - 1 } else { at };
            format!("{}{cut}{}", &html[..at], &html[at..])
        }
        _ => html,
    }
}

/// What copying the selection of `state` puts on the clipboard: its text and its HTML.
pub fn copied(state: &EditorState) -> Option<(String, String)> {
    let selection = state.selection();
    if selection.empty() {
        return None;
    }
    let slice = state.plugins().iter().fold(selection.content(), |slice, p| p.transform_copied(state, slice));
    Some((text_of(&slice), html_of(&slice)))
}

/// The HTML of the piece copied last from a page, when `text` is what the clipboard has of it.
/// For a paste that can only read the clipboard's text.
pub fn html_for(text: &str) -> Option<String> {
    let last = LAST.lock().expect("no panic holds this");
    last.as_ref().filter(|(copied, _)| copied == text).map(|(_, slice)| html_of(slice))
}

// ── In ──────────────────────────────────────────────────────────────

/// The elements of `html`.
fn elements(html: &str) -> Vec<DomNode> {
    // The parser shows its tree only to its rules: this one takes it and leaves nothing.
    let found = Arc::new(Mutex::new(Vec::new()));
    let kept = found.clone();
    let rule = ParseRule::tag("x-pasted").with_get_attrs(move |input| {
        *kept.lock().expect("no panic holds this") = input.element()?.children().to_vec();
        None
    });
    let html = format!("<x-pasted>{html}</x-pasted>");
    DomParser::new(schema(), vec![rule]).parse_slice(&html, &ParseOptions::default());
    std::mem::take(&mut *found.lock().expect("no panic holds this"))
}

/// What `html` holds, as a piece of a page; none when there is nothing in it.
pub fn read_html(html: &str) -> Option<Slice> {
    let nodes = elements(html);
    if let Some(slice) = ours(&nodes) {
        return Some(slice);
    }
    let blocks = Reading::default().blocks(&nodes, &Look::default());
    if blocks.is_empty() {
        return None;
    }
    let one = blocks.len() == 1 && blocks[0].child_count() == 1 && blocks[0].child(0).is_textblock();
    // One line goes in the line it is pasted in; several are blocks of their own.
    let plain = one && blocks[0].child(0).ty().name() == "line" && kind(blocks[0].child(0)) == style::PARAGRAPH;
    let open = if plain { TEXT } else { 0 };
    Some(Slice::new(Fragment::from(blocks), open, open))
}

/// The slice a page copied, when `nodes` are one.
fn ours(nodes: &[DomNode]) -> Option<Slice> {
    fn first(nodes: &[DomNode]) -> Option<&DomElement> {
        nodes.iter().filter_map(DomNode::as_element).find_map(|el| match el.has_attr("data-pm-slice") {
            true => Some(el),
            false => first(el.children()),
        })
    }
    fn is_ours(nodes: &[DomNode]) -> bool {
        nodes.iter().filter_map(DomNode::as_element).any(|el| el.has_attr(NODE) || is_ours(el.children()))
    }
    let told = first(nodes)?.attr("data-pm-slice")?;
    if !is_ours(nodes) {
        return None;
    }
    let mut words = told.splitn(3, ' ');
    let (mut start, mut end) = (words.next()?.parse::<usize>().ok()?, words.next()?.parse::<usize>().ok()?);
    let rest = words.next().unwrap_or("");
    let context: Vec<Value> = rest.find('[').and_then(|at| serde_json::from_str(&rest[at..]).ok()).unwrap_or_default();
    let mut content = own_nodes(nodes, &[]);
    for around in context.chunks(2).rev() {
        let attrs = around.get(1).and_then(Value::as_object);
        let attrs = attrs.map(|o| o.iter().map(|(k, v)| (k.clone(), v.clone())).collect());
        let node = schema().node(around[0].as_str()?, attrs, Fragment::from(content), Vec::new()).ok()?;
        content = vec![node];
        (start, end) = (start + 1, end + 1);
    }
    let content = Fragment::from(content);
    (content.size() > 0).then(|| Slice::new(content, start, end))
}

/// The nodes named in `nodes`; elements that name none are only around them.
fn own_nodes(nodes: &[DomNode], marks: &[Mark]) -> Vec<Node> {
    let mut out = Vec::new();
    for node in nodes {
        match node {
            DomNode::Text(text) if !text.is_empty() => out.push(schema().text(text, marks.to_vec())),
            DomNode::Element(el) => {
                let attrs = el.attr(ATTRS).and_then(|a| serde_json::from_str::<serde_json::Map<String, Value>>(a).ok());
                let attrs: Option<Attrs> = attrs.map(|a| a.into_iter().collect());
                let name = el.attr(NODE).unwrap_or("");
                if let Some(mark) = schema().mark_type(name).and_then(|m| m.create(attrs.clone()).ok()) {
                    out.extend(own_nodes(el.children(), &mark.add_to_set(marks)));
                } else if name == "sealed" {
                    out.extend(schema().node(name, attrs, Fragment::empty(), Vec::new()));
                } else if schema().node_type(name).is_some() {
                    let inside = Fragment::from(own_nodes(el.children(), &[]));
                    out.extend(schema().node(name, attrs, inside, Vec::new()));
                } else {
                    out.extend(own_nodes(el.children(), marks));
                }
            }
            _ => {}
        }
    }
    out
}

/// What the elements around some HTML say of the text in it.
#[derive(Clone, Default)]
struct Look {
    kind: u32,
    marks: Vec<Mark>,
    /// Inside `pre`: spaces and line breaks stay.
    exact: bool,
}

/// Reads HTML of another app: lines as they come, each with the marks and the kind it looks to
/// have.
#[derive(Default)]
struct Reading {
    out: Vec<Node>,
    /// The line being read.
    text: Vec<Node>,
}

impl Reading {
    fn blocks(mut self, nodes: &[DomNode], look: &Look) -> Vec<Node> {
        self.nodes(nodes, look);
        self.end(look.kind);
        self.out
    }

    /// The line read so far is one of `kind`.
    fn end(&mut self, kind: u32) {
        let text = trimmed(std::mem::take(&mut self.text));
        if !text.is_empty() {
            self.out.push(crate::keys::fresh(line(kind, Fragment::from(text), false, None)));
        }
    }

    fn nodes(&mut self, nodes: &[DomNode], look: &Look) {
        for node in nodes {
            match node {
                DomNode::Text(text) => self.words(text, look),
                DomNode::Element(el) => self.element(el, look),
                _ => {}
            }
        }
    }

    fn words(&mut self, text: &str, look: &Look) {
        let mut words = String::new();
        if look.exact {
            words.push_str(text);
        } else {
            let before = self.text.last().and_then(Node::text);
            let mut space = before.is_none_or(|t| t.ends_with([' ', '\n']));
            for c in text.chars() {
                let is = matches!(c, ' ' | '\t' | '\r' | '\n');
                if !is || !space {
                    words.push(if is { ' ' } else { c });
                }
                space = is;
            }
        }
        if !words.is_empty() {
            self.text.push(schema().text(&words, look.marks.clone()));
        }
    }

    fn element(&mut self, el: &DomElement, look: &Look) {
        let inside = marked(el, look);
        let of = |kind: u32| Look { kind, ..inside.clone() };
        match el.tag_name() {
            "script" | "style" | "head" | "title" | "meta" | "template" | "button" | "input" | "colgroup" => {}
            "br" => self.text.push(schema().text("\n", inside.marks)),
            "hr" => {
                self.end(look.kind);
                self.out.push(insert::node_of(&insert::divider("line")));
            }
            "img" => {
                let from = el.attr("src").filter(|s| s.starts_with("http"));
                if let Some(mark) = from.and_then(|s| mark("link", s)) {
                    let name = el.attr("alt").filter(|a| !a.trim().is_empty()).unwrap_or("Picture");
                    self.text.push(schema().text(name, mark.add_to_set(&inside.marks)));
                }
            }
            "h1" => self.block(el, &of(style::HEADER1)),
            "h2" => self.block(el, &of(style::HEADER2)),
            "h3" | "h4" | "h5" | "h6" => self.block(el, &of(style::HEADER3)),
            "blockquote" => self.block(el, &of(style::QUOTE)),
            "pre" => {
                self.end(look.kind);
                let code = el.text_content();
                let code = code.strip_suffix('\n').unwrap_or(&code);
                let text = if code.is_empty() { Fragment::empty() } else { schema().text(code, vec![]).into() };
                self.out.push(crate::keys::fresh(line(style::CODE, text, false, None)));
            }
            "ul" | "ol" => {
                self.end(look.kind);
                self.list(el, &inside);
            }
            "table" => {
                self.end(look.kind);
                self.out.extend(table(el));
            }
            "p" | "div" | "section" | "article" | "main" | "header" | "footer" | "li" | "dl" | "dt" | "dd" | "tr"
            | "figure" | "figcaption" | "address" | "details" | "summary" | "form" => self.block(el, &inside),
            _ => self.nodes(el.children(), &inside),
        }
    }

    fn block(&mut self, el: &DomElement, look: &Look) {
        // What came before it on the line is a line of the element around it.
        self.end(if look.kind == style::QUOTE { style::QUOTE } else { style::PARAGRAPH });
        self.nodes(el.children(), look);
        self.end(look.kind);
    }

    fn list(&mut self, el: &DomElement, look: &Look) {
        let kind = if el.tag_name() == "ol" { style::NUMBERED } else { style::BULLET };
        for item in el.children().iter().filter_map(DomNode::as_element) {
            if matches!(item.tag_name(), "ul" | "ol") {
                // A list right in a list goes under the item before it.
                let under = Reading::default().blocks(&[DomNode::Element(item.clone())], look);
                match self.out.pop() {
                    Some(last) if last.child(0).is_textblock() => {
                        let last = last.copy(last.content().append(&Fragment::from(under)));
                        self.out.push(last);
                    }
                    last => self.out.extend(last.into_iter().chain(under)),
                }
                continue;
            }
            let look = marked(item, &Look { kind: style::PARAGRAPH, ..look.clone() });
            let mut parts = Reading::default().blocks(item.children(), &look);
            let first = parts.first().filter(|b| b.child(0).ty().name() == "line" && self::kind(b.child(0)) == 0);
            let (text, mut under) = match first {
                Some(first) => (first.child(0).content().clone(), children(first)),
                None => (Fragment::empty(), Vec::new()),
            };
            let rest = if first.is_some() { parts.split_off(1) } else { parts };
            under.extend(rest);
            let tick = item.query_selector("input[type=checkbox]");
            let said = item.attr("data-checked").or(item.attr("aria-checked"));
            let done = tick.is_some_and(|t| t.has_attr("checked")) || said == Some("true");
            let kind = if tick.is_some() || said.is_some() { style::CHECKBOX } else { kind };
            let mut nodes = vec![line(kind, text, done && kind == style::CHECKBOX, None)];
            nodes.extend(flat(under));
            self.out.push(make("block", Attrs::new(), nodes));
        }
    }
}

/// `look` with what `el` adds to it.
fn marked(el: &DomElement, look: &Look) -> Look {
    let css = el.styles();
    let css = |name: &str| css.get(name).map(String::as_str).unwrap_or("");
    let mut names = Vec::new();
    let heavy = match css("font-weight") {
        "" => matches!(el.tag_name(), "b" | "strong" | "th"),
        w => matches!(w, "bold" | "bolder") || w.parse::<u32>().is_ok_and(|w| w >= 600),
    };
    // A heading is bold already.
    if heavy && !matches!(look.kind, style::HEADER1 | style::HEADER2 | style::HEADER3) {
        names.push("bold");
    }
    let slanted = matches!(el.tag_name(), "i" | "em") && css("font-style") != "normal";
    if slanted || css("font-style") == "italic" {
        names.push("italic");
    }
    let lines = format!("{} {}", css("text-decoration"), css("text-decoration-line"));
    if matches!(el.tag_name(), "s" | "del" | "strike") || lines.contains("line-through") {
        names.push("strike");
    }
    if el.tag_name() == "u" || (lines.contains("underline") && el.tag_name() != "a") {
        names.push("underline");
    }
    if matches!(el.tag_name(), "code" | "kbd" | "samp" | "tt") {
        names.push("inline_code");
    }
    let mut marks = look.marks.clone();
    for name in names {
        marks = schema().mark(name, None).expect("a page mark").add_to_set(&marks);
    }
    let href = if el.tag_name() == "a" { el.attr("href") } else { None };
    let safe = |url: &&str| ["http://", "https://", "mailto:", "tel:"].iter().any(|s| url.starts_with(s));
    if let Some(mark) = href.filter(safe).and_then(|url| mark("link", url)) {
        marks = mark.add_to_set(&marks);
    }
    Look { marks, exact: look.exact || css("white-space").starts_with("pre"), ..look.clone() }
}

fn mark(name: &str, param: &str) -> Option<Mark> {
    schema().mark(name, Some(Attrs::from([("param".to_owned(), json!(param))]))).ok()
}

/// A table of text: every row as wide as the widest.
fn table(el: &DomElement) -> Option<Node> {
    fn rows<'a>(el: &'a DomElement, out: &mut Vec<&'a DomElement>) {
        for child in el.children().iter().filter_map(DomNode::as_element) {
            match child.tag_name() {
                "tr" => out.push(child),
                "table" => {}
                _ => rows(child, out),
            }
        }
    }
    let mut found = Vec::new();
    rows(el, &mut found);
    let cells = |row: &DomElement| -> Vec<(bool, Vec<Node>)> {
        let cells = row.children().iter().filter_map(DomNode::as_element);
        let cells = cells.filter(|c| matches!(c.tag_name(), "td" | "th"));
        cells.map(|c| (c.tag_name() == "th", cell_text(Reading::default().blocks(c.children(), &Look::default())))).collect()
    };
    let rows: Vec<Vec<(bool, Vec<Node>)>> = found.into_iter().map(cells).filter(|r| !r.is_empty()).collect();
    let width = rows.iter().map(Vec::len).max()?;
    let rows = rows.into_iter().map(|mut row| {
        let header = row.iter().all(|(head, _)| *head);
        row.resize_with(width, Default::default);
        let name = if header { "head" } else { "cell" };
        let cell = |(_, text)| make(name, Attrs::new(), vec![line(0, Fragment::from(text), false, None)]);
        let attrs = Attrs::from([("header".to_owned(), json!(header.then_some(true)))]);
        make("tr", attrs, row.into_iter().map(cell).collect())
    });
    let table = make("table", Attrs::new(), rows.collect());
    Some(crate::keys::fresh(table))
}

/// The text of `blocks` as one cell holds it, a line for each.
fn cell_text(blocks: Vec<Node>) -> Vec<Node> {
    let mut out: Vec<Node> = Vec::new();
    let around = Fragment::from(flat(blocks));
    around.descendants(&mut |node, _, _, _| {
        if node.is_textblock() {
            if !out.is_empty() {
                out.push(schema().text("\n", vec![]));
            }
            out.extend(node.content().iter().cloned());
        }
        !node.is_textblock()
    });
    out
}

/// A line's text without the space around it.
fn trimmed(mut text: Vec<Node>) -> Vec<Node> {
    let space: &[char] = &[' ', '\n', '\t', '\r'];
    while let Some(first) = text.first() {
        let words = first.text().unwrap_or("").trim_start_matches(space).to_owned();
        match words.is_empty() {
            true => drop(text.remove(0)),
            false => {
                text[0] = first.with_text(words);
                break;
            }
        }
    }
    while let Some(last) = text.last() {
        let words = last.text().unwrap_or("").trim_end_matches(space).to_owned();
        match words.is_empty() {
            true => drop(text.pop()),
            false => {
                let last = last.with_text(words);
                text.pop();
                text.push(last);
                break;
            }
        }
    }
    text
}

// ── The page's plugins ──────────────────────────────────────────────

/// Copies and reads the clipboard for a page.
pub(crate) fn plugin() -> Plugin {
    Arc::new(Clip::default())
}

/// Puts pasted blocks under the line the caret is in.
pub(crate) fn blocks() -> Plugin {
    Arc::new(PasteBlocks)
}

/// The HTML pasted last, read: the editor hands it over before it asks for the paste itself.
#[derive(Default)]
struct Clip(Mutex<Option<Slice>>);

impl PluginSpec for Clip {
    fn transform_copied(&self, _: &EditorState, slice: Slice) -> Slice {
        let slice = Slice::new(numbered(&slice.content), slice.open_start, slice.open_end);
        *LAST.lock().expect("no panic holds this") = Some((text_of(&slice), slice.clone()));
        slice
    }

    fn clipboard_text_serializer(&self, _: &EditorState, slice: &Slice) -> Option<String> {
        Some(text_of(slice))
    }

    /// Lines of text are blocks, items of the list they are pasted in.
    fn clipboard_text_parser(&self, state: &EditorState, text: &str, at: &ResolvedPos, _: bool) -> Option<Slice> {
        let text = text.replace("\r\n", "\n");
        let of = at.parent();
        let picked = !picks::picked(state).is_empty();
        if !picked && (!text.contains('\n') || of.ty().name() != "line") {
            return None;
        }
        let of = Some(kind(of)).filter(|k| LISTS.contains(k)).unwrap_or(style::PARAGRAPH);
        let block = |words: &str| {
            let text = if words.is_empty() { Fragment::empty() } else { schema().text(words, at.marks()).into() };
            crate::keys::fresh(line(of, text, false, None))
        };
        Some(Slice::new(Fragment::from(text.split('\n').map(block).collect::<Vec<_>>()), TEXT, TEXT))
    }

    fn transform_pasted_html(&self, _: &EditorState, html: String) -> String {
        *self.0.lock().expect("no panic holds this") = read_html(&html);
        html
    }

    fn transform_pasted(&self, state: &EditorState, slice: Slice) -> Slice {
        let slice = self.0.lock().expect("no panic holds this").take().unwrap_or(slice);
        let cells = |n: &Node| {
            let name = n.ty().name();
            matches!(name, "tr" | "cell" | "head" | "table") || n.maybe_child(0).is_some_and(|b| b.ty().name() == "table")
        };
        // A cell holds one text: lines pasted in it stay in it.
        if is_in_table(state) && !slice.content.iter().any(cells) && !slice.content.iter().all(Node::is_inline) {
            return Slice::new(Fragment::from(cell_text(slice.content.children().to_vec())), 0, 0);
        }
        slice
    }
}

struct PasteBlocks;

/// Whether the block starting at `at` is right in a column.
fn in_column(doc: &Node, at: usize) -> bool {
    doc.resolve(at).is_ok_and(|at| at.parent().ty().name() == "column")
}

impl PluginSpec for PasteBlocks {
    fn handle_paste(&self, state: &EditorState, slice: &Slice, dispatch: &mut dyn FnMut(Transaction)) -> bool {
        // Under the picked blocks, not in their place: they may be what was copied.
        if let Some(last) = picks::picked(state).last() {
            let end = last + state.doc().node_at(*last).map_or(0, |n| n.node_size());
            let nodes = match slice.content.maybe_child(0) {
                None => return false,
                Some(first) if first.is_inline() => vec![crate::keys::fresh(line(0, slice.content.clone(), false, None))],
                Some(_) if in_column(state.doc(), *last) => flat(slice.content.children().to_vec()),
                Some(_) => slice.content.children().to_vec(),
            };
            let size: usize = nodes.iter().map(|n| n.node_size()).sum();
            let mut tr = state.tr();
            if !nodes.iter().all(|n| matches!(n.ty().name(), "block" | "row")) || tr.insert(end, Fragment::from(nodes)).is_err() {
                return false;
            }
            // The caret behind it.
            if let Some(caret) = tr.doc().resolve(end + size).ok().and_then(|at| Selection::find_from(&at, -1, true)) {
                tr.set_selection(caret);
            }
            tr.scroll_into_view();
            dispatch(tr);
            return true;
        }
        let whole = slice.open_start == 0 && slice.content.iter().all(|n| matches!(n.ty().name(), "block" | "row"));
        if !whole || slice.content.child_count() == 0 {
            return false;
        }
        let mut tr = state.tr();
        if !tr.selection().empty() {
            tr.delete_selection();
        }
        let Some(caret) = Caret::of(&tr) else { return false };
        let empty = caret.body().content().size() == 0 && caret.block().child_count() == 1;
        let (from, to) = (if empty { caret.start() } else { caret.end() }, caret.end());
        let in_column = caret.at.node(caret.depth - 1).ty().name() == "column";
        let nodes = slice.content.children().to_vec();
        let nodes = if in_column { flat(nodes) } else { nodes };
        // The caret goes to the end of what was pasted.
        let size: usize = nodes.iter().map(Node::node_size).sum();
        let done = put(&mut tr, from, to, nodes, 0);
        if done {
            if let Ok(end) = tr.doc().resolve(from + size) {
                let caret = nsh_base::rich_editor::state::Selection::near(&end, -1);
                let caret = match caret.as_text() {
                    Some(text) => TextSelection::create(tr.doc(), text.head().pos, None),
                    None => caret,
                };
                tr.set_selection(caret);
            }
            tr.scroll_into_view();
            dispatch(tr);
        }
        done
    }
}
