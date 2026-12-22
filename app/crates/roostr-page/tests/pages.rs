//! Pages through the editor's document and back. With `ROOSTR_CORPUS` set to a JSON list of
//! `{id, blocks}`, the same checks also run over every page in it.

use std::collections::HashSet;

use nsh_base::rich_editor::{model::Node, transform::Transform};
use roostr_core::types::Block;
use roostr_doc::{Op, apply_all};
use roostr_page::{Page, baseline, diff, read, schema, to_doc};
use serde_json::{Value, json};

fn blocks(value: Value) -> Vec<Block> {
    serde_json::from_value(value).unwrap()
}

fn sample() -> Vec<Block> {
    let text = |id: &str, text: &str, style: u32, kids: &[&str]| json!({ "id": id, "childrenIds": kids, "content": { "text": { "text": text, "style": style } } });
    blocks(json!([
        text("h", "Plan 🐓", 2, &[]),
        { "id": "m", "content": { "text": { "text": "a 😀 bold link", "style": 0, "marks": [
            { "from": 2, "to": 9, "type": 0 },
            { "from": 5, "to": 14, "type": 5, "param": "https://roostr.space" },
            { "from": 0, "to": 1, "type": 42, "param": "from the future" },
        ] } } },
        { "id": "c", "childrenIds": ["c1", "c2"], "align": 1, "backgroundColor": "red",
          "content": { "text": { "text": "todo", "style": 8, "checked": true } } },
        text("c1", "one\ntwo", 6, &["c1a"]),
        text("c1a", "deep", 7, &[]),
        text("c2", "let x = 1;\n", 5, &[]),
        { "id": "t", "childrenIds": ["tc", "tr"], "content": { "table": {} } },
        { "id": "tc", "childrenIds": ["col"], "content": { "layout": { "style": 5 } } },
        { "id": "col", "content": { "tableColumn": {} } },
        { "id": "tr", "childrenIds": ["row"], "content": { "layout": { "style": 4 } } },
        { "id": "row", "childrenIds": ["row-col"], "content": { "tableRow": { "isHeader": true } } },
        text("row-col", "cell", 0, &[]),
        { "id": "b", "content": { "custom": { "contentType": "bookmark", "meta": { "url": "https://x.y" } } } },
        { "id": "d", "childrenIds": ["d1"], "content": { "custom": { "contentType": "discussion" } } },
        { "id": "d1", "content": { "custom": { "contentType": "chat", "meta": { "text": "hi" } } } },
    ]))
}

fn corpus() -> Vec<(String, Vec<Block>)> {
    let mut pages = vec![("sample".to_owned(), sample()), ("empty".to_owned(), Vec::new())];
    if let Ok(path) = std::env::var("ROOSTR_CORPUS") {
        let list: Vec<Value> = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
        for page in list {
            pages.push((page["id"].as_str().unwrap().to_owned(), blocks(page["blocks"].clone())));
        }
    }
    pages
}

struct Rng(u64);

impl Rng {
    fn below(&mut self, n: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        (self.0 % n.max(1) as u64) as usize
    }
}

fn ids(blocks: &[Block]) -> HashSet<String> {
    blocks.iter().map(|b| b.id.clone()).collect()
}

fn read_edited(doc: &Node, known: &HashSet<String>) -> Page {
    let mut n = 0;
    read(doc, known, &mut || {
        n += 1;
        format!("new-{n}")
    })
}

/// Applies the edits between `blocks` and `doc` to `blocks`; the page must then read as `doc`
/// does, with everything outside the body as it was.
fn check(name: &str, blocks: &[Block], doc: &Node) -> Vec<Op> {
    let old = baseline(blocks);
    let new = read_edited(doc, &ids(blocks));
    let ops = diff(&old, &new);
    let mut saved = blocks.to_vec();
    apply_all(&mut saved, &ops);
    let back = baseline(&saved);
    assert_eq!(back.roots, new.roots, "{name}: roots");
    assert_eq!(back.blocks, new.blocks, "{name}: blocks");
    // Counted in the document itself, so a block the reader would skip shows.
    let mut nodes = 0;
    doc.descendants(&mut |node, _, _, _| {
        nodes += usize::from(node.ty().name() == "block");
        if node.ty().name() == "sealed" {
            nodes += node.attrs()["blocks"].as_array().unwrap().len().max(1) - 1;
        }
        true
    });
    if !new.blocks.is_empty() {
        assert_eq!(new.blocks.len(), nodes, "{name}: a block of the document was not read");
    }
    let body: HashSet<&str> = old.blocks.iter().map(|b| b.id.as_str()).collect();
    for block in blocks.iter().filter(|b| !body.contains(b.id.as_str())) {
        let kept = saved.iter().find(|b| b.id == block.id);
        assert_eq!(kept, Some(block), "{name}: a block outside the body changed");
    }
    ops
}

