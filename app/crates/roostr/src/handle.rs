//! What works on text already written: the handle at a block's side (drag it to move the block,
//! press it for its menu) and the bar over selected words.

use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use nsh_base::rich_editor::commands::toggle_mark;
use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::TextSelection;
use nsh_base::rich_editor::view::{EditorSession, RichEditor, RichEditorApi, SessionEventKind};
use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_core::types::style;
use roostr_page::columns::{self, carry, copy};
use roostr_page::insert::{self, Paste};
use roostr_page::{picks, schema};

use crate::motion::button;
use crate::blocks::linked;
use crate::chat::panel;
use crate::editor::{Paper, change};
use crate::into;
use crate::links::block_at;
use crate::live::computed;
use crate::shell::{margin, touch};

const WIDTH: f32 = 22.0;

/// Where a page's block handle is, shared by the page (which knows the mouse) and the handle.
#[derive(Clone, Copy)]
pub(crate) struct Side {
    /// The start of the block it is beside.
    at: Signal<Option<usize>>,
    /// The menu that is open: the blocks it is for, and where it is.
    pub menu: Signal<Option<Menu>>,
    /// What is carried, and where it would go.
    carried: Signal<Option<Carried>>,
}

/// An open block menu.
#[derive(Clone, PartialEq)]
pub(crate) struct Menu {
    pub blocks: Vec<usize>,
    pub place: Bounds<Points>,
    /// Where in the text it was asked for, when it was there.
    pub pos: Option<usize>,
}

#[derive(Clone, PartialEq)]
struct Carried {
    blocks: Vec<usize>,
    /// The pointer, on the page.
    pointer: Point<Points>,
    /// They stay where they are, and copies of them go.
    copies: bool,
    target: Option<Target>,
}

/// Where something let go now would go: at a side of the block starting at `at`.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct Target {
    pub at: usize,
    pub side: columns::Side,
    /// The object linked there, when what is carried would go into that.
    into: Option<String>,
    /// The line that shows it, in the content.
    line: Bounds<Points>,
}

impl Side {
    pub(crate) fn new() -> Side {
        Side { at: signal(None), menu: signal(None), carried: signal(None) }
    }

    /// The mouse moved over the page.
    pub(crate) fn follow(&self, session: &EditorSession, mouse: &MouseEvent) {
        let held = self.menu.with_untracked(Option::is_some) || self.carried.with_untracked(Option::is_some);
        if !held && mouse.pressed_button.is_none() {
            let at = session.pos_at_page_coords(mouse.page_position).and_then(|pos| block_at(&session.state(), pos));
            if self.at.get_untracked() != at {
                self.at.set(at);
            }
        }
    }
}

/// The blocks something done to the one at `at` is done to: all the picked ones when it is one.
pub(crate) fn with_picked(session: &EditorSession, at: usize) -> Vec<usize> {
    let picked = picks::picked(&session.state());
    if picked.contains(&at) { picked } else { vec![at] }
}

/// Whether a block can have others put in it by carrying them over its middle.
fn takes_inside(body: &Node) -> bool {
    let kind = body.attrs().get("style").and_then(|v| v.as_u64()).unwrap_or(0) as u32;
    let kinds = [
        style::PARAGRAPH,
        style::BULLET,
        style::NUMBERED,
        style::CHECKBOX,
        style::TOGGLE,
        style::CALLOUT,
        style::QUOTE,
    ];
    body.ty().name() == "line" && kinds.contains(&kind)
}

/// From the page's points to the content's.
pub(crate) fn shift(session: &EditorSession) -> Option<Point<Points>> {
    picks::all(session.state().doc()).iter().find_map(|at| {
        let (inside, outside) = (session.node_rect(*at)?, session.page_node_rect(*at)?);
        Some(inside.origin - outside.origin)
    })
}

