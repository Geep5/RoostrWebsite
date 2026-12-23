//! What works on text already written: the handle at a block's side (drag it to move the block,
//! press it for its menu) and the bar over selected words.

use std::sync::Arc;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use nsh_base::rich_editor::commands::toggle_mark;
use nsh_base::rich_editor::view::{EditorSession, SessionEventKind};
use nsh_base::rich_editor::state::TextSelection;
use nsh_base::{MenuEvent, button, input, menu, menu_item, submenu, theme};
use nsh_core::prelude::*;
use roostr_page::insert::{self, Change};
use roostr_page::schema;

use crate::chat::panel;
use crate::more::{item, rule};
use crate::shell::is_phone;
use crate::slash::{ENTRIES, What, change};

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
const WIDTH: f32 = 22.0;

/// Where a page's block handle is, shared by the page (which knows the mouse) and the handle.
#[derive(Clone, Copy)]
pub(crate) struct Side {
    /// The start of the block it is beside.
    at: Signal<Option<usize>>,
    /// What stays put while it is dragged or its menu is open.
    held: Signal<bool>,
}

impl Side {
    pub(crate) fn new() -> Side {
        Side { at: signal(None), held: signal(false) }
    }

    /// The mouse moved over the page.
    pub(crate) fn follow(&self, session: &EditorSession, mouse: &MouseEvent) {
        if !self.held.get_untracked() && mouse.pressed_button.is_none() {
            let at = session.pos_at_page_coords(mouse.page_position).and_then(|pos| block_at(session, pos));
            if self.at.get_untracked() != at {
                self.at.set(at);
            }
        }
    }
}

/// The start of the innermost block around `pos`.
fn block_at(session: &EditorSession, pos: usize) -> Option<usize> {
    let state = session.state();
    let at = state.doc().resolve(pos).ok()?;
    let depth = (1..=at.depth).rev().find(|d| at.node(*d).ty().name() == "block");
    match depth {
        Some(depth) => Some(at.before(depth)),
        // Between two blocks: the one after.
        None => state.doc().node_at(pos).is_some().then_some(pos),
    }
}

/// Counts what happens to the document and its selection.
fn revisions(session: &EditorSession, then: impl Fn() + 'static) -> Signal<u32> {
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
            revision.set(revision.get_untracked().wrapping_add(1));
        }
    });
    revision
}

/// The handle, in the layer that scrolls with the page.
pub(crate) fn handle(session: EditorSession, side: Side) -> impl IntoElement {
    let of = session.clone();
    let revision = revisions(&session, move || {
        // No mouse to follow: the block being written in.
        if untracked(is_phone) && !side.held.get_untracked() {
            side.at.set(block_at(&of, of.state().selection().from()));
        }
    });
    let of = session.clone();
    let place = computed(move || {
        revision.get();
        let at = side.at.get()?;
        of.state().doc().node_at(at).is_some().then(|| of.node_rect(at))?
    });
    let of = session.clone();
    let does = move |what: Change| {
        let session = of.clone();
        move || {
            if let Some(at) = side.at.get_untracked() {
                change(&session, |tr| insert::change(tr, at, what));
            }
        }
    };
    let turn: Vec<AnyElement> = ENTRIES
        .into_iter()
        .filter_map(|(_, name, _, what)| match what {
            What::Line(kind) => Some(item(name, does(Change::Line(kind))).into_element()),
            _ => None,
        })
        .collect();
    let align = ALIGNS.map(|(name, to)| item(name, does(Change::Align(to))).into_element());
    let ink = COLORS.map(|(name, to, _)| tinted(name, to, does(Change::Ink(to))));
    let back = COLORS.map(|(name, _, to)| tinted(name, to, does(Change::Background(to))));
    let carried = signal(false);
    let (carry, drop, stop) = (session.clone(), session.clone(), session);
    view()
        .absolute()
        .left(move || px(place.get().map_or(0.0, |r| r.origin.x.0 - WIDTH - 4.0)))
        .top(move || px(place.get().map_or(0.0, |r| r.origin.y.0 + 1.0)))
        .opacity(move || if place.with(Option::is_some) { 1.0_f32 } else { 0.0 })
        .child(
            view()
                .w(px(WIDTH))
                .h(px(24.0))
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
                    if carried.get_untracked() {
                        carry.drag_to(e.page);
                    } else if moved.x.0.hypot(moved.y.0) >= 4.0
                        && let Some(at) = side.at.get_untracked()
                    {
                        carried.set(true);
                        side.held.set(true);
                        carry.drag_block(at, e.page);
                    }
                })
                .on_responder_release(move |_: &ResponderEvent| {
                    if carried.get_untracked() {
                        drop.end_drag();
                        side.held.set(false);
                        carried.set(false);
                    } else {
                        side.held.set(true);
                    }
                })
                .on_responder_terminate(move |_: &ResponderEvent| {
                    stop.end_drag();
                    side.held.set(false);
                    carried.set(false);
                })
                .child(text("⠿").text_size(px(14.0)).text_color(|| theme().muted_foreground)),
        )
        .child(
            menu()
                .offset(px(4.0))
                .popup_class("min-w-48 rounded-lg border border-border bg-popover p-1 shadow-lg")
                .open(move || Some(side.held.get() && !carried.get()))
                .on_open_change(move |e: &MenuEvent| {
                    if let MenuEvent::OpenChange(false, ..) = e {
                        side.held.set(false);
                    }
                })
                // The grip opens it: a trigger of its own would take the drag.
                .trigger(view().w(px(WIDTH)).h(px(0.0)))
                .child(more("Turn into", turn))
                .child(more("Align", align))
                .child(more("Color", ink))
                .child(more("Background", back))
                .child(rule())
                .child(item("Duplicate", does(Change::Duplicate)))
                .child(item("Delete", does(Change::Delete))),
        )
}

