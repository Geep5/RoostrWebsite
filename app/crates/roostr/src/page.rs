//! An object's page: which one it gets by what it is.

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::pages::{Kind, kind_of};
use roostr_core::store::ObjectSlot;
use roostr_views::query::DataViewKind;

use crate::editor::editor;
use crate::head::head;
use crate::live::{act, computed, later, read};
use crate::property::{property_page, type_settings};
use crate::settings::{hint, quiet};
use crate::table;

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
