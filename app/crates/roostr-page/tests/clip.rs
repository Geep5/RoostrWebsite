//! Copying from a page and pasting in one.

use std::collections::HashSet;
use std::sync::Arc;

use nsh_base::rich_editor::model::Slice;
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig, Selection, TextSelection};
use nsh_base::rich_editor::view::{EditorSession, NodeViews};
use roostr_core::types::Block;
use roostr_page::clip::copied;
use roostr_page::insert::{As, Pasted, paste_as};
use roostr_page::{keys, picks, read, schema, to_doc};
use serde_json::{Value, json};

fn blocks(value: Value) -> Vec<Block> {
    serde_json::from_value(value).unwrap()
}

fn text(id: &str, text: &str, style: u32, kids: &[&str]) -> Value {
    json!({ "id": id, "childrenIds": kids, "content": { "text": { "text": text, "style": style } } })
}

fn open(page: Value) -> EditorSession {
    let config = EditorStateConfig::new(schema().clone())
        .doc(to_doc(&blocks(page)))
        .plugins(keys::plugins(Arc::new(|_| true), Arc::new(|_| {})));
    EditorSession::new(EditorState::create(config).unwrap(), NodeViews::new())
}

fn copy(session: &EditorSession) -> (String, String) {
    let (text, html) = copied(&session.state()).unwrap();
    (text, format!("<meta charset='utf-8'>{html}"))
}

/// The page as lines: `*` a table's row with its cells, `[` a column, else the kind and the text.
fn lines(session: &EditorSession) -> Vec<String> {
    let mut n = 0;
    let page = read(session.state().doc(), &HashSet::new(), &mut || {
        n += 1;
        n.to_string()
    });
    fn draw(all: &[Block], id: &str, depth: usize, out: &mut Vec<String>) {
        let b = all.iter().find(|b| b.id == id).unwrap();
        let c = &b.content;
        let mut line = "  ".repeat(depth);
        if let Some(t) = &c.text {
            let marks: String = t.marks.iter().flatten().map(|m| format!(" {}-{}:{}{}", m.from, m.to, m.kind, m.param.as_deref().unwrap_or(""))).collect();
            let tick = if t.checked == Some(true) { "!" } else { "" };
            line += &format!("{}{tick} {}{marks}", t.style, t.text);
        } else if let Some(custom) = &c.custom {
            line += &custom.content_type;
            line += &custom.meta.iter().flatten().map(|(k, v)| format!(" {k}={v}")).collect::<String>();
        } else if c.layout.as_ref().is_some_and(|l| l.style == 1) {
            line += "[";
        } else if let Some(row) = &c.table_row {
            line += if row.is_header == Some(true) { "**" } else { "*" };
        } else if c.table_column.is_some() || c.layout.as_ref().is_some_and(|l| l.style > 1) {
            b.children_ids.iter().for_each(|c| draw(all, c, depth, out));
            return;
        } else {
            line += if c.table.is_some() { "table" } else { "row" };
        }
        out.push(line);
        b.children_ids.iter().for_each(|c| draw(all, c, depth + 1, out));
    }
    let mut out = Vec::new();
    page.roots.iter().for_each(|r| draw(&page.blocks, r, 0, &mut out));
    out
}

/// The caret at the end of the page, on its last line.
fn to_end(session: &EditorSession) {
    let state = session.state();
    let mut tr = state.tr();
    tr.set_selection(Selection::at_end(state.doc()));
    session.dispatch(tr).unwrap();
}