/// Where what is carried over `page` goes, `moving` being what is carried. Beside a block it
/// makes a column, over the middle of a line it goes under it.
pub(crate) fn target(paper: &Paper, page: Point<Points>, moving: &[usize]) -> Option<Target> {
    let session = &paper.session;
    let state = session.state();
    let doc = state.doc();
    let known = picks::all(doc);
    let p = page + shift(session)?;
    let (x, y) = (p.x.0, p.y.0);
    let within = |at: &usize| {
        moving.iter().any(|m| doc.node_at(*m).is_some_and(|n| (*m..m + n.node_size()).contains(at)))
    };
    let line = |x: f32, y: f32, w: f32, h: f32| Bounds::new(Point::new(px(x), px(y)), Size::new(px(w), px(h)));
    // Under the whole page: after its last block, whatever is in that.
    let last = doc.content().size() - doc.child(doc.child_count() - 1).node_size();
    if let Some(b) = session.node_rect(last).filter(|b| y > b.bottom().0 + 4.0 && !within(&last)) {
        let line = line(b.origin.x.0, b.bottom().0 + 1.0, b.size.width.0, 2.0);
        return Some(Target { at: last, side: columns::Side::Below, into: None, line });
    }
    // The nearest block: by height first, then across, the innermost last.
    let mut best: Option<(f32, f32, usize, Bounds<Points>)> = None;
    for at in known.iter().filter(|at| !within(at)) {
        let Some(b) = session.node_rect(at + 1).filter(|b| b.size.height.0 > 0.0) else { continue };
        let off = |v: f32, from: f32, size: f32| if v < from { from - v } else { (v - from - size).max(0.0) };
        let far = (off(y, b.origin.y.0 - 1.0, b.size.height.0 + 2.0), off(x, b.origin.x.0, b.size.width.0));
        if best.as_ref().is_none_or(|(down, across, ..)| far <= (*down, *across)) {
            best = Some((far.0, far.1, *at, b));
        }
    }
    let (_, _, at, b) = best?;
    let block = doc.node_at(at)?;
    let (left, top, wide, tall) = (b.origin.x.0, b.origin.y.0, b.size.width.0, b.size.height.0);
    let level = (top..top + tall).contains(&y);
    let under = block.child_count() > 1 && !is_shut(paper, &block);
    let down = (y - top) / tall;
    let (far_left, far_right) = (x < left - 30.0, x > left + wide - (wide * 0.15).min(60.0));
    if level && !far_left && !far_right && (0.3..0.7).contains(&down)
        && let Some(into) = linked(block.child(0)).filter(|id| into::takes_lines(paper, id))
    {
        let side = if down < 0.5 { columns::Side::Above } else { columns::Side::Below };
        return Some(Target { at, side, into: Some(into), line: b });
    }
    let side = if level && far_right {
        columns::Side::Right
    } else if level && far_left {
        columns::Side::Left
    } else if takes_inside(block.child(0)) && (0.3..0.7).contains(&down) {
        columns::Side::Inside
    } else if down < 0.5 {
        columns::Side::Above
    } else if under {
        columns::Side::Inside
    } else {
        columns::Side::Below
    };
    let line = match side {
        columns::Side::Above => line(left, top - 2.0, wide, 2.0),
        columns::Side::Below => line(left, top + tall + 1.0, wide, 2.0),
        columns::Side::Inside => line(left + 24.0, top + tall + 1.0, wide - 24.0, 2.0),
        columns::Side::Left => line(left - 10.0, top, 2.0, tall),
        columns::Side::Right => line(left + wide + 8.0, top, 2.0, tall),
    };
    Some(Target { at, side, into: None, line })
}

fn is_shut(paper: &Paper, block: &Node) -> bool {
    let kind = block.child(0).attrs().get("style").and_then(|v| v.as_u64());
    kind == Some(style::TOGGLE as u64) && !paper.toggles.is_open(id_of(block))
}

fn id_of(block: &Node) -> &str {
    block.attrs().get("id").and_then(|v| v.as_str()).unwrap_or("")
}

