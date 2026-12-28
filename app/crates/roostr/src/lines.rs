//! Working on whole lines: a box dragged beside the text picks them, on a phone holding one
//! does, and a bar there acts on what is picked.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use nsh_base::rich_editor::state::TextSelection;
use nsh_base::rich_editor::view::EditorSession;
use nsh_base::theme;
use nsh_core::prelude::*;
use nsh_core::{TouchEvent, TouchPhase};
use roostr_page::insert::{self, Change};
use roostr_page::{clip, picks, to_doc};

use crate::motion::button;
use crate::editor::{Paper, is_open};
use crate::handle::{Menu, Side, revisions};
use crate::links::block_at;
use crate::live::computed;
use crate::shell::touch;
use crate::uploads;

/// How wide the strips beside the text are. The left one ends where the handle begins.
const LEFT: f32 = 20.0;
const RIGHT: f32 = 44.0;
/// A finger held still this long on a line picks it.
const HOLD: Duration = Duration::from_millis(450);
/// How far a held finger may slip.
const SLIP: f32 = 8.0;

// ── The clipboard ───────────────────────────────────────────────────

/// Puts what is selected on the clipboard, or `blocks` when nothing is; `cut` takes it away.
pub(crate) fn copy(session: &EditorSession, blocks: &[usize], cut: bool) {
    let state = session.state();
    if state.selection().empty() {
        let _ = session.dispatch(picks::pick(&state, blocks));
    }
    let Some((text, html)) = clip::copied(&session.state()) else { return };
    let mut item = ClipboardItem::default();
    item.text = text;
    item.html = Some(html);
    let _ = set_clipboard_item(item);
    if cut {
        crate::editor::change(session, |tr| {
            tr.delete_selection();
            true
        });
    } else if state.selection().empty() {
        // They were picked only to be copied.
        let mut tr = session.state().tr();
        let caret = TextSelection::create(tr.doc(), state.selection().head(), None);
        tr.set_selection(caret);
        let _ = session.dispatch(tr);
    }
}

/// Pastes what the clipboard has: files, a picture, a piece of a page, or text.
pub(crate) fn paste(paper: &Paper) {
    let paper = paper.clone();
    // The menu that asked for it is gone by the time the clipboard answers.
    let put = async move {
        let text = clipboard_text().await;
        // Copied from a page: the blocks themselves.
        if let Some(html) = clip::html_for(&text) {
            if is_open(&paper.session) {
                paper.session.paste_html(&html);
            }
            return;
        }
        let mut files = Vec::new();
        uploads::read_uris(&clipboard_files().await, &mut files, paper.trouble);
        if files.is_empty() && text.is_empty() {
            files.extend(crate::files::copied().await.map(|f| (f.name, f.mime, f.bytes)));
        }
        if !is_open(&paper.session) {
            return;
        }
        match files.is_empty() {
            true => drop(paper.session.paste_text(&text)),
            false => uploads::add_here(&paper, files),
        }
    };
    Owner::detached().run(|| spawn(put));
}

// ── The mouse ───────────────────────────────────────────────────────

/// The strips beside and under the text: dragging from one picks the blocks it passes, pressing
/// one puts the caret in the nearest line.
///
/// `end` is where the page's last block ends: nothing until that is known, as what lies under the
/// text would lie over it.
pub(crate) fn margins(paper: Paper, end: Signal<Option<f32>>) -> impl IntoElement {
    let revision = revisions(&paper.session, || {});
    let of = paper.session.clone();
    effect(move || {
        revision.get();
        measure(&of, end);
    });
    let strip = move |paper: &Paper| {
        let (band, press) = (paper.clone(), paper.clone());
        let start = Rc::new(RefCell::new(None::<(Point<Points>, Vec<usize>)>));
        let (from, over) = (start.clone(), start);
        view()
            .absolute()
            .claim_touches(TouchClaim::on_start())
            .keep_touches(true)
            .on_responder_move(move |e: &ResponderEvent| {
                let mut start = from.borrow_mut();
                let (origin, before) = start.get_or_insert_with(|| {
                    let adds = e.modifiers.cmd || e.modifiers.ctrl || e.modifiers.shift;
                    let before = if adds { picks::picked(&band.session.state()) } else { Vec::new() };
                    (e.gesture.origin, before)
                });
                let blocks = passed(&band.session, *origin, e.page);
                let state = band.session.state();
                let all: Vec<usize> = before.iter().copied().chain(blocks).collect();
                if picks::picked(&state) != all {
                    let _ = band.session.dispatch(picks::pick(&state, &all));
                }
            })
            .on_responder_release(move |e: &ResponderEvent| {
                if over.borrow_mut().take().is_none() {
                    beside(&press, e.page);
                }
                press.session.focus();
            })
    };
    when(move || !touch(), move || {
        view()
            .absolute()
            .inset(px(0.0))
            .pointer_events(PointerEvents::BoxNone)
            .child(strip(&paper).left(px(0.0)).top(px(0.0)).bottom(px(0.0)).w(px(LEFT)).label("Left margin"))
            .child(strip(&paper).right(px(0.0)).top(px(0.0)).bottom(px(0.0)).w(px(RIGHT)))
            .child(when(move || end.with(Option::is_some), {
                let paper = paper.clone();
                move || {
                    strip(&paper)
                        .left(px(LEFT))
                        .right(px(RIGHT))
                        .top(move || px(end.get().unwrap_or_default() + 2.0))
                        .bottom(px(0.0))
                        .label("Under the page")
                }
            }))
    })
}