#[test]
fn an_unedited_page_saves_nothing_and_keeps_every_block() {
    for (name, blocks) in corpus() {
        let doc = to_doc(&blocks);
        doc.check().unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(check(&name, &blocks, &doc), [], "{name}");
        // The same through the editor's JSON.
        let again = Node::from_json(schema(), &doc.to_json()).unwrap();
        assert_eq!(check(&name, &blocks, &again), [], "{name}: through JSON");
        // Nothing of the body is lost on the way in: text, kinds and nesting as stored.
        let page = baseline(&blocks);
        for block in &page.blocks {
            let stored = blocks.iter().find(|b| b.id == block.id).unwrap();
            assert_eq!(block.children_ids, stored.children_ids, "{name} {}", block.id);
            assert_eq!(block.fields, stored.fields, "{name} {}", block.id);
            assert_eq!(block.align, stored.align, "{name} {}", block.id);
            assert_eq!(block.background_color, stored.background_color, "{name}");
            let (mut a, mut b) = (block.content.clone(), stored.content.clone());
            for content in [&mut a, &mut b] {
                if let Some(text) = &mut content.text {
                    text.marks = None;
                }
            }
            assert_eq!(a, b, "{name} {}", block.id);
        }
        let hidden = blocks.iter().filter(|b| roostr_page::is_internal(b)).count();
        if hidden == 0 {
            assert_eq!(page.blocks.len(), blocks.len(), "{name}: every block is in the page");
        }
    }
}

#[test]
fn marks_keep_their_place_kind_and_target() {
    let page = baseline(&sample());
    let text = page.blocks.iter().find(|b| b.id == "m").unwrap().content.text.clone().unwrap();
    let marks: Vec<_> = text.marks.unwrap().into_iter().map(|m| (m.from, m.to, m.kind, m.param)).collect();
    assert_eq!(marks, [
        (0, 1, 42, Some("from the future".into())),
        (2, 9, 0, None),
        (5, 14, 5, Some("https://roostr.space".into())),
    ]);
}

#[test]
fn a_typed_word_saves_one_block() {
    let blocks = sample();
    let mut tr = Transform::new(to_doc(&blocks));
    tr.insert(3, schema().text("My ", vec![]).into()).unwrap();
    let ops = check("typed", &blocks, tr.doc());
    let [Op::Content { id, content }] = &ops[..] else {
        panic!("{ops:?}");
    };
    assert_eq!((id.as_str(), content.text.as_ref().unwrap().text.as_str()), ("h", "PMy lan 🐓"));
}

#[test]
fn a_split_makes_a_new_block_and_the_first_half_keeps_the_id() {
    let blocks = sample();
    let mut tr = Transform::new(to_doc(&blocks));
    tr.split(4, 2, None).unwrap();
    let page = read_edited(tr.doc(), &ids(&blocks));
    assert_eq!(page.roots[..3], ["h", "new-1", "m"]);
    assert_eq!(page.fresh.len(), 1);
    assert_eq!(check("split", &blocks, tr.doc()).len(), 2);
}