/// Counts what happens to the document and its selection.
pub(crate) fn revisions(session: &EditorSession, then: impl Fn() + 'static) -> Signal<u32> {
    let revision = signal(0u32);
    let (tell, mut heard) = unbounded::<()>();
    let listening = [SessionEventKind::Transaction, SessionEventKind::SelectionUpdate].map(|kind| {
        let tell = tell.clone();
        session.on(
            kind,
            Arc::new(move |_| {
                let _ = tell.unbounded_send(());
            }),
        )
    });
    let ended = session.clone();
    cleanup(move || listening.into_iter().for_each(|l| ended.off(l)));
    spawn(async move {
        while heard.next().await.is_some() {
            while heard.try_recv().is_ok() {}
            then();
            // At once, and again when the change is laid out: places are read here.
            revision.set(revision.get_untracked().wrapping_add(1));
            timer(Duration::from_millis(20)).await;
            revision.set(revision.get_untracked().wrapping_add(1));
        }
    });
    revision
}

/// How near the window's edge a drag scrolls the page, and how far it does at a time.
const EDGE: f32 = 48.0;
const STEP: f32 = 12.0;

/// Scrolls the page on under a drag whose pointer, `y`, is near the window's edge; `then` hears of
/// each step.
pub(crate) fn glide(scroller: ComponentRef<RichEditor>, y: impl Fn() -> Option<f32> + 'static, then: impl Fn() + 'static) {
    let near = computed(move || {
        let (y, tall) = (y()?, window().height.0);
        if y < EDGE { Some(-STEP) } else if y > tall - EDGE { Some(STEP) } else { None }
    });
    let (owner, then) = (Owner::current(), Rc::new(then));
    effect(move || {
        let Some(step) = near.get() else { return };
        let then = then.clone();
        owner.run(|| {
            spawn(async move {
                while near.get_untracked() == Some(step) {
                    if let Some(editor) = scroller.api::<RichEditorApi>() {
                        let y = editor.scroll_offset().y.0 + step;
                        editor.set_scroll_offset(Point::new(px(0.0), px(y.max(0.0))));
                    }
                    timer(Duration::from_millis(16)).await;
                    then();
                }
            })
        });
    });
}

