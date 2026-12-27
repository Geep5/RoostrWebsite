//! What the host offers the layout.

use std::rc::Rc;

use crate::State;

/// The host's "sync now" (`resume` of a replica: reconnect every relay and
/// catch up), in [`State::sync_now`].
#[derive(Clone)]
pub struct SyncNow(pub Rc<dyn Fn(&mut State)>);
