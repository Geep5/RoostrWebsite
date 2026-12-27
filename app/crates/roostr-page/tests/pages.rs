//! Pages through the editor's document and back. With `ROOSTR_CORPUS` set to a JSON list of
//! `{id, blocks}`, the same checks also run over every page in it.

mod store;

use std::collections::HashSet;

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig, Transaction};
use nsh_base::rich_editor::tables::fix_tables;
use nsh_base::rich_editor::transform::Transform;
use roostr_core::types::Block;
use roostr_doc::Op;
use roostr_page::columns::{Side, carry, tidy};
use roostr_page::{Page, adopted, baseline, diff, moved, read, schema, to_doc};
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
        { "id": "side", "childrenIds": ["left", "right"], "content": { "layout": { "style": 0 } } },
        { "id": "left", "childrenIds": ["l1", "l2"], "content": { "layout": { "style": 1 } },
          "fields": { "entries": { "width": { "numberValue": 0.3 } } } },
        text("l1", "on the left", 0, &["l1a"]),
        text("l1a", "under it", 6, &[]),
        text("l2", "and below", 0, &[]),
        { "id": "right", "childrenIds": ["r1"], "content": { "layout": { "style": 1 } } },
        { "id": "r1", "content": { "custom": { "contentType": "file", "meta": { "name": "x.png" } } } },
        { "id": "new", "childrenIds": ["n1"], "content": { "custom": { "contentType": "from the future" } } },
        text("n1", "kept", 0, &[]),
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
    read(doc, known, &mut || loop {
        n += 1;
        let id = format!("new-{n}");
        if !known.contains(&id) {
            return id;
        }
    })
}

