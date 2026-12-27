//! What the data view hands every record view.

use roostr_core::{Object, RelationDef, State};
use serde_json::Value as Json;

use crate::config::{self, OptionOrders, SortRule};
use crate::query::{DataViewKind, table_body};

/// A record view's inputs: the query, the view's sorts, the collection's
/// member order while no view sort overrides it, and the view object's
/// `updatedAt` (gallery/kanban/calendar reload when it moves).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct ViewInput {
    pub body: Option<Json>,
    pub sorts: Vec<SortRule>,
    /// What a sort by a select goes by.
    pub orders: OptionOrders,
    /// A collection without view sorts: its rows show in this (member) order.
    pub members: Option<Vec<String>>,
    pub updated_at: i64,
}

impl ViewInput {
    /// What `object` asks for as it is set ([`crate::view::shown`] for a view of it that isn't
    /// the first), narrowed to `search`.
    pub fn new(object: &Object, kind: DataViewKind, search: &str, relations: &[RelationDef], s: &State) -> Self {
        let sorts = config::view_sorts(&object.fields);
        let members = (kind == DataViewKind::Collection && sorts.is_empty())
            .then(|| config::member_ids(&object.fields));
        Self {
            body: table_body(s, object, kind, search, relations),
            sorts,
            orders: config::option_orders(relations),
            members,
            updated_at: object.updated_at,
        }
    }

    /// Put `rows` in the collection's member order, when it orders them.
    pub fn order(&self, rows: &mut [roostr_core::QueryRow]) {
        if let Some(members) = &self.members {
            roostr_core::collection::sort_by_members(rows, members);
        }
    }
}
