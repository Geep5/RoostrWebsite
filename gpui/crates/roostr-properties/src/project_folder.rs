//! Under an agent's Project folder (`ProjectFolder.svelte`): Choose… opens
//! the macOS folder window through this computer's harness (offered only
//! when this computer is the agent's Served by, since the folder must exist
//! there) and shows the folder as that computer sees it.

use std::collections::HashMap;
use std::rc::Rc;

use roostr_core::State;
use roostr_core::create::this_machine_id;
use roostr_core::types::field_str;
use roostr_ui::{Alert, KitSize, Theme, outline_button, radius, ty};
use rune::{Cx, El, col, text};
use roostr_props::folder::{self, folder_computer};

use crate::widgets::later;

/// One object's Project folder controls (GPUI's `ProjectFolder` entity).
#[derive(Default)]
struct FolderState {
    /// This window's computer.
    here: String,
    picking: bool,
    /// (ok, text)
    status: Option<(bool, String)>,
    /// The path the status is for.
    checked: String,
}

#[derive(Default)]
struct Folders(HashMap<String, FolderState>);

/// Opens `object_id`'s Project folder controls afresh (as GPUI made a new
/// view per open): learns this computer's machine id.
pub(crate) fn open_project_folder(s: &mut State, object_id: &str) {
    s.slot::<Folders>()
        .0
        .insert(object_id.to_string(), FolderState::default());
    let here = this_machine_id(s);
    let id = object_id.to_string();
    s.rt.spawn(async move |cx| {
        let here = here.await;
        cx.update(|s| {
            if let Some(f) = s.slot::<Folders>().0.get_mut(&id) {
                f.here = here;
            }
        });
    })
    .detach();
}

/// Drops `object_id`'s Project folder state.
pub(crate) fn forget(s: &mut State, object_id: &str) {
    s.slot::<Folders>().0.remove(object_id);
}

/// Asks this computer's harness how it sees `path`; a later path wins.
fn check(s: &mut State, id: &str, path: String) {
    let Some(f) = s.slot::<Folders>().0.get_mut(id) else {
        return;
    };
    if f.checked == path {
        return;
    }
    f.checked = path.clone();
    f.status = None;
    let task = folder::check(&path, s);
    let id = id.to_string();
    s.rt.spawn(async move |cx| {
        let Ok(r) = task.await else { return };
        cx.update(|s| {
            let Some(f) = s.slot::<Folders>().0.get_mut(&id) else {
                return;
            };
            if f.checked != path {
                return;
            }
            f.status = Some(r);
        });
    })
    .detach();
}

/// Forgets the status when the folder isn't checked here.
fn uncheck(s: &mut State, id: &str) {
    if let Some(f) = s.slot::<Folders>().0.get_mut(id) {
        f.checked.clear();
        f.status = None;
    }
}

/// Opens the macOS folder window through the harness; the picked path goes to `on_save`.
fn choose(s: &mut State, id: &str, on_save: Rc<dyn Fn(&mut State, String)>) {
    let task = folder::choose(s);
    let Some(f) = s.slot::<Folders>().0.get_mut(id) else {
        return;
    };
    f.picking = true;
    let id = id.to_string();
    s.rt.spawn(async move |cx| {
        let result = task.await;
        cx.update(|s| {
            let Some(f) = s.slot::<Folders>().0.get_mut(&id) else {
                return;
            };
            f.picking = false;
            match result {
                Ok(Some(path)) => on_save(s, path),
                Ok(None) => {}
                Err(e) => f.status = Some((false, e.to_string())),
            }
        });
    })
    .detach();
}

/// A muted 12px explanatory note.
fn folder_note(t: &Theme, line: &'static str) -> El {
    text(line)
        .font(ty::ui(12.0).lh(12.0 * 1.4))
        .color(t.muted)
        .wrap()
}

/// The controls under `object_id`'s Project folder value; a picked folder goes to `on_save`.
pub(crate) fn project_folder(
    s: &State,
    _cx: &mut Cx<State>,
    t: &Theme,
    _layer: &mut Vec<El>,
    object_id: &str,
    on_save: Rc<dyn Fn(&mut State, String)>,
) -> El {
    let Some(object) = s.store.object(object_id) else {
        return col();
    };
    let id = object_id.to_string();
    let Some(me) = s.get::<Folders>().and_then(|f| f.0.get(object_id)) else {
        later(s, move |s| {
            if !s.slot::<Folders>().0.contains_key(&id) {
                open_project_folder(s, &id);
            }
        });
        return col();
    };
    // The computer the folder must be on: the agent's own, or for any
    // other object the computer its agents run on.
    let served_by = folder_computer(&object, s);
    let is_agent = object.type_key == "agent";
    let path = field_str(&object.fields, "repo_path").trim().to_string();
    let local = !me.here.is_empty() && me.here == served_by;
    if !local || path.is_empty() {
        if !me.checked.is_empty() || me.status.is_some() {
            later(s, move |s| uncheck(s, &id));
        }
    } else if me.checked != path {
        later(s, move |s| check(s, &id, path));
    }
    let picking = me.picking;
    let mut root = col().gap(6.0).mt(8.0);
    root = root.child(if local {
        // Greyed and inert while the macOS folder window is open.
        let id = object_id.to_string();
        roostr_ui::disabled(
            outline_button(
                "choose",
                if picking {
                    "Choose in the window that opened…"
                } else {
                    "Choose…"
                },
            )
            .radius(radius::SM)
            .px(10.0)
            .py(4.0),
            picking,
        )
        .on_press(move |s: &mut State| {
            if !picking {
                choose(s, &id, on_save.clone())
            }
        })
        .build(t)
        .self_start()
    } else {
        folder_note(t, folder::where_note(is_agent, !served_by.is_empty()))
    });
    if let Some((ok, line)) = me.status.clone() {
        root = root.child(
            if ok {
                Alert::success("folder-status", line)
            } else {
                Alert::error("folder-status", line)
            }
            .size(KitSize::XSmall)
            .build(t),
        );
    }
    root.child(folder_note(t, folder::about(is_agent)))
}
