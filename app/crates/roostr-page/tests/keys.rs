//! The page's keys, on pages written as indented lines: a letter for the kind, `|` the caret.

use std::sync::Arc;

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig, KeyEvent, TextSelection, Transaction};
use roostr_core::types::{Block, BlockContent, CustomContent, TextContent, style};
use roostr_page::columns::{Side, carry};
use roostr_page::{insert, keys, schema, to_doc};

const KINDS: [(&str, u32); 9] = [
    ("p", style::PARAGRAPH),
    ("h", style::HEADER1),
    ("-", style::BULLET),
    ("#", style::NUMBERED),
    ("x", style::CHECKBOX),
    (">", style::TOGGLE),
    ("q", style::QUOTE),
    ("c", style::CODE),
    ("!", style::CALLOUT),
];

fn page(lines: &str) -> EditorState {
    let mut blocks: Vec<Block> = Vec::new();
    let mut path: Vec<usize> = Vec::new();
    for (i, raw) in lines.lines().enumerate() {
        let depth = (raw.len() - raw.trim_start().len()) / 2;
        let (kind, text) = raw.trim_start().split_once(' ').unwrap_or((raw.trim(), ""));
        let content = match KINDS.iter().find(|(k, _)| *k == kind) {
            Some((_, style)) => BlockContent {
                text: Some(TextContent { text: text.into(), style: *style, ..Default::default() }),
                ..Default::default()
            },
            None => BlockContent {
                custom: Some(CustomContent { content_type: "file".into(), ..Default::default() }),
                ..Default::default()
            },
        };
        blocks.push(Block { id: format!("b{i}"), content, ..Default::default() });
        path.truncate(depth);
        if let Some(parent) = path.last() {
            blocks[*parent].children_ids.push(format!("b{i}"));
        }
        path.push(i);
    }
    let config = EditorStateConfig::new(schema().clone())
        .doc(to_doc(&blocks))
        .plugins(keys::plugins(Arc::new(|id| id == "b0"), Arc::new(|_| {})));
    let state = EditorState::create(config).unwrap();
    // The caret, taken out of the text.
    let mut at = None;
    state.doc().descendants(&mut |node: &Node, pos, _, _| {
        if let Some(i) = node.text().and_then(|t| t.find('|')) {
            at = Some(pos + node.text().unwrap()[..i].encode_utf16().count());
        }
        true
    });
    let at = at.expect("a caret");
    let mut tr = state.tr();
    tr.delete(at, at + 1).unwrap();
    let selection = TextSelection::create(tr.doc(), at, None);
    tr.set_selection(selection);
    state.apply(tr).unwrap()
}

fn show(state: &EditorState) -> String {
    fn draw(node: &Node, depth: usize, start: usize, caret: usize, out: &mut Vec<String>) {
        let body = node.child(0);
        let kind = match body.ty().name() {
            "sealed" => "sealed",
            "code" => "c",
            _ => {
                let style = body.attrs()["style"].as_u64().unwrap() as u32;
                KINDS.iter().find(|(_, s)| *s == style).unwrap().0
            }
        };
        let mut text = body.text_content();
        if body.is_textblock() && (start + 2..=start + 2 + body.content().size()).contains(&caret) {
            text.insert(caret - start - 2, '|');
        }
        out.push(format!("{}{kind} {text}", "  ".repeat(depth)).trim_end().to_owned());
        let mut at = start + 1 + body.node_size();
        for i in 1..node.child_count() {
            draw(node.child(i), depth + 1, at, caret, out);
            at += node.child(i).node_size();
        }
    }
    let (mut out, mut at) = (Vec::new(), 0);
    for node in state.doc().content().iter() {
        draw(node, 0, at, state.selection().head(), &mut out);
        at += node.node_size();
    }
    state.doc().check().unwrap();
    out.join("\n")
}

fn press(state: &EditorState, key: &str, shift: bool) -> EditorState {
    let mut event = KeyEvent::new(key);
    event.shift = shift;
    let mut sent: Option<Transaction> = None;
    for plugin in state.plugins() {
        if plugin.handle_key_down(state, &event, &mut |tr| sent = Some(tr)) {
            break;
        }
    }
    sent.map_or_else(|| state.clone(), |tr| state.apply(tr).unwrap())
}

#[track_caller]
fn key(before: &str, key: &str, after: &str) {
    let (name, shift) = key.strip_prefix("Shift-").map_or((key, false), |k| (k, true));
    let state = press(&page(before), name, shift);
    assert_eq!(show(&state), after, "{key} on\n{before}");
}

#[test]
fn enter_splits_a_line() {
    key("p one|two", "Enter", "p one\np |two");
    key("p one|", "Enter", "p one\np |");
    key("p |one", "Enter", "p\np |one");
    key("h Ti|tle", "Enter", "h Ti\np |tle");
    key("q a|b", "Enter", "q a\nq |b");
    key("q ab|", "Enter", "q ab\np |");
    key("c a|b", "Enter", "c a\n|b");
}

