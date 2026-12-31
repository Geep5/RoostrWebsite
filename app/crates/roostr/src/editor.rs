//! A page's text in the rich editor, with what works on it: the menus, the handle, the bars.
//!
//! The document is the truth while the page is open. What differs from the version last saved is
//! written one edit at a time, in order, shortly after typing stops. Another device's changes
//! come in once nothing here waits to be written.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use nsh_base::rich_editor::extensions::history;
use nsh_base::rich_editor::model::{Fragment, Slice};
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig, Plugin, PluginSpec, TextSelection, Transaction};
use nsh_base::rich_editor::view::{
    EditorSession, RichEditor, RichEditorClasses, RichEditorEvent, RichEditorPastedFiles, RichEditorTableMenu, SessionEventKind,
    rich_editor,
};
use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::relations::object_space_id;
use roostr_core::types::{Block, Object, pos};
use roostr_core::{JsonMap, State, api};
use roostr_doc::Op;
use roostr_page::{Page, adopted, baseline, diff, give_ids, moved, read as read_doc, renamed, schema, to_doc};
use roostr_rt::Task;

use crate::blocks::{Toggles, views};
use crate::handle::{Side, bar, handle, target};
use crate::live::{act, computed, peek, read};
use crate::head::{TALL, head};
use crate::shell::is_phone;
use crate::sync_dot::sync_now;
use crate::uploads::{self, dropped};
use crate::{blockmenu, lines, links, notes, slash};

/// How far down a page is pulled before it syncs.
const PULL: f32 = 80.0;
/// How long typing pauses before it is saved.
const SAVE_AFTER: Duration = Duration::from_millis(350);

/// An open page, as what is around its text uses it.
#[derive(Clone)]
pub(crate) struct Paper {
    pub id: Rc<str>,
    pub session: EditorSession,
    /// What went wrong, said under the page.
    pub trouble: Signal<String>,
    pub toggles: Toggles,
    pub pressed: links::Pressed,
}

impl Paper {
    /// Changes the page, as one step to undo.
    pub(crate) fn change(&self, f: impl FnOnce(&mut Transaction) -> bool) -> bool {
        change(&self.session, f)
    }