#[test]
fn a_pasted_copy_of_a_table_gets_its_own_ids() {
    let blocks = sample();
    let doc = to_doc(&blocks);
    let mut table = None;
    let mut at = 0;
    doc.content().iter().for_each(|n| {
        if n.attrs()["id"] == "t" {
            table = Some(n.clone());
        }
        at += n.node_size();
    });
    let mut tr = Transform::new(doc);
    tr.insert_node(at, table.unwrap()).unwrap();
    let page = read_edited(tr.doc(), &ids(&blocks));
    let row = page.blocks.iter().rfind(|b| b.content.table_row.is_some()).unwrap();
    let column = page.blocks.iter().rfind(|b| b.content.table_column.is_some()).unwrap();
    assert_ne!(row.id, "row");
    assert_eq!(row.children_ids, [format!("{}-{}", row.id, column.id)]);
    check("table copy", &blocks, tr.doc());
}

#[test]
fn deleting_a_parent_keeps_a_child_moved_out_of_it() {
    let blocks = sample();
    let mut edited = baseline(&blocks);
    edited.roots.retain(|r| r != "c");
    edited.roots.insert(0, "c1".into());
    edited.blocks.retain(|b| b.id != "c" && b.id != "c2");
    let ops = diff(&baseline(&blocks), &edited);
    let mut saved = blocks.clone();
    apply_all(&mut saved, &ops);
    assert_eq!(baseline(&saved).roots, ["c1", "h", "m", "t", "b"]);
    assert!(saved.iter().any(|b| b.id == "c1a") && !saved.iter().any(|b| b.id == "c2"));
}

#[test]
fn writing_on_an_empty_page_adds_its_first_block() {
    let mut tr = Transform::new(to_doc(&[]));
    tr.insert(2, schema().text("hello", vec![]).into()).unwrap();
    let ops = check("first line", &[], tr.doc());
    assert!(matches!(&ops[..], [Op::Insert { block, .. }] if block.id == "new-1"), "{ops:?}");
}

/// What the `/` menu makes saves like anything else: ids given, cells named by row and column.
#[test]
fn a_new_table_and_its_edits_save() {
    use nsh_base::rich_editor::state::{EditorState, EditorStateConfig, TextSelection};
    use roostr_page::insert;
    let line = || blocks(json!([{ "id": "a", "content": { "text": { "text": "Before /tab", "style": 0 } } }]));
    let state = |blocks: &[Block]| {
        EditorState::create(EditorStateConfig::new(schema().clone()).doc(to_doc(blocks))).unwrap()
    };
    let start = state(&line());
    let mut tr = start.tr();
    tr.set_selection(TextSelection::create(tr.doc(), 13, None));
    assert!(insert::place(&mut tr, 9..13, &insert::table(2, 2)));
    let ops = check("table", &line(), tr.doc());
    let mut saved = line();
    apply_all(&mut saved, &ops);
    assert_eq!(saved.iter().find(|b| b.id == "a").unwrap().content.text.as_ref().unwrap().text, "Before ");
    let held: Vec<Block> = saved.iter().filter(|b| b.id != "a").cloned().collect();
    let (rows, columns) = (insert::rows(&held), insert::columns(&held));
    assert_eq!((rows.len(), columns.len()), (2, 2));
    assert!(saved.iter().any(|b| b.id == format!("{}-{}", rows[1], columns[0])), "{saved:?}");

    // Then a cell written, a row and a column added, the first row gone.
    let doc = to_doc(&saved);
    let mut at = None;
    doc.descendants(&mut |node, pos, _, _| {
        if insert::is_table(node) {
            at = Some((pos, node.attrs().get("blocks").cloned().unwrap()));
        }
        true
    });
    let (pos, blocks) = at.unwrap();
    let mut table: Vec<Block> = serde_json::from_value(blocks).unwrap();
    insert::set_cell(&mut table, &rows[1], &columns[1], "Total 🐓");
    insert::add_row(&mut table, "row3".into());
    insert::add_column(&mut table, "col3".into());
    insert::remove_row(&mut table, &rows[0]);
    let mut tr = Transform::new(doc);
    tr.set_node_attribute(pos, "blocks", serde_json::json!(table)).unwrap();
    let ops = check("table edits", &saved, tr.doc());
    apply_all(&mut saved, &ops);
    let now = |id: String| saved.iter().find(|b| b.id == id).map(|b| b.content.text.clone().unwrap().text);
    assert_eq!(now(format!("{}-{}", rows[1], columns[1])).as_deref(), Some("Total 🐓"));
    assert_eq!(now("row3-col3".into()).as_deref(), Some(""));
    assert_eq!(now(format!("{}-{}", rows[0], columns[0])), None);
}