/// The handle, in the layer that scrolls with the page.
pub(crate) fn handle(paper: Paper, side: Side, scroller: ComponentRef<RichEditor>) -> impl IntoElement {
    let session = paper.session.clone();
    let of = session.clone();
    let revision = revisions(&session, move || {
        // No mouse to follow: the block being written in.
        if untracked(touch) && side.menu.with_untracked(Option::is_none) {
            side.at.set(block_at(&of.state(), of.state().selection().from()));
        }
    });
    let of = session.clone();
    let place = computed(move || {
        revision.get();
        let at = side.at.get()?;
        of.state().doc().node_at(at).is_some().then(|| of.node_rect(at))?
    });
    let over = paper.clone();
    let carry_to = Rc::new(move |blocks: Vec<usize>, pointer: Point<Points>, copies: bool| {
        // A copy can go beside what it is of, or into it.
        let target = target(&over, pointer, if copies { &[] } else { &blocks });
        side.carried.set(Some(Carried { blocks, pointer, copies, target }));
    });
    let edge = carry_to.clone();
    glide(scroller, move || side.carried.with(|c| c.as_ref().map(|c| c.pointer.y.0)), move || {
        if let Some(carried) = side.carried.get_untracked() {
            edge(carried.blocks, carried.pointer, carried.copies);
        }
    });
    let (grab, drop, press) = (session.clone(), paper, session);
    let line = computed(move || side.carried.with(|c| Some(c.as_ref()?.target.as_ref()?.line)));
    let into = computed(move || side.carried.with(|c| c.as_ref().and_then(|c| c.target.as_ref()).is_some_and(|t| t.into.is_some())));
    view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(when(move || line.with(Option::is_some), move || {
            view()
                .absolute()
                .left(move || px(line.get().map_or(0.0, |b| b.origin.x.0)))
                .top(move || px(line.get().map_or(0.0, |b| b.origin.y.0)))
                .w(move || px(line.get().map_or(0.0, |b| b.size.width.0)))
                .h(move || px(line.get().map_or(0.0, |b| b.size.height.0)))
                .rounded(move || px(if into.get() { 6.0 } else { 1.0 }))
                .bg(move || if into.get() { theme().primary.opacity(0.25) } else { theme().primary })
                .pointer_events(PointerEvents::None)
        }))
        .child(
            view()
                .absolute()
                // A phone's margin is narrower than the handle and its gap.
                .left(move || px(place.get().map_or(0.0, |r| (r.origin.x.0 - WIDTH - 4.0).max(0.0))))
                .top(move || px(place.get().map_or(0.0, |r| r.origin.y.0 + 1.0)))
                .opacity(move || if place.with(Option::is_some) { 1.0_f32 } else { 0.0 })
                .w(|| px(WIDTH.min(margin().0)))
                .h(px(24.0))
                .hit_slop(EdgeInsets { top: px(8.0), bottom: px(8.0), ..EdgeInsets::default() })
                .items_center()
                .justify_center()
                .rounded(px(5.0))
                .hover(|s| s.bg(|| theme().accent))
                .label("Block")
                .tooltip(crate::tips::says(|| "Press for the menu, drag to move".to_owned()))
                // The page around it takes touches too: this one is the grip's from the start.
                // Still, it opens the menu; once it moves, it carries the block.
                .claim_touches(TouchClaim::on_start())
                .keep_touches(true)
                .on_responder_move(move |e: &ResponderEvent| {
                    let moved = e.gesture.delta;
                    let Some(at) = side.at.get_untracked() else { return };
                    if side.carried.with_untracked(Option::is_some) || moved.x.0.hypot(moved.y.0) >= 4.0 {
                        carry_to(with_picked(&grab, at), e.page, e.modifiers.alt);
                    }
                })
                .on_responder_release(move |e: &ResponderEvent| {
                    let Some(carried) = side.carried.get_untracked() else {
                        let Some(at) = side.at.get_untracked() else { return };
                        return pressed(&press, side, at, e);
                    };
                    side.carried.set(None);
                    side.at.set(None);
                    let Some(to) = carried.target else { return };
                    if let Some(object) = to.into {
                        return into::send(&drop, &carried.blocks, object, carried.copies);
                    }
                    // Put in a shut toggle, it would be gone from sight.
                    if to.side == columns::Side::Inside
                        && let Some(block) = drop.session.state().doc().node_at(to.at)
                        && is_shut(&drop, &block)
                    {
                        drop.toggles.show(id_of(&block));
                    }
                    drop.change(|tr| match carried.copies {
                        true => copy(tr, &carried.blocks, to.at, to.side),
                        false => carry(tr, &carried.blocks, to.at, to.side),
                    });
                })
                .on_responder_terminate(move |_: &ResponderEvent| side.carried.set(None))
                .child(text("⠿").text_size(px(14.0)).text_color(|| theme().muted_foreground)),
        )
}

/// A press by the block at `at` picks with a key held: that one, or all up to it.
pub(crate) fn picks_by_key(session: &EditorSession, at: usize, e: &ResponderEvent) -> bool {
    let state = session.state();
    if e.modifiers.cmd || e.modifiers.ctrl {
        let _ = session.dispatch(picks::toggle(&state, at));
    } else if e.modifiers.shift {
        let from = picks::picked(&state).first().copied().or_else(|| block_at(&state, state.selection().from()));
        let blocks = picks::between(state.doc(), from.unwrap_or(at), at);
        let _ = session.dispatch(picks::pick(&state, &blocks));
    } else {
        return false;
    }
    session.focus();
    true
}

/// The handle was pressed: with a key held it picks blocks, else its menu opens.
fn pressed(session: &EditorSession, side: Side, at: usize, e: &ResponderEvent) {
    if picks_by_key(session, at, e) {
        return;
    }
    let place = Bounds::new(Point::new(e.page.x, e.page.y + px(8.0)), Size::new(px(1.0), px(1.0)));
    side.menu.set(Some(Menu { blocks: with_picked(session, at), place, pos: None }));
}