fn rich() -> Value {
    json!([
        { "id": "m", "content": { "text": { "text": "bold link Ada red", "style": 0, "marks": [
            { "from": 0, "to": 9, "type": 0 }, { "from": 5, "to": 9, "type": 5, "param": "https://roostr.space" },
            { "from": 10, "to": 13, "type": 8, "param": "ada-id" }, { "from": 14, "to": 17, "type": 6, "param": "#f55522" },
        ] } } },
        text("n1", "one  two", 7, &["n1a"]), text("n1a", "under", 6, &[]),
        text("n2", "next", 7, &[]),
        { "id": "t", "content": { "text": { "text": "done", "style": 8, "checked": true, "color": "red" } }, "align": 1, "backgroundColor": "#4e2c21" },
        text("code", "let x = 1;\n  <b>", 5, &[]),
        { "id": "f", "content": { "custom": { "contentType": "file", "meta": { "fileId": "f1", "name": "a.png", "mime": "image/png" } } } },
        { "id": "tb", "childrenIds": ["tc", "tr"], "content": { "table": {} } },
        { "id": "tc", "childrenIds": ["c1", "c2"], "content": { "layout": { "style": 5 } } },
        { "id": "c1", "content": { "tableColumn": {} } }, { "id": "c2", "content": { "tableColumn": {} } },
        { "id": "tr", "childrenIds": ["r1", "r2"], "content": { "layout": { "style": 4 } } },
        { "id": "r1", "childrenIds": ["r1-c1", "r1-c2"], "content": { "tableRow": { "isHeader": true } } },
        text("r1-c1", "Name", 0, &[]), text("r1-c2", "Price", 0, &[]),
        { "id": "r2", "childrenIds": ["r2-c1", "r2-c2"], "content": { "tableRow": {} } },
        { "id": "r2-c1", "content": { "text": { "text": "Eggs", "style": 0, "marks": [{ "from": 0, "to": 4, "type": 0 }] } } },
        text("r2-c2", "3", 0, &[]),
        { "id": "side", "childrenIds": ["l", "r"], "content": { "layout": { "style": 0 } } },
        { "id": "l", "childrenIds": ["l1"], "content": { "layout": { "style": 1 } } }, text("l1", "left", 0, &[]),
        { "id": "r", "childrenIds": ["rr"], "content": { "layout": { "style": 1 } } }, text("rr", "right", 0, &[]),
    ])
}

#[test]
fn copied_blocks_come_back_whole() {
    let from = open(rich());
    let all = picks::all(from.state().doc());
    from.dispatch(picks::pick(&from.state(), &all)).unwrap();
    // Those in columns are picked by themselves: the row's own blocks, not the row.
    let (words, html) = copy(&from);
    assert_eq!(
        words,
        "bold link Ada red\n1. one  two\n  - under\n2. next\n- [x] done\nlet x = 1;\n  <b>\na.png\nName\tPrice\nEggs\t3\nleft\nright"
    );
    for part in ["<strong", "href=\"https://roostr.space\"", "<ol start=\"2\"", "<th", "<pre", "Eggs"] {
        assert!(html.contains(part), "{part} in {html}");
    }
    let to = open(json!([text("a", "Here", 0, &[]), text("b", "", 0, &[])]));
    to_end(&to);
    assert!(to.paste_html(&html));
    let mut want = vec!["0 Here".to_owned()];
    let from = lines(&from);
    want.extend(from[..from.iter().position(|l| l == "row").unwrap()].iter().cloned());
    want.extend(["0 left".to_owned(), "0 right".to_owned()]);
    assert_eq!(lines(&to), want);
    assert!(want.contains(&"0 bold link Ada red 0-9:0 5-9:5https://roostr.space 10-13:8ada-id 14-17:6#f55522".to_owned()));

    // A whole row, columns and all.
    let row = open(rich());
    let mut at = None;
    row.state().doc().for_each(&mut |n, pos, _| if n.ty().name() == "row" { at = Some(pos) });
    row.dispatch(picks::pick(&row.state(), &[at.unwrap()])).unwrap();
    let to = open(json!([text("b", "x", 0, &[])]));
    to_end(&to);
    assert!(to.paste_html(&copy(&row).1));
    assert_eq!(lines(&to), ["0 x", "row", "  [", "    0 left", "  [", "    0 right"]);
}

