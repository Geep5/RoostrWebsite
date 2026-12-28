//! The menu of a block, or of all the picked ones: what they are, how they look, and what can be
//! done with them. Typing finds an action by its name.

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::TextSelection;
use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_core::create::creatable_types;
use roostr_core::nav::{Route, navigate};
use roostr_page::insert::{self, Change};
use roostr_page::picks;
use roostr_page::table::{Grid, around};

use crate::motion::button;
use crate::blocks::{Meta, meta_of};
use crate::chat::panel;
use crate::editor::Paper;
use crate::handle::{Menu, Side, with_picked};
use crate::links::block_at;
use crate::live::{act, computed, read};
use crate::notes::{learn, misspelled, suggestions};
use crate::props::{menu_row, plain};
use crate::shell::{touch, words};
use crate::slash::{ENTRIES, What};
use crate::{grid, into, lines, pictures};

/// Name, text color, background.
const COLORS: [(&str, &str, &str); 10] = [
    ("Default", "", ""),
    ("Grey", "#8b909b", "#3d3f45"),
    ("Yellow", "#ecd91b", "#4c4523"),
    ("Orange", "#ffb522", "#4f3d20"),
    ("Red", "#f55522", "#4e2c21"),
    ("Pink", "#e51ca0", "#4a2242"),
    ("Purple", "#ab50cc", "#3e2a4a"),
    ("Blue", "#628df2", "#26304c"),
    ("Teal", "#0fc8ba", "#1a4341"),
    ("Lime", "#5dd400", "#2f4218"),
];
const ALIGNS: [(&str, u32); 3] = [("Left", 0), ("Center", 1), ("Right", 2)];

/// An unknown word that was pressed: where it is, and it.
type Word = (usize, usize, String);

#[derive(Clone, PartialEq)]
enum Act {
    Change(Change),
    Object(String),
    Fix(usize, usize, String),
    Learn(String),
    Open(String),
    CopyPicture(Meta),
    Download(Meta),
    Grid(usize, Grid),
    Copy,
    Cut,
    Paste,
}

/// One action. Those with a group are listed in it, the others by themselves.
#[derive(Clone, PartialEq)]
struct Row {
    group: &'static str,
    name: String,
    act: Act,
    /// It is before the groups: what was right-clicked is asked for most.
    first: bool,
    /// It is what the block is now.
    on: bool,
    color: Option<&'static str>,
}

/// Opens the menu for what was right-clicked.
pub(crate) fn at_pointer(paper: &Paper, side: Side, page: Point<Points>) {
    let Some(pos) = paper.session.pos_at_page_coords(page) else { return };
    let Some(at) = block_at(&paper.session.state(), pos) else { return };
    side.menu.set(Some(Menu {
        blocks: with_picked(&paper.session, at),
        place: Bounds::new(page, Size::new(px(1.0), px(1.0))),
        pos: Some(pos),
    }));
}