/// Applies the edits between `blocks` and `doc` to `blocks`; the page must then read as `doc`
/// does, with everything outside the body as it was.
fn check(name: &str, blocks: &[Block], doc: &Node) -> Vec<Op> {
    let old = baseline(blocks);
    let mut new = read_edited(doc, &ids(blocks));
    let ops = diff(&old, &new);
    let mut saved = blocks.to_vec();
    store::apply(&mut saved, &ops);
    let mut back = baseline(&saved);
    // Rows and columns made here have the store's ids now, and share the room evenly there.
    new.rename(&adopted(&new, &saved));
    for block in back.blocks.iter_mut().chain(&mut new.blocks).filter(|b| b.content.layout.is_some()) {
        block.fields = None;
    }
    assert_eq!(back.roots, new.roots, "{name}: roots");
    let apart = back.blocks.iter().zip(&new.blocks).find(|(a, b)| a != b);
    assert_eq!(apart, None, "{name}: {ops:#?}");
    assert_eq!(back.blocks.len(), new.blocks.len(), "{name}: blocks");
    // Counted in the document itself, so a block the reader would skip shows.
    let mut nodes = 0;
    doc.descendants(&mut |node, _, _, _| {
        nodes += usize::from(matches!(node.ty().name(), "block" | "row" | "column"));
        if node.ty().name() == "table" {
            let (rows, cells) = (node.child_count(), node.child(0).child_count());
            nodes += 2 + cells + rows * (1 + cells);
        }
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
                    // Said or not, these are what a block has anyway.
                    text.checked = text.checked.filter(|on| *on);
                    text.color = text.color.take().filter(|c| !c.is_empty());
                }
                if let Some(row) = &mut content.table_row {
                    row.is_header = row.is_header.filter(|on| *on);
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
    ops.iter().for_each(|op| store::apply_op(&mut saved, op));
    assert_eq!(baseline(&saved).roots, ["c1", "h", "m", "t", "b", "side", "new"]);
    assert!(saved.iter().any(|b| b.id == "c1a") && !saved.iter().any(|b| b.id == "c2"));
}

#[test]
fn writing_on_an_empty_page_adds_its_first_block() {
    let mut tr = Transform::new(to_doc(&[]));
    tr.insert(2, schema().text("hello", vec![]).into()).unwrap();
    let ops = check("first line", &[], tr.doc());
    assert!(matches!(&ops[..], [Op::Insert { block, .. }] if block.id == "new-1"), "{ops:?}");
}

fn state(blocks: &[Block]) -> EditorState {
    EditorState::create(EditorStateConfig::new(schema().clone()).doc(to_doc(blocks))).unwrap()
}

/// Where the node named `name` whose first id-like attribute is `id` starts.
fn at(doc: &Node, id: &str) -> usize {
    let mut found = None;
    doc.descendants(&mut |node, pos, _, _| {
        if ["id", "columns"].iter().any(|name| node.attrs().get(*name) == Some(&json!(id))) {
            found = Some(pos);
        }
        true
    });
    found.unwrap_or_else(|| panic!("no {id}"))
}

/// The page as text: columns in brackets, children in parentheses.
fn shape(blocks: &[Block]) -> String {
    fn draw(blocks: &[Block], id: &str) -> String {
        let b = blocks.iter().find(|b| b.id == id).unwrap();
        let kids = || b.children_ids.iter().map(|c| draw(blocks, c)).collect::<Vec<_>>().join(" ");
        match (&b.content.layout, &b.content.text) {
            (Some(l), _) if l.style == 0 => format!("[{}]", kids()),
            (Some(_), _) => format!("|{}|", kids()),
            (_, Some(t)) if b.children_ids.is_empty() => t.text.clone(),
            (_, Some(t)) => format!("{}({})", t.text, kids()),
            _ => "*".to_owned(),
        }
    }
    let page = baseline(blocks);
    page.roots.iter().map(|r| draw(&page.blocks, r)).collect::<Vec<_>>().join(" ")
}

/// Blocks a to e, `e` under `d`.
fn letters() -> Vec<Block> {
    let text = |id: &str, kids: &[&str]| json!({ "id": id, "childrenIds": kids, "content": { "text": { "text": id, "style": 0 } } });
    blocks(json!([text("a", &[]), text("b", &[]), text("c", &[]), text("d", &["e"]), text("e", &[])]))
}

/// Edits `page` with `edit`, tidies it, and says how the store has it then.
fn saved(page: &[Block], edit: impl FnOnce(&mut Transaction)) -> Vec<Block> {
    let mut tr = state(page).tr();
    edit(&mut tr);
    tidy(&mut tr);
    let ops = check("edit", page, tr.doc());
    let mut saved = page.to_vec();
    store::apply(&mut saved, &ops);
    saved
}

fn carried(page: &[Block], ids: &[&str], to: &str, side: Side) -> Vec<Block> {
    saved(page, |tr| {
        let doc = tr.doc().clone();
        let starts: Vec<usize> = ids.iter().map(|id| at(&doc, id)).collect();
        assert!(carry(tr, &starts, at(&doc, to), side), "{ids:?} {side:?} {to}");
    })
}

#[test]
fn a_block_carried_beside_another_makes_columns_and_out_again_unmakes_them() {
    let page = letters();
    assert_eq!(shape(&page), "a b c d(e)");
    let two = carried(&page, &["a"], "b", Side::Right);
    assert_eq!(shape(&two), "[|b| |a|] c d(e)");
    let three = carried(&two, &["d"], "a", Side::Left);
    assert_eq!(shape(&three), "[|b| |d(e)| |a|] c");
    let under = carried(&three, &["c"], "b", Side::Below);
    assert_eq!(shape(&under), "[|b c| |d(e)| |a|]");
    let under = carried(&under, &["e"], "a", Side::Inside);
    assert_eq!(shape(&under), "[|b c| |d| |a(e)|]");
    let out = carried(&under, &["d"], "b", Side::Above);
    assert_eq!(shape(&out), "[|d b c| |a(e)|]");
    let row = baseline(&out).roots[0].clone();
    let out = carried(&out, &["a"], &row, Side::Above);
    assert_eq!(shape(&out), "a(e) d b c");
    // Several at once stay together and in order; columns never go in columns.
    let many = carried(&page, &["a", "c"], "d", Side::Left);
    assert_eq!(shape(&many), "b [|a c| |d(e)|]");
    let row = baseline(&many).roots[1].clone();
    assert_eq!(shape(&carried(&many, &[&row], "b", Side::Right)), "[|b| |a c d(e)|]");
    // A block goes nowhere inside itself.
    let mut tr = state(&page).tr();
    let (d, e) = (at(tr.doc(), "d"), at(tr.doc(), "e"));
    assert!(!carry(&mut tr, &[d], e, Side::Below));
}

/// What the `/` menu makes saves like anything else: ids given, cells named by row and column.
#[test]
fn a_new_table_and_its_edits_save() {
    use nsh_base::rich_editor::state::TextSelection;
    use roostr_page::insert;
    use roostr_page::table::{Grid, grid};
    let line = blocks(json!([{ "id": "a", "content": { "text": { "text": "Before /tab", "style": 0 } } }]));
    let page = saved(&line, |tr| {
        let caret = TextSelection::create(tr.doc(), 13, None);
        tr.set_selection(caret);
        assert!(insert::place(tr, 9..13, &insert::table(2, 2)));
        tr.insert_text("Total 🐓", None, None);
    });
    let text = |page: &[Block], id: &str| page.iter().find(|b| b.id == id).map(|b| b.content.text.clone().unwrap().text);
    assert_eq!(text(&page, "a").as_deref(), Some("Before "));
    let list = |page: &[Block], style: u32| {
        let is = |b: &&Block| b.content.layout.as_ref().is_some_and(|l| l.style == style);
        page.iter().find(is).unwrap().children_ids.clone()
    };
    let (rows, columns) = (list(&page, 4), list(&page, 5));
    assert_eq!((rows.len(), columns.len()), (2, 2));
    // The caret went into the first cell.
    assert_eq!(text(&page, &format!("{}-{}", rows[0], columns[0])).as_deref(), Some("Total 🐓"));

    // Another row and another column, a header, the second row gone.
    let table = page.iter().find(|b| b.content.table.is_some()).unwrap().children_ids[0].clone();
    let page = saved(&page, |tr| {
        let at = at(tr.doc(), &table);
        assert!(grid(tr, at, Grid::Row(2)) && grid(tr, at, Grid::Column(1)));
        tr.insert_text("Between", None, None);
        assert!(grid(tr, at, Grid::Header(0)) && grid(tr, at, Grid::DeleteRow(1)));
    });
    let (now, wide) = (list(&page, 4), list(&page, 5));
    assert_eq!((now.len(), wide.len()), (2, 3));
    assert_eq!((&now[0], &wide[0], &wide[2]), (&rows[0], &columns[0], &columns[1]));
    assert_eq!(text(&page, &format!("{}-{}", now[0], wide[0])).as_deref(), Some("Total 🐓"));
    assert_eq!(text(&page, &format!("{}-{}", now[0], wide[1])).as_deref(), Some("Between"));
    assert!(page.iter().find(|b| b.id == now[0]).unwrap().content.table_row.as_ref().unwrap().is_header == Some(true));
    assert_eq!(text(&page, &format!("{}-{}", rows[1], columns[0])), None);
    // The column that goes takes its own cells and no other's.
    let page = saved(&page, |tr| {
        let at = at(tr.doc(), &table);
        assert!(grid(tr, at, Grid::DeleteColumn(1)));
    });
    assert_eq!(list(&page, 5), [columns[0].clone(), columns[1].clone()]);
    assert_eq!(text(&page, &format!("{}-{}", now[0], wide[0])).as_deref(), Some("Total 🐓"));
}

/// The menu at a block's side: each change saves, and one that sets nothing new saves nothing.
#[test]
fn a_block_s_menu_saves_what_it_changes() {
    use roostr_page::insert::{Change, change};
    let page = || {
        blocks(json!([
            { "id": "a", "childrenIds": ["a1"], "content": { "text": { "text": "One", "style": 0 } } },
            { "id": "a1", "content": { "text": { "text": "Under", "style": 0 } } },
            { "id": "b", "content": { "text": { "text": "Two", "style": 0 } } },
        ]))
    };
    let after = |what: Change| {
        let mut tr = state(&page()).tr();
        assert!(change(&mut tr, &[0], what), "{what:?}");
        let ops = check("menu", &page(), tr.doc());
        let mut saved = page();
        ops.iter().for_each(|op| store::apply_op(&mut saved, op));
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
    // Struck through and through; once all of it is, the same takes it off.
    let struck = after(Change::Strike).0;
    assert_eq!(text(&struck[0]).marks.unwrap()[0].kind, 2);
    assert_eq!(text(&struck[1]).marks, None);
    let mut tr = state(&struck).tr();
    assert!(change(&mut tr, &[0], Change::Strike));
    assert_eq!(text(&baseline_of(&struck, tr.doc()).blocks[0]).marks, None);
    // Both blocks at once, the one under the first left as it is.
    let mut tr = state(&page()).tr();
    let both = [at(tr.doc(), "a"), at(tr.doc(), "b")];
    assert!(change(&mut tr, &both, Change::Line(6)));
    let kinds: Vec<u32> = baseline_of(&page(), tr.doc()).blocks.iter().map(|b| text(b).style).collect();
    assert_eq!(kinds, [6, 0, 6]);
    // Nothing left: a line to write on stays.
    let mut tr = state(&page()).tr();
    assert!(change(&mut tr, &both, Change::Delete));
    assert_eq!(to_doc(&[]), tr.doc().clone());
}

fn baseline_of(blocks: &[Block], doc: &Node) -> Page {
    read_edited(doc, &ids(blocks))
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
        for _ in 0..if name == "sample" { 400 } else { 8 } {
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
            // A page's rules run after each edit: every row of a table is as wide as the others,
            // and no column is empty.
            let config = EditorStateConfig::new(schema().clone()).doc(tr.doc().clone());
            let edited = EditorState::create(config).unwrap();
            let mut tr = fix_tables(&edited, None).unwrap_or_else(|| edited.tr());
            tidy(&mut tr);
            check(&name, &blocks, tr.doc());
        }
    }
    println!("{edits} edits over {pages} pages");
    assert!(edits > 0);
}

#[test]
fn the_caret_stays_with_its_letters_when_another_device_writes() {
    let page = |texts: &[&str]| {
        // One block of a page of one, else each its own.
        let id = |t: &str| if texts.len() == 1 { "b".to_owned() } else { t.to_owned() };
        let text = |t: &&str| json!({ "id": id(t), "content": { "text": { "text": t, "style": 0 } } });
        to_doc(&blocks(json!(texts.iter().map(text).collect::<Vec<_>>())))
    };
    let at = |a: &[&str], b: &[&str], pos: usize| moved(page(a).content(), page(b).content(), pos);
    // In "one two" the caret is before "two" (2 opens, 4 letters).
    assert_eq!(at(&["one two"], &["one two three"], 6), 6);
    assert_eq!(at(&["one two"], &["zero one two"], 6), 11);
    // The same letter typed again beside it, and a line put before it.
    assert_eq!(at(&["aa"], &["aaa"], 4), 4);
    assert_eq!(at(&["one", "two"], &["one", "new", "two"], 10), 17);
    // What the store fills in is no change at all.
    let filled = |more: Value| {
        let mut text = json!({ "text": "x", "style": 0 });
        text.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
        to_doc(&blocks(json!([{ "id": "b", "content": { "text": text } }])))
    };
    assert!(filled(json!({})) == filled(json!({ "checked": false, "color": "", "marks": [] })));
}
