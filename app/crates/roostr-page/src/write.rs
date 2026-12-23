use std::collections::{HashMap, HashSet};

use nsh_base::rich_editor::model::{Attrs, Fragment, Mark, Node};
use roostr_core::types::{Block, BlockContent, TextContent, layout, style};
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
        nodes.push(crate::keys::blank());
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
        let attrs = looks(block, "id", &block.id);
        if let Some(columns) = self.columns(block) {
            let mut nodes = Vec::new();
            for column in columns {
                if seen.insert(column.id.clone()) {
                    let inside = column.children_ids.iter().filter_map(|b| self.node(b, seen)).collect();
                    nodes.push(make("column", looks(column, "id", &column.id), inside));
                }
            }
            return Some(make("row", attrs, nodes));
        }
        if let Some(table) = self.table(block, seen) {
            return Some(make("block", attrs, vec![table]));
        }
        let Some(text) = plain_text(&block.content) else {
            let mut held = Vec::new();
            self.subtree(block, seen, &mut held);
            // The node around it has the id.
            held[0].id.clear();
            let body = Attrs::from([("blocks".to_owned(), json!(held))]);
            return Some(make("block", attrs, vec![make("sealed", body, vec![])]));
        };
        let mut content = vec![body(text)];
        content.extend(block.children_ids.iter().filter_map(|c| self.node(c, seen)));
        Some(make("block", attrs, content))
    }

    /// The columns of a row of them; none for any other block.
    fn columns(&self, block: &Block) -> Option<Vec<&Block>> {
        let is = |b: &Block, kind: u32| only_layout(&b.content) == Some(kind);
        let kids: Vec<&Block> = block.children_ids.iter().filter_map(|c| self.by_id.get(c.as_str()).copied()).collect();
        (is(block, layout::ROW) && !kids.is_empty() && kids.iter().all(|c| is(c, layout::COLUMN))).then_some(kids)
    }

    /// A table whose every row has a cell of text for every column. Any other stays sealed, so
    /// nothing in it is dropped.
    fn table(&self, block: &Block, seen: &mut HashSet<String>) -> Option<Node> {
        let only = BlockContent { table: block.content.table.clone(), ..Default::default() };
        if block.content.table.is_none() || block.content != only {
            return None;
        }
        let get = |id: &String| self.by_id.get(id.as_str()).copied();
        let bare = |b: &Block| {
            let looks = b.align.is_none() && b.background_color.is_none() && b.fields.is_none();
            looks.then_some(())
        };
        let [columns, rows] = &block.children_ids[..] else { return None };
        let (columns, rows) = (get(columns)?, get(rows)?);
        let lists = (only_layout(&columns.content), only_layout(&rows.content));
        if lists != (Some(layout::TABLE_COLUMNS), Some(layout::TABLE_ROWS)) || rows.children_ids.is_empty() {
            return None;
        }
        let mut used = vec![columns.id.clone(), rows.id.clone()];
        bare(columns)?;
        bare(rows)?;
        for id in &columns.children_ids {
            let column = get(id)?;
            column.content.table_column.as_ref()?;
            bare(column)?;
            used.push(column.id.clone());
            if !column.children_ids.is_empty() {
                return None;
            }
        }
        let mut lines = Vec::new();
        for id in &rows.children_ids {
            let row = get(id)?;
            bare(row)?;
            let header = row.content.table_row.as_ref()?.is_header;
            let name = if header == Some(true) { "head" } else { "cell" };
            if row.children_ids.len() != columns.children_ids.len() {
                return None;
            }
            let mut cells = Vec::new();
            for (id, column) in row.children_ids.iter().zip(&columns.children_ids) {
                let cell = get(id)?;
                let text = plain_text(&cell.content).filter(|t| t.style != style::CODE)?;
                if *id != format!("{}-{column}", row.id) || !cell.children_ids.is_empty() {
                    return None;
                }
                used.push(id.clone());
                cells.push(make(name, looks(cell, "column", column), vec![body(text)]));
            }
            used.push(row.id.clone());
            let attrs = Attrs::from([("id".to_owned(), json!(row.id)), ("header".to_owned(), json!(header.filter(|on| *on)))]);
            lines.push(make("tr", attrs, cells));
        }
        let mut once = HashSet::new();
        if used.iter().any(|id| seen.contains(id) || !once.insert(id)) {
            return None;
        }
        let ids = Attrs::from([("columns".to_owned(), json!(columns.id)), ("rows".to_owned(), json!(rows.id))]);
        seen.extend(used);
        Some(make("table", ids, lines))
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

/// `block`'s attributes as its node keeps them, `id` under `name`.
fn looks(block: &Block, name: &str, id: &str) -> Attrs {
    Attrs::from([
        (name.to_owned(), json!(id)),
        ("align".to_owned(), json!(block.align)),
        ("background".to_owned(), json!(block.background_color)),
        ("fields".to_owned(), json!(block.fields)),
    ])
}

/// The layout a block is, when it is that and nothing else.
fn only_layout(content: &BlockContent) -> Option<u32> {
    let is = content.layout.as_ref()?.style;
    let layout = Some(roostr_core::types::LayoutContent { style: is });
    (*content == BlockContent { layout, ..Default::default() }).then_some(is)
}

/// The line or code block of `text`.
fn body(text: &TextContent) -> Node {
    // The store fills in what was not said: a block is the same node before and after.
    let mut attrs = Attrs::from([
        ("checked".to_owned(), json!(text.checked.filter(|on| *on))),
        ("color".to_owned(), json!(text.color.as_ref().filter(|c| !c.is_empty()))),
    ]);
    if text.style == style::CODE {
        return make("code", attrs, runs(text));
    }
    attrs.insert("style".into(), json!(text.style));
    make("line", attrs, runs(text))
}

pub(crate) fn make(name: &str, attrs: Attrs, content: Vec<Node>) -> Node {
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