/// Everything that can be done with the blocks of `menu`.
fn rows(paper: &Paper, menu: &Menu) -> Vec<Row> {
    let state = paper.session.state();
    let doc = state.doc();
    let Some(block) = menu.blocks.first().and_then(|at| doc.node_at(*at)) else { return Vec::new() };
    let body = block.child(0);
    let nodes = || menu.blocks.iter().filter_map(|at| doc.node_at(*at));
    let text = nodes().any(|b| b.child(0).is_textblock());
    let one = menu.blocks.len() == 1;
    let attr = |node: &Node, name: &str| node.attrs().get(name).cloned().unwrap_or_default();
    let word = |node: &Node, name: &str| attr(node, name).as_str().unwrap_or("").to_owned();
    let mut rows = Vec::new();
    let mut add = |group: &'static str, name: String, act: Act, on: bool, color: Option<&'static str>| {
        let first = group.is_empty() && !matches!(act, Act::Change(_) | Act::Copy | Act::Cut | Act::Paste);
        rows.push(Row { group, name, act, first, on, color });
    };
    let missed: Option<Word> = menu.pos.and_then(|pos| misspelled(&state, pos));
    if let Some((from, to, word)) = missed {
        for fixed in suggestions(&word) {
            add("", fixed.clone(), Act::Fix(from, to, fixed), false, None);
        }
        add("", format!("Add “{word}” to dictionary"), Act::Learn(word), false, None);
    }
    let meta = meta_of(body);
    let kind = attr(body, "blocks").pointer("/0/content/custom/contentType").and_then(|v| v.as_str()).unwrap_or("").to_owned();
    if one && kind == "link" {
        let look = meta.get("style").map_or("text", String::as_str);
        for (name, to) in [("Text", "text"), ("Card", "card")] {
            add("Show as", name.into(), Act::Change(Change::Look(to)), look == to, None);
        }
    }
    if one && kind == "file" && !meta.contains_key("uploading") {
        if let Some(id) = meta.get("fileId").filter(|id| !id.is_empty()) {
            add("", "Open file".into(), Act::Open(id.clone()), false, None);
        }
        if meta.get("mime").is_some_and(|m| m.starts_with("image/")) {
            add("", "Copy image".into(), Act::CopyPicture(meta.clone()), false, None);
        }
        add("", "Download".into(), Act::Download(meta.clone()), false, None);
    }
    let cell = menu.pos.or_else(|| Some(state.selection().head())).and_then(|pos| around(doc, pos));
    if let Some((at, row, column)) = cell.filter(|(at, ..)| one && menu.blocks[0] + 1 == *at) {
        for (name, what) in grid::changes(doc, at, Some(row), Some(column)) {
            add("Table", name.into(), Act::Grid(at, what), false, None);
        }
    }
    if text {
        let now = if body.ty().name() == "code" { 5 } else { attr(body, "style").as_u64().unwrap_or(0) as u32 };
        for (_, name, _, what) in ENTRIES {
            if let What::Line(kind) = what {
                add("Turn into", name.into(), Act::Change(Change::Line(kind)), body.is_textblock() && now == kind, None);
            }
        }
    }
    let side = attr(&block, "align").as_u64().unwrap_or(0) as u32;
    for (name, to) in ALIGNS {
        add("Align", name.into(), Act::Change(Change::Align(to)), side == to, None);
    }
    if text {
        let ink = word(body, "color");
        for (name, to, _) in COLORS {
            add("Color", name.into(), Act::Change(Change::Ink(to)), ink == to, Some(to));
        }
    }
    let back = word(&block, "background");
    for (name, _, to) in COLORS {
        add("Background", name.into(), Act::Change(Change::Background(to)), back == to, Some(to));
    }
    if one {
        for kind in read(creatable_types) {
            add("Turn into object", kind.name, Act::Object(kind.key), false, None);
        }
    }
    if text {
        let struck = insert::all_struck(nodes());
        add("", "Strikethrough".into(), Act::Change(Change::Strike), struck, None);
    }
    add("", "Clear style".into(), Act::Change(Change::Clear), false, None);
    add("", "Copy".into(), Act::Copy, false, None);
    add("", "Cut".into(), Act::Cut, false, None);
    add("", "Paste".into(), Act::Paste, false, None);
    add("", "Duplicate".into(), Act::Change(Change::Duplicate), false, None);
    add("", "Delete".into(), Act::Change(Change::Delete), false, None);
    rows
}

fn run(paper: &Paper, menu: &Menu, act: Act) {
    match act {
        Act::Change(what) => drop(paper.change(|tr| insert::change(tr, &menu.blocks, what))),
        Act::Object(kind) => into::block(paper, menu.blocks[0], kind),
        Act::Fix(from, to, word) => drop(paper.change(|tr| insert::reword(tr, from, to, &word))),
        Act::Learn(word) => learn(&word),
        Act::Open(id) => self::act(|s| navigate(Route::Object(id), s)),
        Act::CopyPicture(meta) => pictures::copy_picture(&meta, paper.trouble),
        Act::Download(meta) => pictures::download(&meta, paper.trouble),
        Act::Grid(at, what) => drop(paper.change(|tr| roostr_page::table::grid(tr, at, what))),
        Act::Copy => lines::copy(&paper.session, &menu.blocks, false),
        Act::Cut => lines::copy(&paper.session, &menu.blocks, true),
        Act::Paste => {
            // Where it was right-clicked, else under the blocks.
            let state = paper.session.state();
            let mut tr = match menu.pos {
                Some(_) if !state.selection().empty() => return lines::paste(paper),
                Some(_) => state.tr(),
                None => picks::pick(&state, &menu.blocks),
            };
            if let Some(pos) = menu.pos {
                let caret = TextSelection::create(tr.doc(), pos, None);
                tr.set_selection(caret);
            }
            let _ = paper.session.dispatch(tr);
            lines::paste(paper);
        }
    }
}

fn dot(color: &'static str) -> impl IntoElement {
    let ink = move || match u32::from_str_radix(color.trim_start_matches('#'), 16) {
        Ok(color) => AdaptiveColor::from(rgb(color)),
        Err(_) => theme().muted,
    };
    view().size(px(12.0)).rounded(px(6.0)).bg(ink)
}

/// The open menu.
pub(crate) fn menu(paper: Paper, side: Side) -> impl IntoElement {
    dynamic(move || {
        let menu = side.menu.get()?;
        let paper = paper.clone();
        Some(untracked(|| open(paper, menu, side)))
    })
}