#[test]
fn enter_continues_a_list_and_leaves_it_from_an_empty_item() {
    key("- one|", "Enter", "- one\n- |");
    key("x a|b", "Enter", "x a\nx |b");
    key("- one\n- |", "Enter", "- one\np |");
    key("- one\n  - |", "Enter", "- one\n- |");
}

#[test]
fn enter_in_a_line_with_children_keeps_them_under_its_end() {
    key("- on|e\n  - kid", "Enter", "- on\n- |e\n  - kid");
}

#[test]
fn enter_in_a_toggle_goes_inside_when_open_and_below_when_closed() {
    key("> open|\n  p kid", "Enter", "> open\n  p |\n  p kid");
    key("p x\n> shut|\n  p kid", "Enter", "p x\n> shut\n  p kid\np |");
    key("> open\n  p |", "Enter", "> open\np |");
}

#[test]
fn a_line_of_dashes_becomes_a_divider() {
    key("p ---|", "Enter", "sealed\np |");
    key("c ---|", "Enter", "c ---\n|");
}

#[test]
fn tab_moves_a_block_with_its_children_in_and_out() {
    key("- a\n- b|c\n  - kid", "Tab", "- a\n  - b|c\n    - kid");
    key("- a\n  - x\n- b|", "Tab", "- a\n  - x\n  - b|");
    key("- a|", "Tab", "- a|");
    key("file\np b|", "Tab", "sealed\np b|");
    key("- a\n  - b|\n  - c", "Shift-Tab", "- a\n  - c\n- b|");
    key("- a|", "Shift-Tab", "- a|");
}

#[test]
fn backspace_at_the_start_makes_a_plain_line_then_joins_the_one_above() {
    key("- a\n- |b", "Backspace", "- a\np |b");
    key("- a\n  - deep\np |b", "Backspace", "- a\n  - deep|b");
    key("p a\np |b\n  p kid", "Backspace", "p a|b\np kid");
    key("p |a", "Backspace", "p |a");
}

#[test]
fn delete_at_the_end_brings_the_next_line_up() {
    key("p a|\n- b\n  - kid", "Delete", "p a|b\n- kid");
    key("- a|\n  - b", "Delete", "- a|b");
}

/// The text the caret is in, and how far into it.
fn caret(state: &EditorState) -> (String, usize) {
    let at = state.doc().resolve(state.selection().head()).unwrap();
    (at.parent().text_content(), at.parent_offset)
}

fn with_caret(state: &EditorState, text: &str, end: bool) -> EditorState {
    let mut at = None;
    state.doc().descendants(&mut |node: &Node, pos, _, _| {
        if node.is_textblock() && node.text_content() == text {
            at = Some(pos + 1 + if end { node.content().size() } else { 0 });
        }
        true
    });
    let mut tr = state.tr();
    let selection = TextSelection::create(tr.doc(), at.expect("the text is there"), None);
    tr.set_selection(selection);
    state.apply(tr).unwrap()
}

#[test]
fn a_table_s_keys_stay_in_the_table() {
    let mut state = page("p before\np |");
    let mut tr = state.tr();
    let at = tr.selection().from();
    assert!(insert::place(&mut tr, at..at, &insert::table(2, 2)));
    state = state.apply(tr).unwrap();
    for (n, text) in ["a", "b", "c", "d"].into_iter().enumerate() {
        if n > 0 {
            state = press(&state, "Tab", false);
        }
        let mut tr = state.tr();
        tr.insert_text(text, None, None);
        state = state.apply(tr).unwrap();
    }
    assert_eq!(caret(&press(&with_caret(&state, "a", true), "Enter", false)).0, "c");
    assert_eq!(caret(&press(&with_caret(&state, "c", true), "Tab", true)).0, "b");
    // The edge of a cell is where deleting ends.
    let edge = press(&with_caret(&state, "b", false), "Backspace", false);
    assert_eq!((caret(&edge), edge.doc() == state.doc()), (("b".into(), 0), true));
    let edge = press(&with_caret(&state, "a", true), "Delete", false);
    assert!(edge.doc() == state.doc());
    // Tab in the last cell makes a row.
    let more = press(&with_caret(&state, "d", true), "Tab", false);
    assert_eq!((caret(&more), more.doc().text_content()), ((String::new(), 0), "beforeabcd".into()));
    assert!(more.doc().content().size() > state.doc().content().size());
}

#[test]
fn lines_of_one_column_never_join_those_of_another() {
    let state = page("p left|\np right\np after");
    let mut tr = state.tr();
    assert!(carry(&mut tr, &[8], 0, Side::Right));
    let state = state.apply(tr).unwrap();
    assert_eq!(state.doc().child(0).ty().name(), "row");
    for (text, end, key) in [("right", false, "Backspace"), ("left", true, "Delete"), ("after", false, "Backspace")] {
        let pressed = press(&with_caret(&state, text, end), key, false);
        assert_eq!(pressed.doc().child(0), state.doc().child(0), "{key} in {text}");
        assert!(pressed.doc().text_content().contains("leftright"));
    }
}
