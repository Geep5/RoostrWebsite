//! An object's page: which one it gets by what it is, and a text's body in the rich editor.
//!
//! The body's document is the truth while the page is open. What differs from the version last
//! saved is written one edit at a time, in order, shortly after typing stops. Another device's
//! changes come in once nothing here waits to be written.

use std::cell::RefCell;
use std::collections::HashSet;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use nsh_base::rich_editor::commands::tiptap::{FocusPosition, focus};
use nsh_base::rich_editor::extensions::history;
use nsh_base::rich_editor::model::{Fragment, Slice};
use nsh_base::rich_editor::state::{EditorState, EditorStateConfig};
use nsh_base::rich_editor::view::{
    EditorSession, RichEditorClasses, RichEditorPastedFiles, SessionEventKind, rich_editor,
};
use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::pages::{Kind, kind_of};
use roostr_core::store::ObjectSlot;
use roostr_core::types::{Block, Object, pos};
use roostr_core::{JsonMap, State, api};
use roostr_doc::Op;
use roostr_page::{Page, baseline, diff, read as read_doc, schema, to_doc};
use roostr_rt::Task;
use roostr_views::query::DataViewKind;

use crate::blocks::{Toggles, views};
use crate::live::{act, later, read};
use crate::property::{property_page, type_settings};
use crate::handle::{Side, bar, handle};
use crate::head::{TALL, head};
use crate::settings::{hint, quiet};
use crate::slash::put_file;
use crate::table;

/// How long typing pauses before it is saved.
const SAVE_AFTER: Duration = Duration::from_millis(350);

/// Where opening an object stands.
#[derive(Clone, PartialEq)]
enum Opened {
    Coming,
    /// It could not be read, and why: mostly it has not arrived on this device yet.
    Missing(String),
    Here(Kind),
}

pub(crate) fn page(id: String) -> impl IntoElement {
    let asked = id.clone();
    later(move |s| s.store.ensure_object(&asked));
    let of = id.clone();
    let state = computed(move || {
        read(|s| match s.store.object_slot(&of) {
            Some(ObjectSlot::Ready(o)) => Opened::Here(kind_of(o)),
            Some(ObjectSlot::Failed(why)) => Opened::Missing(why.clone()),
            _ => Opened::Coming,
        })
    });
    // Whatever arrives may be what is missing.
    let of = id.clone();
    table::follow_commits(move || {
        if state.with_untracked(|s| matches!(s, Opened::Missing(_))) {
            act(|s| s.store.reload_object(&of));
        }
    });
    dynamic(move || match state.get() {
        Opened::Here(kind) => untracked(|| body(&id, kind)),
        Opened::Coming => waiting().into_element(),
        Opened::Missing(why) => {
            let id = id.clone();
            waiting()
                .child(hint("It isn't on this device yet, and opens as soon as it arrives."))
                .child(quiet("Try now", move || act(|s| s.store.reload_object(&id))))
                .child(hint(why))
                .into_element()
        }
    })
}

fn waiting() -> View {
    view().p(px(24.0)).gap(px(10.0)).child(text("Loading…").text_color(|| theme().muted_foreground))
}

fn object(id: &str) -> Option<Arc<Object>> {
    read(|s| s.store.object(id))
}

fn body(id: &str, kind: Kind) -> AnyElement {
    let id = id.to_owned();
    match kind {
        Kind::Space => crate::space::page(id).into_element(),
        Kind::File => crate::file::page(id).into_element(),
        // Its page is its messages.
        Kind::Chat => view().flex_1().child(head(id.clone(), dismiss_keyboard)).child(crate::chat::chat(id)).into_element(),
        Kind::Type => records(id, DataViewKind::Type).into_element(),
        Kind::Query => records(id, DataViewKind::Query).into_element(),
        Kind::Collection => records(id, DataViewKind::Collection).into_element(),
        Kind::Relation => view().flex_1().child(head(id.clone(), dismiss_keyboard)).child(property_page(id)).into_element(),
        Kind::Document { read_only } => editor(&id, read_only).into_element(),
    }
}