/// Reads again where the page's last block ends. Blocks also move without an edit: the head over
/// them grows, a picture comes in.
pub(crate) fn measure(session: &EditorSession, end: Signal<Option<f32>>) {
    let state = session.state();
    let doc = state.doc();
    let last = doc.content().size() - doc.child(doc.child_count() - 1).node_size();
    let now = session.node_rect(last).map(|b| b.origin.y.0 + b.size.height.0);
    if end.get_untracked() != now {
        end.set(now);
    }
}

/// The blocks in the box between two points of the page.
fn passed(session: &EditorSession, a: Point<Points>, b: Point<Points>) -> Vec<usize> {
    let (left, right) = (a.x.0.min(b.x.0), a.x.0.max(b.x.0));
    let (top, bottom) = (a.y.0.min(b.y.0), a.y.0.max(b.y.0));
    let state = session.state();
    let over = |at: &usize| {
        // What a block itself is, without the blocks under it.
        let Some(r) = session.page_node_rect(at + 1) else { return false };
        let (x, y) = (r.origin.x.0, r.origin.y.0);
        r.size.height.0 > 0.0 && x < right && x + r.size.width.0 > left && y < bottom && y + r.size.height.0 > top
    };
    picks::all(state.doc()).into_iter().filter(over).collect()
}

/// The caret goes to the end of the line beside `page`; under the last line it goes to a new
/// one, unless the last is empty.
fn beside(paper: &Paper, page: Point<Points>) {
    let session = &paper.session;
    let state = session.state();
    let doc = state.doc();
    let last = doc.content().size() - doc.child(doc.child_count() - 1).node_size();
    let under = session.page_node_rect(last).is_some_and(|b| page.y.0 > b.origin.y.0 + b.size.height.0);
    let lines = picks::all(doc);
    let end_of = |at: usize| {
        let line = doc.node_at(at + 1).filter(|n| n.is_textblock())?;
        Some(at + 2 + line.content().size())
    };
    if under {
        let empty = doc.node_at(last).is_some_and(|b| b.node_size() == 4 && b.child(0).ty().name() == "line");
        paper.change(|tr| {
            let at = if empty { last } else { tr.doc().content().size() };
            if !empty && tr.insert(at, to_doc(&[]).child(0).clone().into()).is_err() {
                return false;
            }
            let caret = TextSelection::create(tr.doc(), at + 2, None);
            tr.set_selection(caret);
            true
        });
        return;
    }
    let away = |at: &usize| {
        let r = session.page_node_rect(at + 1)?;
        let (top, bottom) = (r.origin.y.0, r.origin.y.0 + r.size.height.0);
        let y = page.y.0;
        Some((if y < top { top - y } else { (y - bottom).max(0.0) }, end_of(*at)?))
    };
    let near = lines.iter().filter_map(away).min_by(|a, b| a.0.total_cmp(&b.0));
    if let Some((_, end)) = near {
        let mut tr = state.tr();
        let caret = TextSelection::create(tr.doc(), end, None);
        tr.set_selection(caret);
        let _ = session.dispatch(tr);
    }
}

// ── A phone ─────────────────────────────────────────────────────────

/// On a phone, holding a line picks it, unless it is the one written in: holding that is the
/// system's own, for its words.
pub(crate) fn held(page: View, paper: Paper) -> View {
    let down = Rc::new(Cell::new(None::<(Point<Points>, u64)>));
    let count = Rc::new(Cell::new(0u64));
    let owner = Owner::current();
    page.on_touch(move |e: &TouchEvent| {
        if !untracked(touch) || !paper.session.is_editable() {
            return;
        }
        let at = e.points.first().map(|p| p.page);
        match (e.phase, at) {
            (TouchPhase::Start, Some(at)) if e.points.len() == 1 => {
                let n = count.get() + 1;
                count.set(n);
                down.set(Some((at, n)));
                let session = paper.session.clone();
                let state = session.state();
                let block = session.pos_at_page_coords(at).and_then(|pos| block_at(&state, pos));
                let writing = session.is_focused().then(|| block_at(&state, state.selection().from())).flatten();
                let Some(block) = block.filter(|b| Some(*b) != writing && picks::picked(&state).is_empty()) else { return };
                let (down, paper) = (down.clone(), paper.clone());
                owner.run(|| {
                    spawn(async move {
                        timer(HOLD).await;
                        if down.get().is_some_and(|d| d.1 == n) {
                            let held = paper.pressed.held.clone();
                            held.store(true, Ordering::Relaxed);
                            hold(session, block, down, n).await;
                            held.store(false, Ordering::Relaxed);
                        }
                    })
                });
            }
            (TouchPhase::Move, Some(at)) => {
                let slipped = |from: Point<Points>| (at.x.0 - from.x.0).hypot(at.y.0 - from.y.0) > SLIP;
                if down.get().is_some_and(|d| slipped(d.0)) {
                    down.set(None);
                }
            }
            (TouchPhase::End | TouchPhase::Cancel, _) => down.set(None),
            _ => {}
        }
    })
}