/// The bar over selected words: bold and the like, and a link.
pub(crate) fn bar(paper: Paper) -> impl IntoElement {
    let session = paper.session.clone();
    let revision = revisions(&session, || {});
    let mode = signal(Mode::Marks);
    let of = session.clone();
    let place = computed(move || {
        revision.get();
        let state = of.state();
        let chosen = state.selection();
        let words = !chosen.empty() && state.doc().resolve(chosen.from()).is_ok_and(|at| at.parent().is_textblock());
        words.then(|| of.page_coords_at_pos(chosen.from()))?
    });
    let shown = computed(move || place.with(Option::is_some));
    when(move || shown.get(), move || {
        mode.set(Mode::Marks);
        let (session, paper) = (session.clone(), paper.clone());
        overlay()
            .anchor_bounds(move || place.get().unwrap_or_default())
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(6.0))
            .child(panel().child(dynamic(move || {
                let session = session.clone();
                Some(match mode.get() {
                    Mode::Link => link(session).into_element(),
                    Mode::Object => {
                        let paper = paper.clone();
                        untracked(|| view().w(px(250.0)).child(into::types(move |kind| into::words(&paper, kind)))).into_element()
                    }
                    Mode::Marks => untracked(|| marks(session, revision, mode)).into_element(),
                })
            })))
    })
}

/// What the bar over selected words shows.
#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Marks,
    Link,
    Object,
}

const MARKS: [(&str, &str, &str); 5] = [
    ("B", "bold", "Bold"),
    ("I", "italic", "Italic"),
    ("U", "underline", "Underline"),
    ("S", "strike", "Strikethrough"),
    ("</>", "inline_code", "Code"),
];

fn marks(session: EditorSession, revision: Signal<u32>, mode: Signal<Mode>) -> impl IntoElement {
    let sign = |label: &'static str, name: &'static str| {
        button()
            .h(px(28.0))
            .min_w(px(28.0))
            .px(px(6.0))
            .items_center()
            .justify_center()
            .rounded(px(6.0))
            .hover(|s| s.bg(|| theme().accent))
            .accessibility_label(name)
            .tooltip(crate::tips::tip(name))
            .child(text(label).text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD))
    };
    let row = MARKS.into_iter().fold(view().flex_row().gap(px(2.0)), |row, (label, mark, name)| {
        let (on, press) = (session.clone(), session.clone());
        let on = computed(move || {
            revision.get();
            on.is_active(Some(mark), None)
        });
        row.child(
            sign(label, name)
                .bg(move || if on.get() { theme().accent } else { theme().popover })
                .on_press(move || {
                    press.run(&toggle_mark(schema().mark_type(mark).expect("a page mark"), None, true));
                }),
        )
    });
    row.child(sign("🔗", "Link").on_press(move || mode.set(Mode::Link)))
        .child(sign("↗ Object", "Turn into object").on_press(move || mode.set(Mode::Object)))
}

fn link(session: EditorSession) -> impl IntoElement {
    input()
        .placeholder("Paste or type a link")
        .label("Link")
        .auto_focus(true)
        .w(px(260.0))
        .h(px(28.0))
        .px(px(6.0))
        .text_size(px(13.0))
        .text_color(|| theme().popover_foreground)
        .on_submit(move |url: &str| {
            let url = url.trim();
            if !url.is_empty() {
                let url = if url.contains(':') { url.to_owned() } else { format!("https://{url}") };
                change(&session, |tr| {
                    let end = tr.selection().to();
                    let done = insert::paste_link(tr, &url) != Paste::No;
                    // The bar goes with the selection.
                    let caret = TextSelection::create(tr.doc(), end, None);
                    tr.set_selection(caret);
                    done
                });
            }
            session.focus();
        })
}