/// A page that is a table, a board, a gallery or a calendar of objects.
fn records(id: String, kind: DataViewKind) -> impl IntoElement {
    let settings = (kind == DataViewKind::Type).then(|| type_settings(id.clone()));
    view().flex_1().child(head(id.clone(), dismiss_keyboard)).child(settings).child(table::table(id, kind))
}

fn editor(id: &str, read_only: bool) -> impl IntoElement + use<> {
    let blocks = object(id).map(|o| o.blocks.clone()).unwrap_or_default();
    let session = Body::open(id, &blocks);
    session.set_editable(!read_only);
    let trouble = signal(String::new());
    let menu = crate::slash::slash(id.to_owned(), session.clone(), trouble);
    let (of, pasted) = (id.to_owned(), session.clone());
    let side = Side::new();
    let into = session.clone();
    // The room the text leaves for the head, which is as tall as its name and its notes make it.
    let room = signal(TALL + crate::cover::room(id).get_untracked());
    let above = view()
        .absolute()
        .top(px(0.0))
        .left(px(0.0))
        .right(px(0.0))
        .child(
            head(id.to_owned(), move || {
                into.run(&focus(FocusPosition::Start));
            })
            .on_layout(move |b: &Bounds<Points>| room.set(b.size.height.0)),
        )
        .child((!read_only).then(|| handle(session.clone(), side)));
    let (over, words) = (session.clone(), (!read_only).then(|| bar(session.clone())));
    let written = rich_editor()
        .editor(Some(session))
        .accessibility_label(Some("Page".into()))
        .placeholder(Some("Write something, or / for more…".into()))
        .on_paste_files(move |paste: &RichEditorPastedFiles| {
            let (of, session, files) = (of.clone(), pasted.clone(), paste.files.clone());
            spawn(async move {
                for file in files {
                    put_file(&of, &session, file.name, file.mime, file.data, trouble).await;
                }
            });
        })
        .auto_correct(true)
        .auto_capitalize(AutoCapitalize::Sentences)
        .classes(move || look(room.get()))
        // Over the room the text leaves at its top, so it scrolls with the page.
        .content_layer(above)
        .flex_1();
    view()
        .flex_1()
        .min_h(px(0.0))
        .on_mouse_move(move |e: &MouseEvent| side.follow(&over, e))
        .child(written)
        .child(menu)
        .child(words)
}

fn look(top: f32) -> RichEditorClasses {
    let mut classes = RichEditorClasses::default();
    let pairs = |list: &[(&str, &str)]| {
        Some(list.iter().map(|(k, v)| ((*k).to_owned(), (*v).to_owned())).collect())
    };
    classes.content = Some(format!("px-12 pt-[{top}px] pb-24 text-[15px] text-foreground").into());
    classes.nodes = pairs(&[
        ("block", "py-[2px]"),
        ("line[style=1]", "text-[26px] font-bold pt-3"),
        ("line[style=2]", "text-[21px] font-bold pt-2"),
        ("line[style=3]", "text-[17px] font-semibold pt-1"),
        ("line[style=4]", "border-l-2 border-border pl-3 italic"),
        ("code", "font-mono text-[13px] bg-muted rounded-md p-3"),
    ]);
    classes.marks = pairs(&[
        ("bold", "font-bold"),
        ("italic", "italic"),
        ("strike", "line-through"),
        ("underline", "underline"),
        ("inline_code", "font-mono bg-muted"),
        ("link", "text-primary underline"),
        ("mention", "text-primary"),
        ("object", "text-primary"),
    ]);
    classes
}

/// What a page's loop hears.
enum Heard {
    Edited,
    /// The store has another version of the object.
    Stored,
}

/// An open page's body.
struct Body {
    id: String,
    session: EditorSession,
    /// What the store was last told, and every block id seen here.
    saved: RefCell<(Page, HashSet<String>)>,
}