/// Picks the held line. The editor selects the word under the finger itself, and opens the
/// system's menu for it when the finger lifts: the line is picked again after that.
async fn hold(session: EditorSession, block: usize, down: Rc<Cell<Option<(Point<Points>, u64)>>>, n: u64) {
    haptic(Haptic::Selection);
    let pick = |session: &EditorSession| {
        let state = session.state();
        if picks::picked(&state) != [block] {
            let _ = session.dispatch(picks::pick(&state, &[block]));
        }
    };
    pick(&session);
    while down.get().is_some_and(|d| d.1 == n) {
        timer(Duration::from_millis(30)).await;
        pick(&session);
    }
    timer(Duration::from_millis(30)).await;
    let _ = session.dispatch(picks::pick(&session.state(), &[]));
    timer(Duration::from_millis(30)).await;
    pick(&session);
}

/// On a touch screen, what can be done with the picked lines.
pub(crate) fn bar(paper: Paper, side: Side) -> impl IntoElement {
    let revision = revisions(&paper.session, || {});
    let of = paper.session.clone();
    let count = computed(move || {
        revision.get();
        picks::picked(&of.state()).len()
    });
    // The keyboard makes room for the bar.
    let of = paper.session.clone();
    effect(move || {
        if touch() && count.get() > 0 {
            let of = of.clone();
            spawn(async move { of.blur() });
        }
    });
    when(move || touch() && count.get() > 0, move || {
        let paper = paper.clone();
        let does = |name: &'static str, does: Rc<dyn Fn(&Paper)>| {
            let paper = paper.clone();
            button()
                .px(px(11.0))
                .py(px(9.0))
                .rounded(px(8.0))
                .hover(|s| s.bg(|| theme().accent))
                .on_press(move || does(&paper))
                .child(text(name).text_size(px(14.0)).font_weight(FontWeight::MEDIUM))
        };
        let change = |what: Change| -> Rc<dyn Fn(&Paper)> {
            Rc::new(move |paper: &Paper| {
                let blocks = picks::picked(&paper.session.state());
                paper.change(|tr| insert::change(tr, &blocks, what));
            })
        };
        let all = |paper: &Paper| {
            let state = paper.session.state();
            let _ = paper.session.dispatch(picks::pick(&state, &picks::all(state.doc())));
        };
        // What a block's menu has, for all of them.
        let more = move |paper: &Paper| {
            let blocks = picks::picked(&paper.session.state());
            let place = blocks.first().and_then(|at| paper.session.page_node_rect(*at)).unwrap_or_default();
            side.menu.set(Some(Menu { blocks, place, pos: None }));
        };
        let done = |paper: &Paper| {
            let _ = paper.session.dispatch(picks::pick(&paper.session.state(), &[]));
        };
        view()
            .absolute()
            .left(px(0.0))
            .right(px(0.0))
            .bottom(px(0.0))
            .pb_safe_area()
            .bg(|| theme().background)
            .border_t_1()
            .border_color(|| theme().border)
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .px(px(8.0))
                    .py(px(4.0))
                    .child(
                        text(move || SharedString::from(count.get().to_string()))
                            .text_size(px(13.0))
                            .px(px(6.0))
                            .text_color(|| theme().muted_foreground),
                    )
                    .child(
                        scroll().horizontal().flex_1().child(
                            view()
                                .flex_row()
                                .child(does("Copy", Rc::new(|p| copy(&p.session, &[], false))))
                                .child(does("Cut", Rc::new(|p| copy(&p.session, &[], true))))
                                .child(does("Paste", Rc::new(paste)))
                                .child(does("Duplicate", change(Change::Duplicate)))
                                .child(does("Delete", change(Change::Delete)))
                                .child(does("More", Rc::new(more)))
                                .child(does("Select all", Rc::new(all))),
                        ),
                    )
                    .child(does("Done", Rc::new(done))),
            )
    })
}
