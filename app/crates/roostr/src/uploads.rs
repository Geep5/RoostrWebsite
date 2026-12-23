//! Files on their way into a page. A file has its place at once: a block says it is coming, and
//! becomes the file when it is there. When it fails it says why, and can be tried again.

use std::collections::HashMap;
use std::rc::Rc;

use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::TextSelection;
use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::api;
#[cfg(not(target_family = "wasm"))]
use roostr_core::create::add_failure_text;
use roostr_core::types::Block;
use roostr_page::columns::Side;
use roostr_page::insert;

use crate::editor::{Paper, change, is_open};
use crate::files::{data_url, upload};
use crate::live::act;
use crate::settings::quiet;

/// Name, type, bytes.
pub(crate) type File = (String, String, Vec<u8>);

/// A file of this device that is not in the store yet.
#[derive(Clone)]
struct Coming {
    file: Rc<File>,
    picture: Option<SharedString>,
    /// Why it failed; empty while it is on its way.
    failed: Signal<String>,
    paper: Paper,
}

/// The files on their way, by the key their block has.
#[derive(Clone, Default)]
struct All(HashMap<String, Coming>);

fn coming(key: &str) -> Option<Coming> {
    global::<All>().with(|all| all.0.get(key).cloned())
}

/// Puts `files` where the caret is: the first in place of an empty line, the rest under it.
pub(crate) fn add_here(paper: &Paper, files: Vec<File>) {
    let state = paper.session.state();
    if let Some(at) = insert::under(state.selection(), state.doc()) {
        return add_at(paper, files, at, Side::Below);
    }
    if !paper.session.is_editable() {
        return;
    }
    for file in files {
        let (key, held) = start(paper, file);
        paper.change(|tr| {
            // After the words that are selected: they stay.
            let at = tr.selection().to();
            let caret = TextSelection::create(tr.doc(), at, None);
            tr.set_selection(caret);
            insert::place(tr, at..at, &held)
        });
        send(&key);
    }
}

/// Puts `files` at a side of the block starting at `at`, one under the other.
fn add_at(paper: &Paper, files: Vec<File>, at: usize, side: Side) {
    if !paper.session.is_editable() {
        return;
    }
    let made: Vec<(String, Vec<Block>)> = files.into_iter().map(|f| start(paper, f)).collect();
    let held: Vec<Block> = made.iter().flat_map(|(_, held)| held.clone()).collect();
    paper.change(|tr| insert::place_beside(tr, at, side, &held));
    for (key, _) in made {
        send(&key);
    }
}

fn start(paper: &Paper, file: File) -> (String, Vec<Block>) {
    let key = uuid::Uuid::new_v4().to_string();
    let mut held = insert::arriving(&file.0, &file.1);
    if let Some(meta) = held[0].content.custom.as_mut().and_then(|c| c.meta.as_mut()) {
        meta.insert("upload".into(), key.clone());
    }
    let picture = file.1.starts_with("image/").then(|| data_url(&file.1, &file.2));
    // It outlives the page it was put in.
    let failed = Owner::detached().run(|| signal(String::new()));
    let made = Coming { file: Rc::new(file), picture, failed, paper: paper.clone() };
    global::<All>().update(|all| {
        all.0.insert(key.clone(), made);
    });
    (key, held)
}

/// Sends a file, and makes its block the file.
fn send(key: &str) {
    let Some(coming) = untracked(|| self::coming(key)) else { return };
    coming.failed.set(String::new());
    let key = key.to_owned();
    let (name, mime, bytes) = (*coming.file).clone();
    let space = coming.paper.space();
    let sent = async move {
        match upload(name.clone(), mime.clone(), bytes, space).await {
            Ok(id) => match arrived(&coming.paper, &key, &insert::file(&id, &name, &mime)[0]).await {
                Ok(()) => global::<All>().update(|all| {
                    all.0.remove(&key);
                }),
                Err(why) => coming.failed.set(format!("{name} is here, but not in the page: {why:#}")),
            },
            Err(why) => coming.failed.set(why),
        }
    };
    Owner::detached().run(|| spawn(sent));
}

