//! An object's chat as data: one timeline of the human discussion and every agent exchange,
//! the reactions folded onto its messages, who a message can address, unsent drafts, and an
//! agent's live progress on a reply. Nothing here draws.

pub mod chat;
pub mod compose;
pub mod drafts;
pub mod exchange;
pub mod live;
pub mod presence;
pub mod reactions;
pub mod threads;