fn more(name: &'static str, items: impl IntoIterator<Item = AnyElement>) -> impl IntoElement {
    let row = view()
        .flex_row()
        .items_center()
        .justify_between()
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .child(text(name).text_size(px(13.0)).text_color(|| theme().popover_foreground))
        .child(text("›").text_size(px(13.0)).text_color(|| theme().muted_foreground));
    items.into_iter().fold(submenu().offset(px(4.0)).trigger(row), |menu, item| menu.child(item))
}

fn tinted(name: &'static str, color: &'static str, press: impl Fn() + 'static) -> AnyElement {
    let dot = move || if color.is_empty() { theme().muted } else { AdaptiveColor::from(rgb_hex(color)) };
    menu_item()
        .on_select(press)
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(10.0))
        .py(px(6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().accent))
        .child(view().size(px(12.0)).rounded(px(6.0)).bg(dot))
        .child(text(name).text_size(px(13.0)).text_color(|| theme().popover_foreground))
        .into_element()
}

fn rgb_hex(color: &str) -> Hsla {
    rgb(u32::from_str_radix(&color[1..], 16).expect("a color of the list")).into()
}

/// The bar over selected words: bold and the like, and a link.
pub(crate) fn bar(session: EditorSession) -> impl IntoElement {
    let revision = revisions(&session, || {});
    let linking = signal(false);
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
        linking.set(false);
        let session = session.clone();
        overlay()
            .anchor_bounds(move || place.get().unwrap_or_default())
            .placement(Placement::Top)
            .align(Align::Start)
            .offset(px(6.0))
            .child(panel().child(dynamic(move || {
                let session = session.clone();
                Some(match linking.get() {
                    true => link(session).into_element(),
                    false => untracked(|| marks(session, revision, linking)).into_element(),
                })
            })))
    })
}

const MARKS: [(&str, &str, &str); 5] = [
    ("B", "bold", "Bold"),
    ("I", "italic", "Italic"),
    ("U", "underline", "Underline"),
    ("S", "strike", "Strikethrough"),
    ("</>", "inline_code", "Code"),
];

fn marks(session: EditorSession, revision: Signal<u32>, linking: Signal<bool>) -> impl IntoElement {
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
    row.child(sign("🔗", "Link").on_press(move || linking.set(true)))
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
                    let done = insert::paste_link(tr, &url);
                    // The bar goes with the selection.
                    let caret = TextSelection::create(tr.doc(), end, None);
                    tr.set_selection(caret);
                    done
                });
            }
            session.focus();
        })
}