#[test]
fn words_across_two_blocks_paste_as_two_blocks_and_words_of_one_in_the_line() {
    let from = open(json!([text("a", "First", 6, &[]), text("b", "Second", 6, &[])]));
    let mut tr = from.state().tr();
    tr.set_selection(TextSelection::create(tr.doc(), 4, Some(14)));
    from.dispatch(tr).unwrap();
    let (words, html) = copy(&from);
    assert_eq!(words, "- rst\n- Sec");
    let to = open(json!([text("a", "", 0, &[])]));
    assert!(to.paste_html(&html));
    assert_eq!(lines(&to), ["6 rst", "6 Sec"]);

    let mut tr = from.state().tr();
    tr.set_selection(TextSelection::create(tr.doc(), 4, Some(6)));
    from.dispatch(tr).unwrap();
    let (words, html) = copy(&from);
    assert_eq!(words, "rs");
    let to = open(json!([text("a", "Hi ", 1, &[])]));
    to_end(&to);
    assert!(to.paste_html(&html));
    assert_eq!(lines(&to), ["1 Hi rs"]);
}

#[test]
fn another_app_s_html_becomes_the_blocks_it_looks_like() {
    let to = open(json!([text("a", "Top", 0, &[])]));
    to_end(&to);
    let html = r#"<html><head><style>p{}</style></head><body><!--StartFragment--><b style="font-weight:normal" id="docs-internal-guid-1">
        <h1>Big <span style="font-weight:700">plan</span></h1>
        <p>Some <b>bold</b>, <i>slanted</i> and <a href="https://x.y/z">linked</a>
           words.<br>Second line</p>
        <ul><li>One<ul><li>Under</li></ul></li><li><p>Two</p></li></ul>
        <ol><li>First</li></ol>
        <ul><li><input type="checkbox" checked> Bought</li></ul>
        <blockquote><p>Said</p></blockquote>
        <pre>a
  b</pre><hr>
        <table><thead><tr><th>Name</th><th>Price</th></tr></thead><tbody><tr><td>Eggs<br>big</td></tr></tbody></table>
        <a href="javascript:x()">bad</a></b><!--EndFragment--></body></html>"#;
    assert!(to.paste_html(html));
    assert_eq!(lines(&to), [
        "0 Top",
        "1 Big plan",
        "0 Some bold, slanted and linked words.\nSecond line 5-9:0 11-18:1 23-29:5https://x.y/z",
        "6 One",
        "  6 Under",
        "6 Two",
        "7 First",
        "8! Bought",
        "4 Said",
        "5 a\n  b",
        "divider style=line",
        "table",
        "  **",
        "    0 Name",
        "    0 Price",
        "  *",
        "    0 Eggs\nbig",
        "    0 ",
        "0 bad",
    ]);
    // Text without any formatting: a block for each line.
    let to = open(json!([text("a", "- ", 6, &["k"]), text("k", "kid", 0, &[])]));
    let mut tr = to.state().tr();
    tr.set_selection(TextSelection::create(tr.doc(), 4, None));
    to.dispatch(tr).unwrap();
    assert!(to.paste_text("one\ntwo"));
    assert_eq!(lines(&to), ["6 - one", "6 two", "  0 kid"]);
    // One plain line goes in the line it is pasted in.
    let to = open(json!([text("a", "See ", 0, &[])]));
    to_end(&to);
    assert!(to.paste_html("<p>the <b>end</b></p>"));
    assert_eq!(lines(&to), ["0 See the end 8-11:0"]);
}

#[test]
fn a_table_s_cell_takes_any_paste_as_text() {
    let to = open(rich());
    let mut at = None;
    to.state().doc().descendants(&mut |n, pos, _, _| {
        if n.text() == Some("Price") {
            at = Some(pos + 5);
        }
        true
    });
    let mut tr = to.state().tr();
    tr.set_selection(TextSelection::create(tr.doc(), at.unwrap(), None));
    to.dispatch(tr).unwrap();
    assert!(to.paste_html("<ul><li>in</li><li><b>dollars</b></li></ul>"));
    assert!(to.paste_text("!\n?"));
    let lines = lines(&to);
    assert!(lines.contains(&"    0 Pricein\ndollars!\n? 8-16:0 17-18:0".to_owned()), "{lines:?}");
    assert_eq!(lines.iter().filter(|l| l.starts_with("  *")).count(), 2);
    // Every row still as wide.
    assert_eq!(lines.iter().filter(|l| l.starts_with("    0 ")).count(), 4 + 2);
}