    pub(crate) fn space(&self) -> String {
        peek(|s| s.store.object(&self.id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default())
    }
}

/// Changes a page by hand: not one that is only read.
pub(crate) fn change(session: &EditorSession, f: impl FnOnce(&mut Transaction) -> bool) -> bool {
    if !session.is_editable() {
        return false;
    }
    let mut tr = session.state().tr();
    let done = f(&mut tr);
    if done {
        tr.scroll_into_view();
        if let Err(why) = session.dispatch(tr) {
            log::error!("a page edit was refused: {why}");
            return false;
        }
    }
    done
}

thread_local! {
    /// The pages open now: only their changes are saved.
    static OPEN: RefCell<Vec<EditorSession>> = const { RefCell::new(Vec::new()) };
}

pub(crate) fn is_open(session: &EditorSession) -> bool {
    OPEN.with_borrow(|open| open.contains(session))
}

fn object(id: &str) -> Option<Arc<Object>> {
    read(|s| s.store.object(id))
}

pub(crate) fn editor(id: &str, read_only: bool) -> impl IntoElement + use<> {
    let blocks = object(id).map(|o| o.blocks.clone()).unwrap_or_default();
    let toggles = Toggles::of(id);
    let (asks, asked) = unbounded();
    let pressed = links::Pressed::default();
    let session = Body::open(id, &blocks, &toggles, pressed.clone(), asks);
    session.set_editable(!read_only);
    let paper = Paper { id: id.into(), session: session.clone(), trouble: signal(String::new()), toggles, pressed };
    let side = Side::new();
    let pasted = signal(None);
    links::follow(asked, pasted);
    if !read_only {
        notes::check_spelling(session.clone());
        if peek(|s| s.store.object(id).is_some_and(|o| o.type_key == "tool")) {
            notes::check_code(session.clone());
        }
    }
    let grips = signal(None);
    let scroller = component_ref::<RichEditor>();
    let next = session.clone();
    // The room the text leaves for the head, which is as tall as its name and its notes make it.
    let cover = crate::cover::room(id);
    let room = signal(TALL + cover.get_untracked());
    let end = signal(None);
    let editing = |made: AnyElement| (!read_only).then_some(made);
    let above = view()
        .absolute()
        .inset(px(0.0))
        .pointer_events(PointerEvents::BoxNone)
        .child(
            view()
                .absolute()
                .top(px(0.0))
                .left(px(0.0))
                .right(px(0.0))
                .child(
                    head(id.to_owned(), move || start_writing(&next))
                        .on_layout(move |b: &Bounds<Points>| room.set(b.size.height.0)),
                ),
        )
        // Over the empty sides of the head, under its cover.
        .child(editing(lines::margins(paper.clone(), cover, end, scroller).into_element()))
        .child(editing(handle(paper.clone(), side, scroller).into_element()))
        .child(editing(crate::grid::edges(paper.clone()).into_element()));
    let revision = crate::handle::revisions(&session, || {});
    let of = session.clone();
    let lines = computed(move || {
        revision.get();
        !roostr_page::picks::picked(&of.state()).is_empty()
    });
    let (files, focus, blur) = (paper.clone(), paper.toggles.clone(), paper.toggles.clone());
    let (refocus, unfocus) = (session.clone(), session.clone());
    let pulled = Cell::new(false);
    let written = rich_editor()
        .component_ref(&scroller)
        .editor(Some(session.clone()))
        .accessibility_label(Some("Page".into()))
        .placeholder(Some("Write something, or / for more…".into()))
        .on_paste_files(move |paste: &RichEditorPastedFiles| {
            let mut found: Vec<_> = paste.files.iter().map(|f| (f.name.clone(), f.mime.clone(), f.data.clone())).collect();
            uploads::read_uris(&paste.uris, &mut found, files.trouble);
            uploads::add_here(&files, found);
        })
        .on_focus(move |_: &()| focus.focus(true, &refocus))
        .on_blur(move |_: &()| blur.focus(false, &unfocus))
        // The editor keeps its scroll view to itself, so a pull is known by how far it came.
        .on_scroll(move |e: &RichEditorEvent| {
            let RichEditorEvent::Scroll(offset, ..) = e else { return };
            if offset.y <= px(-PULL) && !pulled.replace(true) {
                sync_now();
            } else if offset.y >= px(0.0) {
                pulled.set(false);
            }
        })
        .on_table_menu(move |e: &RichEditorTableMenu| grips.set(Some(*e)))
        .auto_correct(true)
        .auto_capitalize(AutoCapitalize::Sentences)
        .classes(move || look(room.get(), is_phone(), lines.get()))
        // Over the room the text leaves at its top, so it scrolls with the page.
        .content_layer(above)
        .flex_1();
    let over = session.clone();
    let (drop, menu) = (paper.clone(), paper.clone());
    let carried = signal(false);
    let page = view()
        .flex_1()
        .min_h(px(0.0))
        .on_mouse_move(move |e: &MouseEvent| {
            side.follow(&over, e);
            lines::measure(&over, end);
        })
        .child(written);
    let page = lines::held(page, paper.clone());
    let page = links::released(page, paper.clone());
    if read_only {
        return page;
    }
    page.on_context_menu(move |e: &ContextMenuEvent| blockmenu::at_pointer(&menu, side, e.page_position))
        .on_file_drag_enter(move |_: &()| carried.set(true))
        .on_file_drag_leave(move |_: &()| carried.set(false))
        .on_file_drop(move |e: &FileDropEvent| {
            carried.set(false);
            let place = e.page_position.and_then(|at| target(&drop, at, &[]));
            dropped(&drop, e, place.map(|t| (t.at, t.side)));
        })
        .child(when(move || carried.get(), || {
            view()
                .absolute()
                .inset(px(6.0))
                .rounded(px(10.0))
                .border_2()
                .border_color(|| theme().primary)
                .pointer_events(PointerEvents::None)
                .items_center()
                .justify_end()
                .pb(px(24.0))
                .child(text("Drop to add").text_size(px(13.0)).text_color(|| theme().primary))
        }))
        .child(slash::slash(paper.clone()))
        .child(bar(paper.clone()))
        .child(slash::paste_as(paper.clone(), pasted))
        .child(blockmenu::menu(paper.clone(), side))
        .child(crate::grid::menu(paper.clone(), grips))
        .child(lines::bar(paper, side))
}

/// Return in the page's name: on to its first line, a new one unless that is empty.
fn start_writing(session: &EditorSession) {
    change(session, |tr| {
        let first = tr.doc().child(0);
        let line = first.maybe_child(0).filter(|l| l.ty().name() == "line" && l.content().size() == 0);
        if line.is_none() && tr.insert(0, to_doc(&[]).child(0).clone().into()).is_err() {
            return false;
        }
        let caret = TextSelection::create(tr.doc(), 2, None);
        tr.set_selection(caret);
        true
    });
    session.focus();
}

fn look(top: f32, phone: bool, lines: bool) -> RichEditorClasses {
    let mut classes = RichEditorClasses::default();
    // Picked lines are drawn as such; the editor would mark the first one's text as well.
    classes.selection = lines.then(|| "bg-transparent".into());
    let pairs = |list: &[(&str, &str)]| {
        Some(list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
    };
    classes.content = Some(format!("px-{} pt-[{top}px] pb-24 text-[{}px] text-foreground", if phone { 4 } else { 12 }, if phone { 16 } else { 15 }).into());
    classes.nodes = pairs(&[
        ("block", "py-[2px]"),
        // Too narrow for two columns, a phone shows them one under the other.
        ("row", if phone { "" } else { "flex-row gap-6" }),
        ("column", if phone { "" } else { "flex-1 min-w-0" }),
        ("table", "my-[6px] text-[14px]"),
        ("head", "font-semibold"),
        ("line[style=1]", "text-[26px] font-bold pt-3"),
        ("line[style=2]", "text-[21px] font-bold pt-2"),
        ("line[style=3]", "text-[17px] font-semibold pt-1"),
        ("line[style=4]", "border-l-2 border-border pl-3 italic"),
        ("line[style=11]", "bg-muted rounded-lg px-3 py-[10px]"),
        ("code", "font-mono text-[13px] bg-muted rounded-md p-3"),
    ]);
    classes.marks = pairs(&[
        ("bold", "font-bold"),
        ("italic", "italic"),
        ("strike", "line-through"),
        ("underline", "underline"),
        ("inline_code", "font-mono bg-muted"),
        ("link", "text-primary underline cursor-pointer"),
        ("mention", "text-primary cursor-pointer"),
        ("object", "text-primary cursor-pointer"),
    ]);
    classes
}

/// What a page's loop hears.
enum Heard {
    Edited,
    /// The store has another version of the object.
    Stored,
    /// The page closed, with these edits still to be written.
    Closed(Vec<Op>),
}

/// Notices typing, which no view around a native field hears.
struct Typing;

impl PluginSpec for Typing {
    fn handle_text_input(&self, _: &EditorState, _: usize, _: usize, _: &str, _: &mut dyn FnMut(Transaction)) -> bool {
        crate::tags::touched();
        false
    }
}

/// An open page's body.
struct Body {
    id: String,
    session: EditorSession,
    /// What the store was last told, and every block id seen here.
    saved: RefCell<(Page, HashSet<String>)>,
}

impl Body {
    fn open(
        id: &str,
        blocks: &[Block],
        toggles: &Toggles,
        pressed: links::Pressed,
        asks: UnboundedSender<links::Ask>,
    ) -> EditorSession {
        let open = toggles.clone();
        let pasted = asks.clone();
        // Before the page's keys: Return picks from an open menu.
        let mut plugins: Vec<Plugin> = vec![Arc::new(Typing), slash::plugin(), links::plugin(pressed, asks)];
        plugins.extend(roostr_page::keys::plugins(
            Arc::new(move |block| open.is_open(block)),
            Arc::new(move |link| {
                let _ = pasted.unbounded_send(links::Ask::Pasted(link));
            }),
        ));
        plugins.push(history(Default::default()));
        plugins.push(toggles.plugin());
        plugins.extend(notes::plugins());
        let marks = crate::find::Marks::default();
        plugins.push(marks.plugin());
        let config = EditorStateConfig::new(schema().clone())
            .doc(to_doc(blocks))
            .plugins(plugins);
        let state = EditorState::create(config).expect("a page's document is valid");
        let session = EditorSession::new(state, views(id, toggles.clone()));
        crate::find::body(id, &session, toggles, marks);
        OPEN.with_borrow_mut(|open| open.push(session.clone()));
        let body = Rc::new(Body {
            id: id.to_owned(),
            session: session.clone(),
            saved: RefCell::new((baseline(blocks), blocks.iter().map(|b| b.id.clone()).collect())),
        });
        let (tell, heard) = unbounded();
        let edited: UnboundedSender<Heard> = tell.clone();
        let close = tell.clone();
        session.on(
            SessionEventKind::Update,
            Arc::new(move |_| {
                let _ = edited.unbounded_send(Heard::Edited);
            }),
        );
        // The object as the store has it, by its version.
        let of = id.to_owned();
        let version = computed(move || object(&of).map(|o| (o.updated_at, o.heads.clone())));
        effect(move || {
            version.get();
            let _ = tell.unbounded_send(Heard::Stored);
        });
        // Typing that waits to be saved goes out when the page closes, after what is on its way.
        let closing = body.clone();
        cleanup(move || {
            OPEN.with_borrow_mut(|open| open.retain(|s| *s != closing.session));
            let _ = close.unbounded_send(Heard::Closed(closing.changes()));
        });
        // It writes to the end, also when the page is gone.
        Owner::detached().run(|| spawn(body.run(heard)));
        session
    }

    async fn run(self: Rc<Self>, mut heard: UnboundedReceiver<Heard>) {
        while let Some(first) = heard.next().await {
            let mut stored = matches!(first, Heard::Stored);
            let mut closed = None;
            if let Heard::Closed(ops) = first {
                closed = Some(ops);
            } else if !stored {
                // Until typing pauses.
                loop {
                    timer(SAVE_AFTER).await;
                    let mut more = false;
                    while let Ok(next) = heard.try_recv() {
                        match next {
                            Heard::Edited => more = true,
                            Heard::Stored => stored = true,
                            Heard::Closed(ops) => closed = Some(ops),
                        }
                    }
                    if !more || closed.is_some() {
                        break;
                    }
                }
            }
            if let Some(ops) = closed {
                for op in ops {
                    if let Err(error) = act(|s| write(&self.id, op, s)).await {
                        return log::error!("a closed page's edit was not saved: {error:#}");
                    }
                }
                return;
            }
            let ops = self.changes();
            let aside = |op: &Op| match op {
                Op::Insert { at, .. } | Op::Move { to: at, .. } => matches!(at.position, pos::LEFT | pos::RIGHT),
                _ => false,
            };
            let made_columns = ops.iter().any(aside);
            for op in ops {
                let written = act(|s| write(&self.id, op, s)).await;
                if let Err(error) = written {
                    log::error!("a page edit was not saved, showing the stored page: {error:#}");
                    if let Ok(object) = act(|s| s.store.fetch_object(&self.id)).await
                        && is_open(&self.session)
                    {
                        self.show(&object.blocks);
                    }
                    break;
                }
            }
            if made_columns {
                self.name_columns().await;
            }
            if stored {
                self.adopt().await;
            }
        }
    }

    /// The edits since the last save, now counted as saved; blocks made since get their ids.
    fn changes(&self) -> Vec<Op> {
        let (saved, known) = &mut *self.saved.borrow_mut();
        let state = self.session.state();
        let now = read_doc(state.doc(), known, &mut || uuid::Uuid::new_v4().to_string());
        if !now.fresh.is_empty() {
            let mut tr = state.tr();
            give_ids(&mut tr, &now.fresh);
            known.extend(now.fresh.iter().map(|made| made.id.clone()));
            let _ = self.session.dispatch(tr);
        }
        known.extend(now.blocks.iter().map(|b| b.id.clone()));
        let ops = diff(saved, &now);
        *saved = now;
        ops
    }

    /// The store makes rows and columns itself: here they take the ids it gave them.
    async fn name_columns(&self) {
        let Ok(object) = act(|s| s.store.fetch_object(&self.id)).await else { return };
        let (saved, known) = &mut *self.saved.borrow_mut();
        let names = adopted(saved, &object.blocks);
        saved.rename(&names);
        known.extend(names.values().cloned());
        let state = self.session.state();
        let mut tr = state.tr();
        give_ids(&mut tr, &renamed(state.doc(), &names));
        let _ = self.session.dispatch(tr);
    }

    /// Whether the document says something the store was not told.
    fn unsaved(&self) -> bool {
        let (saved, known) = &*self.saved.borrow();
        let now = read_doc(self.session.state().doc(), known, &mut || uuid::Uuid::new_v4().to_string());
        !diff(saved, &now).is_empty()
    }

    /// Shows the stored version, unless something here waits to be saved: saving it tells the
    /// store, which asks for this again.
    async fn adopt(&self) {
        let Ok(object) = act(|s| s.store.fetch_object(&self.id)).await else {
            return;
        };
        if baseline(&object.blocks) != self.saved.borrow().0 && !self.unsaved() {
            self.show(&object.blocks);
        }
    }

    /// Replaces only the root blocks that differ, so the caret and the scroll position stay.
    fn show(&self, blocks: &[Block]) {
        let state = self.session.state();
        let (now, next) = (state.doc().content(), to_doc(blocks));
        let next = next.content();
        let (old, new) = (now.children(), next.children());
        let head = old.iter().zip(new).take_while(|(a, b)| a == b).count();
        let room = old.len().min(new.len()) - head;
        let tail = old.iter().rev().zip(new.iter().rev()).take(room).take_while(|(a, b)| a == b).count();
        let size = |nodes: &[nsh_base::rich_editor::model::Node]| nodes.iter().map(|n| n.node_size()).sum::<usize>();
        let from = size(&old[..head]);
        let to = now.size() - size(&old[old.len() - tail..]);
        let (was, middle) = (Fragment::from(old[head..old.len() - tail].to_vec()), Fragment::from(new[head..new.len() - tail].to_vec()));
        // The caret stays with the letters it is at.
        let caret = state.selection().cursor().map(|c| c.pos).filter(|pos| (from..to).contains(pos));
        let caret = caret.map(|pos| from + moved(&was, &middle, pos - from));
        let mut tr = state.tr();
        if let Err(error) = tr.replace(from, to, Slice::new(middle, 0, 0)) {
            log::error!("the stored page could not be shown: {error}");
            return;
        }
        if let Some(caret) = caret {
            let at = tr.doc().resolve(caret);
            if at.is_ok_and(|at| at.parent().is_textblock()) {
                let caret = TextSelection::create(tr.doc(), caret, None);
                tr.set_selection(caret);
            }
        }
        tr.set_add_to_history(false);
        *self.saved.borrow_mut() = (baseline(blocks), blocks.iter().map(|b| b.id.clone()).collect());
        let _ = self.session.dispatch(tr);
    }
}

pub(crate) fn write(id: &str, op: Op, s: &mut State) -> Task<anyhow::Result<JsonMap>> {
    match op {
        Op::Content { id: block, content } => api::note::block_update(id, &block, &content, s),
        Op::Attrs { id: block, align, background } => {
            api::note::block_set_attrs(id, &block, Some(align.unwrap_or(0)), Some(&background.unwrap_or_default()), s)
        }
        Op::Insert { block, at } if at.target.is_empty() => api::note::block_add(id, &block, "", pos::NONE, s),
        Op::Insert { block, at } => api::note::block_add(id, &block, &at.target, at.position, s),
        Op::Remove { id: block } => api::note::block_remove(id, &block, s),
        Op::Move { id: block, to } => api::note::block_move(id, &block, &to.target, to.position, s),
    }
}