fn open(paper: Paper, menu: Menu, side: Side) -> impl IntoElement {
    let close = move || side.menu.set(None);
    let all = rows(&paper, &menu);
    let query = signal(String::new());
    let group = signal("");
    // The page changed under it: what it was opened for may be elsewhere.
    let revision = crate::handle::revisions(&paper.session, || {});
    let (of, was) = (paper.session.clone(), paper.session.state().doc().clone());
    effect(move || {
        revision.get();
        if !of.state().doc().ptr_eq(&was) {
            spawn(async move { side.menu.set(None) });
        }
    });
    let many = menu.blocks.len();
    let place = menu.place;
    let found = computed(move || {
        let q = query.with(|q| q.trim().to_lowercase());
        let here = group.get();
        let has = |r: &&Row| {
            if q.is_empty() { r.group == here } else { r.name.to_lowercase().contains(&q) || r.group.to_lowercase().contains(&q) }
        };
        all.iter().filter(has).cloned().collect::<Vec<Row>>()
    });
    let part = move |first: bool| found.with(|f| f.iter().filter(|r| r.first == first).cloned().collect::<Vec<Row>>());
    let (names, first) = (all_groups(&paper, &menu), (paper.clone(), menu.clone()));
    let take = move |row: Row| {
        close();
        run(&first.0, &first.1, row.act);
        // Lines still picked on a touch screen have their bar where the keyboard would come.
        if !untracked(touch) || picks::picked(&first.0.session.state()).is_empty() {
            first.0.session.focus();
        }
    };
    let (enter, early) = (take.clone(), take.clone());
    let groups = move || {
        let plain_page = query.with(|q| q.trim().is_empty()) && group.get().is_empty();
        if plain_page { names.clone() } else { Vec::new() }
    };
    overlay()
        .anchor_bounds(move || place)
        .placement(Placement::Bottom)
        .align(Align::Start)
        .offset(px(4.0))
        .on_press_outside(move |_: &Point<Points>| close())
        .on_cancel(close)
        .child(
            panel()
                .w(px(240.0))
                .label("Block menu")
                .child((many > 1).then(|| {
                    text(format!("{many} blocks")).text_size(|| words(12.0)).px(px(8.0)).py(px(4.0)).text_color(|| theme().primary)
                }))
                .child(
                    input()
                        .value(move || query.get())
                        .on_change(move |q: &str| query.set(q.to_owned()))
                        .on_submit(move |_: &str| {
                            if let Some(row) = found.with_untracked(|r| r.first().cloned()).filter(|_| !query.get_untracked().trim().is_empty()) {
                                enter(row);
                            }
                        })
                        .auto_focus(!untracked(touch))
                        .placeholder("Find an action…")
                        .label("Find an action")
                        .text_size(|| words(13.0))
                        .text_color(|| theme().foreground)
                        .px(px(8.0))
                        .h(px(28.0)),
                )
                .child(
                    scroll().keyboard_taps(KeyboardTaps::Handled).max_h(px(440.0)).child(
                        view()
                            .child(when(move || !group.get().is_empty() && query.with(|q| q.trim().is_empty()), move || {
                                menu_row(move || group.set("")).child(plain(move || SharedString::from(format!("‹ {}", group.get()))))
                            }))
                            .child(each(move || part(true), |r| r.name.clone(), move |row, _| entry(row.get_untracked(), query, early.clone())))
                            .child(each(groups, |g| g.0, move |g, _| {
                                let (name, now) = g.get_untracked();
                                menu_row(move || group.set(name)).justify_between().child(plain(name)).child(
                                    text(format!("{now} ›")).text_size(|| words(12.0)).text_color(|| theme().muted_foreground),
                                )
                            }))
                            .child(each(
                                move || part(false),
                                |r| (r.group, r.name.clone()),
                                move |row, _| entry(row.get_untracked(), query, take.clone()),
                            ))
                            .child(when(move || found.with(Vec::is_empty), || {
                                text("Nothing like that here.")
                                    .text_size(|| words(13.0))
                                    .px(px(8.0))
                                    .py(px(6.0))
                                    .text_color(|| theme().muted_foreground)
                            })),
                    ),
                ),
        )
}

/// The groups that have something for these blocks, each with what it is now.
fn all_groups(paper: &Paper, menu: &Menu) -> Vec<(&'static str, String)> {
    let mut groups: Vec<(&'static str, String)> = Vec::new();
    for row in rows(paper, menu).into_iter().filter(|r| !r.group.is_empty()) {
        if groups.last().is_none_or(|g| g.0 != row.group) {
            groups.push((row.group, String::new()));
        }
        if row.on && let Some(last) = groups.last_mut() {
            last.1 = row.name;
        }
    }
    groups
}

fn entry(row: Row, query: Signal<String>, take: impl Fn(Row) + 'static) -> impl IntoElement {
    let (name, group, on, color) = (row.name.clone(), row.group, row.on, row.color);
    let danger = row.act == Act::Change(Change::Delete);
    button()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .h(crate::props::pick_line)
        .px(px(8.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .accessibility_label(name.clone())
        .on_press(move || take(row.clone()))
        .child(color.map(dot))
        .child(
            text(name)
                .number_of_lines(1)
                .flex_1()
                .text_size(|| words(13.0))
                .text_color(move || if danger { theme().destructive } else { theme().popover_foreground }),
        )
        .child(when(move || !group.is_empty() && query.with(|q| !q.trim().is_empty()), move || {
            text(group).text_size(|| words(11.0)).text_color(|| theme().muted_foreground)
        }))
        .child(on.then(|| plain("✓")))
}
