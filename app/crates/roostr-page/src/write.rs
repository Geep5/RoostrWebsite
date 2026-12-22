use std::collections::{HashMap, HashSet};

use nsh_base::rich_editor::model::{Attrs, Fragment, Mark, Node};
use roostr_core::types::{Block, BlockContent, TextContent, style};
use serde_json::{Value, json};

use crate::schema::{MARKS, schema};

/// The document showing `blocks`. An empty page is one empty line, which has no id until it is
/// written in.
pub fn to_doc(blocks: &[Block]) -> Node {
    let page = PageBlocks {
        by_id: blocks.iter().map(|b| (b.id.as_str(), b)).collect(),
    };
    let mut seen = HashSet::new();
    let mut nodes: Vec<Node> = roostr_doc::root_order(blocks)
        .iter()
        .filter(|id| !page.by_id.get(id.as_str()).is_some_and(|b| crate::is_internal(b)))
        .filter_map(|id| page.node(id, &mut seen))
        .collect();
    if nodes.is_empty() {
        nodes.push(make("block", Attrs::new(), vec![make("line", Attrs::new(), vec![])]));
    }
    make("doc", Attrs::new(), nodes)
}

/// Whether the text editor edits this block: text and nothing else.
pub(crate) fn plain_text(content: &BlockContent) -> Option<&TextContent> {
    let text = content.text.as_ref()?;
    let only = content.custom.is_none()
        && content.layout.is_none()
        && content.table.is_none()
        && content.table_column.is_none()
        && content.table_row.is_none();
    only.then_some(text)
}

struct PageBlocks<'a> {
    by_id: HashMap<&'a str, &'a Block>,
}

impl PageBlocks<'_> {
    fn node(&self, id: &str, seen: &mut HashSet<String>) -> Option<Node> {
        let block = *self.by_id.get(id)?;
        if !seen.insert(id.to_owned()) {
            return None;
        }
        let mut attrs = Attrs::new();
        attrs.insert("id".into(), json!(block.id));
        attrs.insert("align".into(), json!(block.align));
        attrs.insert("background".into(), json!(block.background_color));
        attrs.insert("fields".into(), json!(block.fields));
        let Some(text) = plain_text(&block.content) else {
            let mut held = Vec::new();
            self.subtree(block, seen, &mut held);
            let body = Attrs::from([("blocks".to_owned(), json!(held))]);
            return Some(make("block", attrs, vec![make("sealed", body, vec![])]));
        };
        let mut body = Attrs::new();
        body.insert("checked".into(), json!(text.checked));
        body.insert("color".into(), json!(text.color));
        let name = if text.style == style::CODE {
            "code"
        } else {
            body.insert("style".into(), json!(text.style));
            "line"
        };
        let mut content = vec![make(name, body, runs(text))];
        content.extend(block.children_ids.iter().filter_map(|c| self.node(c, seen)));
        Some(make("block", attrs, content))
    }

    fn subtree(&self, block: &Block, seen: &mut HashSet<String>, out: &mut Vec<Block>) {
        let at = out.len();
        out.push(block.clone());
        let mut kids = Vec::new();
        for id in &block.children_ids {
            if let Some(child) = self.by_id.get(id.as_str())
                && seen.insert(id.clone())
            {
                kids.push(id.clone());
                self.subtree(child, seen, out);
            }
        }
        out[at].children_ids = kids;
    }
}

fn make(name: &str, attrs: Attrs, content: Vec<Node>) -> Node {
    schema()
        .node(name, Some(attrs), Fragment::from(content), Vec::new())
        .expect("the page schema has this node")
}

/// The text cut where its marks start and end.
fn runs(text: &TextContent) -> Vec<Node> {
    let marks = text.marks.as_deref().unwrap_or_default();
    let mut cuts = vec![0, text.text.len()];
    let spans: Vec<(usize, usize, Mark)> = marks
        .iter()
        .map(|m| {
            let from = utf16_to_byte(&text.text, m.from as usize);
            let to = utf16_to_byte(&text.text, m.to as usize);
            cuts.extend([from, to]);
            (from, to, mark(m.kind, m.param.as_deref()))
        })
        .collect();
    cuts.sort_unstable();
    cuts.dedup();
    cuts.windows(2)
        .map(|w| {
            let mut set = Vec::new();
            for (from, to, mark) in &spans {
                if *from <= w[0] && *to >= w[1] {
                    set = mark.add_to_set(&set);
                }
            }
            schema().text(&text.text[w[0]..w[1]], set)
        })
        .collect()
}

fn mark(kind: u32, param: Option<&str>) -> Mark {
    let param = param.filter(|p| !p.is_empty()).map_or(Value::Null, |p| json!(p));
    let mut attrs = Attrs::from([("param".to_owned(), param)]);
    let name = match MARKS.iter().find(|(_, k)| *k == kind) {
        Some((name, _)) => name,
        None => {
            attrs.insert("kind".into(), json!(kind));
            "other"
        }
    };
    schema().mark(name, Some(attrs)).expect("the page schema has this mark")
}

/// The byte `offset` UTF-16 units into `text`, at most its end.
fn utf16_to_byte(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (at, ch) in text.char_indices() {
        if units >= offset {
            return at;
        }
        units += ch.len_utf16();
    }
    text.len()
}