#[test]
fn a_pasted_link_can_become_something_else() {
    let url = "https://vimeo.com/76979871";
    let page = |session: &EditorSession| lines(session);
    let to = open(json!([text("a", "See ", 0, &[]), text("b", "", 0, &[])]));
    let change = |was: &Pasted, how: As| {
        let mut tr = to.state().tr();
        assert!(paste_as(&mut tr, was, how), "{how:?}");
        to.dispatch(tr).unwrap();
    };
    to_end(&to);
    assert!(to.paste_text(url));
    let card = Pasted { at: 8, url: url.into(), block: true };
    let player = format!("embed processor=vimeo src=https://player.vimeo.com/video/76979871 url={url}");
    assert_eq!(page(&to), ["0 See ", &player, "0 "]);
    change(&card, As::Card);
    assert_eq!(page(&to), ["0 See ", &format!("bookmark url={url}"), "0 "]);
    change(&card, As::Player);
    change(&card, As::Link);
    assert_eq!(page(&to), ["0 See ", &format!("0 {url} 0-26:5{url}"), "0 "]);

    let mut tr = to.state().tr();
    tr.set_selection(TextSelection::create(tr.doc(), 6, None));
    to.dispatch(tr).unwrap();
    assert!(to.paste_text(url));
    let words = Pasted { at: 6, url: url.into(), block: false };
    assert_eq!(page(&to)[0], format!("0 See {url} 4-30:5{url}"));
    change(&words, As::Text);
    assert_eq!(page(&to)[0], format!("0 See {url}"));
    change(&words, As::Card);
    assert_eq!(page(&to)[..2], ["0 See ".to_owned(), format!("bookmark url={url}")]);
}

#[test]
fn typing_and_deleting_work_on_picked_blocks() {
    let page = || open(json!([text("a", "A", 0, &["a1"]), text("a1", "under", 0, &[]), text("b", "B", 0, &[]), text("c", "C", 0, &[])]));
    let pick = |session: &EditorSession, which: &[usize]| {
        let all = picks::all(session.state().doc());
        let starts: Vec<usize> = which.iter().map(|i| all[*i]).collect();
        session.dispatch(picks::pick(&session.state(), &starts)).unwrap();
    };
    let session = page();
    pick(&session, &[0, 1, 3]);
    // One inside another goes with it.
    assert_eq!(picks::picked(&session.state()).len(), 2);
    let mut tr = session.state().tr();
    tr.delete_selection();
    session.dispatch(tr).unwrap();
    assert_eq!(lines(&session), ["0 B"]);

    let session = page();
    pick(&session, &[2, 3]);
    let mut tr = session.state().tr();
    tr.insert_text("new", None, None);
    session.dispatch(tr).unwrap();
    assert_eq!(lines(&session), ["0 A", "  0 under", "0 new"]);
    // Picked blocks are replaced by what is pasted.
    pick(&session, &[2]);
    let other = page();
    pick(&other, &[0]);
    let slice: Slice = other.state().selection().content();
    let mut tr = session.state().tr();
    tr.replace_selection(slice);
    session.dispatch(tr).unwrap();
    assert_eq!(lines(&session), ["0 A", "  0 under", "0 A", "  0 under"]);
}

#[test]
fn a_paste_goes_under_the_picked_blocks() {
    let session = open(json!([text("a", "A", 0, &["a1"]), text("a1", "under", 0, &[]), text("b", "B", 0, &[])]));
    let all = picks::all(session.state().doc());
    session.dispatch(picks::pick(&session.state(), &all[..1])).unwrap();
    let (words, html) = copy(&session);
    assert!(session.paste_html(&html));
    assert_eq!(lines(&session), ["0 A", "  0 under", "0 A", "  0 under", "0 B"]);
    // The caret is behind it. Words go under what is picked too, not in its place.
    assert!(session.state().selection().cursor().is_some());
    let again = picks::all(session.state().doc());
    session.dispatch(picks::pick(&session.state(), &again[2..3])).unwrap();
    assert!(session.paste_text("one"));
    assert_eq!(lines(&session), ["0 A", "  0 under", "0 A", "  0 under", "0 one", "0 B"]);
    session.dispatch(picks::pick(&session.state(), &again[2..3])).unwrap();
    assert!(session.paste_text(&words));
    assert_eq!(lines(&session).len(), 8, "{:?}", lines(&session));
}