/// Where the block of the file `key` starts, and the block's id.
fn find(doc: &Node, key: &str) -> Option<(usize, String)> {
    let mut found = None;
    doc.descendants(&mut |node, pos, _, _| {
        let sealed = node.maybe_child(0).filter(|b| b.ty().name() == "sealed");
        let held = sealed.and_then(|b| b.attrs().get("blocks")?.pointer("/0/content/custom/meta/upload"));
        if held.and_then(|k| k.as_str()) == Some(key) {
            let id = node.attrs().get("id").and_then(|v| v.as_str()).unwrap_or("");
            found = Some((pos, id.to_owned()));
        }
        found.is_none() && !node.is_textblock()
    });
    found
}

async fn arrived(paper: &Paper, key: &str, file: &Block) -> anyhow::Result<()> {
    // Taken away meanwhile: it stays a File of the space.
    let Some((at, id)) = find(paper.session.state().doc(), key) else { return Ok(()) };
    if is_open(&paper.session) {
        let mut tr = paper.session.state().tr();
        insert::set_content(&mut tr, at, &file.content);
        // Undoing the drop takes the file away, not back to "Uploading".
        tr.set_add_to_history(false);
        let _ = paper.session.dispatch(tr);
        return Ok(());
    }
    act(|s| api::note::block_update(&paper.id, &id, &file.content, s)).await.map(drop)
}

/// The place of a file that is coming.
pub(crate) fn arriving(key: String, name: String, remove: impl Fn() + Clone + 'static) -> impl IntoElement {
    let coming = untracked(|| self::coming(&key));
    let said = {
        let (name, failed) = (name.clone(), coming.as_ref().map(|c| c.failed));
        move || {
            SharedString::from(match failed {
                Some(failed) => match failed.get() {
                    why if why.is_empty() => format!("Uploading {name}…"),
                    why => why,
                },
                None => format!("{name} is uploading from another device. If it never arrives, remove it."),
            })
        }
    };
    let failed = coming.as_ref().map(|c| c.failed);
    let bad = move || failed.is_none_or(|f| f.with(|f| !f.is_empty()));
    view()
        .flex_row()
        .flex_wrap()
        .items_center()
        .gap(px(10.0))
        .my(px(3.0))
        .p(px(10.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(|| theme().border)
        .child(coming.and_then(|c| c.picture).map(|data| {
            image(data).object_fit(ResizeMode::Cover).size(px(44.0)).rounded(px(5.0)).opacity(0.5_f32)
        }))
        .child(text(said).text_size(px(13.0)).flex_1().min_w(px(160.0)).text_color(move || {
            if failed.is_some_and(|f| f.with(|f| !f.is_empty())) { theme().destructive } else { theme().muted_foreground }
        }))
        .child(failed.map(|_| when(bad, move || {
            let key = key.clone();
            quiet("Retry", move || send(&key))
        })))
        .child(when(bad, move || quiet("Remove", remove.clone())))
}

/// The files of `event`, put at `place` or else where the caret is.
pub(crate) fn dropped(paper: &Paper, event: &FileDropEvent, place: Option<(usize, Side)>) {
    let mut files: Vec<File> =
        event.files.iter().map(|f| (f.name.clone(), f.mime.clone(), f.data.bytes().to_vec())).collect();
    read_uris(&event.uris, &mut files, paper.trouble);
    match place {
        Some((at, side)) => add_at(paper, files, at, if side == Side::Inside { Side::Below } else { side }),
        None => add_here(paper, files),
    }
}

/// Reads the files at `uris` (`file:` addresses) into `files`.
#[cfg_attr(target_family = "wasm", allow(unused_variables))]
pub(crate) fn read_uris(uris: &[String], files: &mut Vec<File>, trouble: Signal<String>) {
    #[cfg(not(target_family = "wasm"))]
    for uri in uris {
        let Ok(path) = url::Url::parse(uri).map_err(drop).and_then(|u| u.to_file_path()) else { continue };
        match roostr_files::read_path(&path) {
            Ok(file) => files.push((file.name, file.mime, file.bytes)),
            Err(why) => drop(trouble.try_set(add_failure_text(&why, &path.to_string_lossy()))),
        }
    }
}

/// Takes the block of the file `key` away.
pub(crate) fn forget(session: &nsh_base::rich_editor::view::EditorSession, key: &str) {
    change(session, |tr| find(tr.doc(), key).is_some_and(|(at, _)| insert::remove(tr, &[at])));
    global::<All>().update(|all| {
        all.0.remove(key);
    });
}