/// The menu at a block's side: each change saves, and one that sets nothing new saves nothing.
#[test]
fn a_block_s_menu_saves_what_it_changes() {
    use nsh_base::rich_editor::state::{EditorState, EditorStateConfig};
    use roostr_page::insert::{Change, change};
    let page = || {
        blocks(json!([
            { "id": "a", "childrenIds": ["a1"], "content": { "text": { "text": "One", "style": 0 } } },
            { "id": "a1", "content": { "text": { "text": "Under", "style": 0 } } },
            { "id": "b", "content": { "text": { "text": "Two", "style": 0 } } },
        ]))
    };
    let after = |what: Change| {
        let state = EditorState::create(EditorStateConfig::new(schema().clone()).doc(to_doc(&page()))).unwrap();
        let mut tr = state.tr();
        assert!(change(&mut tr, 0, what), "{what:?}");
        let ops = check("menu", &page(), tr.doc());
        let mut saved = page();
        apply_all(&mut saved, &ops);
        (saved, ops)
    };
    let (saved, ops) = after(Change::Align(2));
    assert_eq!((saved[0].align, ops.len()), (Some(2), 1));
    let (saved, ops) = after(Change::Background("#4e2c21"));
    assert_eq!((saved[0].background_color.as_deref(), ops.len()), (Some("#4e2c21"), 1));
    assert!(after(Change::Align(0)).1.is_empty());
    let text = |b: &Block| b.content.text.clone().unwrap();
    assert_eq!(text(&after(Change::Ink("#f55522")).0[0]).color.as_deref(), Some("#f55522"));
    let (saved, _) = after(Change::Line(6));
    assert_eq!((text(&saved[0]).style, saved[0].children_ids.len()), (6, 1));
    let (saved, _) = after(Change::Duplicate);
    assert_eq!(saved.iter().filter(|b| text(b).text == "Under").count(), 2);
    let (saved, _) = after(Change::Delete);
    assert_eq!(saved.iter().map(|b| b.id.as_str()).collect::<Vec<_>>(), ["b"]);
}

/// Edits of every kind at random places: each result saves to exactly what the document says.
#[test]
fn random_edits_save_to_what_the_document_shows() {
    let mut rng = Rng(0x9E3779B97F4A7C15);
    let (mut edits, mut pages) = (0, 0);
    for (name, blocks) in corpus() {
        let doc = to_doc(&blocks);
        if blocks.is_empty() || blocks.len() > 1500 {
            continue;
        }
        pages += 1;
        for _ in 0..8 {
            let mut tr = Transform::new(doc.clone());
            for _ in 0..1 + rng.below(6) {
                let now = tr.doc().clone();
                let size = now.content().size();
                let (a, b) = (rng.below(size + 1), rng.below(size + 1));
                let (a, b) = (a.min(b), a.max(b));
                let near = a + rng.below(40).min(b - a);
                let mut next = Transform::new(now.clone());
                let done = match rng.below(6) {
                    0 => next.delete_range(a, near).is_ok(),
                    1 => next.insert(a, schema().text("new\n😀", vec![]).into()).is_ok(),
                    2 => next.split(a, 2, None).is_ok(),
                    3 => next.add_mark(a, near, schema().mark("bold", None).unwrap()).is_ok(),
                    // A drag or a copy: a whole block to somewhere else, maybe inside another.
                    kind => now.node_at(a).filter(|n| n.ty().name() == "block").is_some_and(|n| {
                        let end = a + n.node_size();
                        let gone = kind == 4;
                        if gone && (now.child_count() < 2 || next.delete(a, end).is_err()) {
                            return false;
                        }
                        let to = if !gone || b < a { b } else { b.saturating_sub(n.node_size()) };
                        to <= next.doc().content().size() && next.insert_node(to, n).is_ok()
                    }),
                };
                if done && next.doc().check().is_ok() {
                    tr = next;
                    edits += 1;
                }
            }
            check(&name, &blocks, tr.doc());
        }
    }
    println!("{edits} edits over {pages} pages");
    assert!(edits > 0);
}
