//! A page's blocks as a rich-editor document, and back.
//!
//! Every block is a `block` node carrying the block's id: its body (a `line`, a `code`, or a
//! `sealed` node), then its children as nested `block`s. A block the text editor does not edit
//! (a table, a file, a bookmark, a kind this version doesn't know) is `sealed`: the node holds
//! that block and everything under it as they are, so they come back unchanged. Columns are a
//! `row` of `column`s, and a table's cells are lines in a `table`, so all their text is edited
//! as the rest is.
//!
//! Saving never rewrites a page. [`diff`] compares what the document said when it was loaded
//! with what it says now, both read by [`read`], and answers only the edits between them. What
//! the document leaves out (the chat's envelope, mailbox internals) is in neither, so no edit
//! can name it.

pub mod clip;
pub mod columns;
mod diff;
pub mod insert;
pub mod keys;
pub mod picks;
mod read;
mod schema;
pub mod table;
mod write;

pub use columns::{adopted, give_ids, renamed};
pub use diff::diff;
pub use read::{Fresh, Page, moved, read};
pub use schema::schema;
pub use write::to_doc;

use roostr_core::types::Block;

/// Root blocks that are not the page's body: the chat and the mailbox live in the same object.
pub fn is_internal(block: &Block) -> bool {
    block.content.custom.as_ref().is_some_and(|c| {
        matches!(
            c.content_type.as_str(),
            "discussion" | "agent_message" | "message_delivery" | "message_processing"
        )
    })
}

/// The loaded page as the document reads back: what [`diff`] compares an edited one against.
pub fn baseline(blocks: &[Block]) -> Page {
    let known = blocks.iter().map(|b| b.id.clone()).collect();
    read(&to_doc(blocks), &known, &mut || {
        unreachable!("a loaded block has its id")
    })
}