impl Body {
    fn open(id: &str, blocks: &[Block]) -> EditorSession {
        let toggles = Toggles::of(id);
        let open = toggles.clone();
        let mut plugins = roostr_page::keys::plugins(Arc::new(move |block| open.is_open(block)));
        plugins.push(history(Default::default()));
        plugins.push(toggles.plugin());
        let marks = crate::find::Marks::default();
        plugins.push(marks.plugin());
        // Before the page's keys: Return picks from an open menu.
        plugins.insert(0, crate::slash::plugin());
        let config = EditorStateConfig::new(schema().clone())
            .doc(to_doc(blocks))
            .plugins(plugins);
        let state = EditorState::create(config).expect("a page's document is valid");
        let session = EditorSession::new(state, views(id, toggles.clone()));
        crate::find::body(id, &session, &toggles, marks);
        let body = Rc::new(Body {
            id: id.to_owned(),
            session: session.clone(),
            saved: RefCell::new((baseline(blocks), blocks.iter().map(|b| b.id.clone()).collect())),
        });
        let (tell, heard) = unbounded();
        let edited: UnboundedSender<Heard> = tell.clone();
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
        // Typing that waits to be saved goes out when the page closes.
        let closing = body.clone();
        cleanup(move || {
            let ops = closing.changes();
            if !ops.is_empty() {
                later_writes(closing.id.clone(), ops);
            }
        });
        spawn(body.run(heard));
        session
    }

    async fn run(self: Rc<Self>, mut heard: UnboundedReceiver<Heard>) {
        while let Some(first) = heard.next().await {
            let mut stored = matches!(first, Heard::Stored);
            if !stored {
                // Until typing pauses.
                loop {
                    timer(SAVE_AFTER).await;
                    let mut more = false;
                    while let Ok(next) = heard.try_recv() {
                        match next {
                            Heard::Edited => more = true,
                            Heard::Stored => stored = true,
                        }
                    }
                    if !more {
                        break;
                    }
                }
            }
            for op in self.changes() {
                let written = act(|s| write(&self.id, op, s)).await;
                if let Err(error) = written {
                    log::error!("a page edit was not saved, showing the stored page: {error:#}");
                    if let Ok(object) = act(|s| s.store.fetch_object(&self.id)).await {
                        self.show(&object.blocks);
                    }
                    break;
                }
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
            for made in &now.fresh {
                known.insert(made.id.clone());
                if let Err(error) = tr.set_node_attribute(made.pos, "id", made.id.clone().into()) {
                    log::error!("a new block has no id in the editor: {error}");
                }
            }
            tr.set_add_to_history(false);
            let _ = self.session.dispatch(tr);
        }
        known.extend(now.blocks.iter().map(|b| b.id.clone()));
        let ops = diff(saved, &now);
        *saved = now;
        ops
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
        let middle = Fragment::from(new[head..new.len() - tail].to_vec());
        let mut tr = state.tr();
        if let Err(error) = tr.replace(from, to, Slice::new(middle, 0, 0)) {
            log::error!("the stored page could not be shown: {error}");
            return;
        }
        tr.set_add_to_history(false);
        *self.saved.borrow_mut() = (baseline(blocks), blocks.iter().map(|b| b.id.clone()).collect());
        let _ = self.session.dispatch(tr);
    }
}

/// Writes of a page that closed: the app's executor finishes them.
fn later_writes(id: String, ops: Vec<Op>) {
    act(|s| {
        s.rt.spawn(async move |cx| {
            for op in ops {
                if let Err(error) = cx.update(|s| write(&id, op, s)).await {
                    log::error!("a closed page's edit was not saved: {error:#}");
                    return;
                }
            }
        })
        .detach();
    });
}

fn write(id: &str, op: Op, s: &mut State) -> Task<anyhow::Result<JsonMap>> {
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
