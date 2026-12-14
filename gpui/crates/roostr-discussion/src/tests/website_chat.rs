//! A 🌐 Website's chat page - what Roostr Ext's side panel frames (`/app/chat/<id>`) - offers
//! every agent of the space to @-tag, though the Website names no agent of its own, and starts
//! untagged: a plain message tags nobody, so the harness hands it to the space agent
//! (harness/src/surfaces.ts websiteAgentFor).

use roostr_core::nav::Route;
use roostr_core::types::Value;

use super::{Harness, Vault, object, post, tagged};
use crate::discussion::Place;

#[test]
fn a_websites_chat_page_offers_every_agent_of_the_space() {
    let mut helper = object("agent-helper", "agent", "Helper");
    helper
        .fields
        .insert("spawn_parent".into(), Value::string("agent-amy"));
    let mut foreign = object("agent-foreign", "agent", "Foreign");
    foreign
        .fields
        .insert("channel".into(), Value::string("sp-2"));
    let vault = Vault::new(
        vec![
            object("space-agent-sp-1", "agent", "Personal Space"),
            object("agent-amy", "agent", "Amy"),
            object("agent-zed", "agent", "Zed"),
            helper,
            foreign,
            object("website-1", "website", "matcherino.com"),
        ],
        "me",
    );
    let mut h = Harness::new(vault.clone(), (390., 844.));
    h.navigate(Route::Chat("website-1".into()));
    assert!(h.has("chat-page"));
    for name in ["Personal Space", "Amy", "Zed"] {
        assert!(
            !tagged(&h, Place::Page, name),
            "{name} isn't tagged up front"
        );
    }

    h.type_text("@");
    assert!(h.has("mention-menu"), "the agents are offered");
    for agent in ["space-agent-sp-1", "agent-amy", "agent-zed"] {
        assert!(
            h.has(&format!("mention-website-1:{agent}")),
            "{agent} is offered"
        );
    }
    // A spawned helper and another space's agent are not.
    assert!(!h.has("mention-website-1:agent-helper"));
    assert!(!h.has("mention-website-1:agent-foreign"));

    // A plain message goes out untagged: the space agent answers it.
    h.clear_field();
    h.send("what is this site?");
    assert_eq!(vault.posts(), [post("website-1", "what is this site?")]);
}
