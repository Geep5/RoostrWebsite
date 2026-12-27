//! Exchanges: messages objects send each other, each exchange a thread of its own on every
//! object in it. What a thread is, how far a message got, and who hears an answer.

use std::collections::BTreeSet;

use roostr_core::{AgentEndpoint, AgentMessage, MailboxEntry, Object, Store};
use uuid::Uuid;

use crate::chat::{ChatMessage, DISCUSSION, is_legacy_exchange, reply_recipients, unique_endpoints};
use crate::live::now_ms;
use crate::threads::endpoint_name;

/// What one of an object's threads is.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Thread {
    /// Between objects: an answer goes to everyone in it. The object's one chat is not, even
    /// though it shows such messages.
    pub exchange: bool,
    /// A shared thread from before each object had its own copy: history only.
    pub legacy: bool,
    pub closed: bool,
    pub read_only: bool,
    pub title: String,
    pub members: Vec<AgentEndpoint>,
    /// Who took part, where no message says it (`members` is empty).
    pub participants: Vec<String>,
}

impl Thread {
    /// The thread `root` of `object`, whose messages are `messages`.
    pub fn of(object: &Object, root: &str, messages: &[ChatMessage]) -> Self {
        let conversation = object.conversations.iter().flatten().find(|c| c.id == root);
        let mail = || messages.iter().filter_map(|m| m.mailbox.as_ref()).map(|e| &e.message);
        let legacy = is_legacy_exchange(object, root);
        let exchange = root != DISCUSSION
            && (legacy || conversation.is_some_and(|c| c.kind == "a2a") || mail().next().is_some());
        let closed = conversation.is_some_and(|c| c.closed);
        let title = conversation
            .map(|c| c.title.as_str())
            .filter(|t| !t.is_empty())
            .or_else(|| mail().next().map(|m| m.title.as_str()).filter(|t| !t.is_empty()))
            .unwrap_or("Exchange");
        Thread {
            exchange,
            legacy,
            closed,
            read_only: legacy
                || (exchange && closed)
                || (root != DISCUSSION && conversation.is_none() && messages.is_empty()),
            title: title.to_string(),
            members: unique_endpoints(mail().flat_map(|m| std::iter::once(&m.sender).chain(&m.recipients))),
            participants: conversation.map(|c| c.participants.clone()).unwrap_or_default(),
        }
    }
}

/// How far a message between objects got, while that is worth saying.
#[derive(Clone, Debug, PartialEq)]
pub enum Standing {
    NotDelivered { to: AgentEndpoint, why: String },
    Failed(String),
    Held(String),
    WaitsForApproval,
    Sending,
    /// On these agents.
    WaitsFor(Vec<String>),
}

impl Standing {
    /// What the copy of a message on `object_id` says of it.
    pub fn of(entry: &MailboxEntry, object_id: &str) -> Option<Self> {
        let delivery = |status: &str| entry.deliveries.iter().find(|d| entry.outgoing && d.status == status);
        if let Some(failed) = delivery("failed") {
            return Some(Self::NotDelivered { to: failed.recipient.clone(), why: failed.error.clone() });
        }
        let message = &entry.message;
        let mine = |r: &AgentEndpoint| r.object_id == object_id && !r.agent_id.is_empty();
        let work = entry.incoming && (!message.operation.is_empty() || message.recipients.iter().any(mine));
        let status = if work { entry.processing.status.as_str() } else { "" };
        match status {
            "failed" => return Some(Self::Failed(entry.processing.error.clone())),
            "held" => return Some(Self::Held(entry.processing.error.clone())),
            "awaiting_approval" => return Some(Self::WaitsForApproval),
            _ => {}
        }
        if delivery("pending").is_some() {
            return Some(Self::Sending);
        }
        matches!(status, "pending" | "processing").then(|| {
            let agents = message.recipients.iter().map(|r| r.agent_id.clone());
            Self::WaitsFor(agents.filter(|id| !id.is_empty()).collect())
        })
    }

    /// Whether it needs someone to look at it.
    pub fn bad(&self) -> bool {
        matches!(self, Self::NotDelivered { .. } | Self::Failed(_) | Self::Held(_))
    }

    /// What `api::mailbox::retry` takes to try again: the stage, and the object it goes to.
    pub fn retry(&self) -> Option<(&'static str, Option<&str>)> {
        match self {
            Self::NotDelivered { to, .. } => Some(("delivery", Some(&to.object_id))),
            Self::Failed(_) => Some(("processing", None)),
            _ => None,
        }
    }

    /// It in words, on the page of `object`.
    pub fn line(&self, object: Option<&Object>, store: &Store) -> String {
        let because = |line: String, why: &str| if why.is_empty() { line } else { format!("{line} · {why}") };
        match self {
            Self::NotDelivered { to, why } => {
                because(format!("Not delivered to {}", member_name(to, object, store)), why)
            }
            Self::Failed(why) => because("Failed".into(), why),
            Self::Held(why) => because("On hold".into(), why),
            Self::WaitsForApproval => "Waiting for approval on the serving computer".into(),
            Self::Sending => "Sending…".into(),
            Self::WaitsFor(agents) => {
                let name = |id: &String| {
                    let known = store.agent(id).map(|a| a.name.as_str()).filter(|n| !n.is_empty());
                    known.unwrap_or("the agent").to_string()
                };
                format!("Waiting for {}…", agents.iter().map(name).collect::<Vec<_>>().join(", "))
            }
        }
    }
}

/// Someone in an exchange, as the page of `object` names them.
pub fn member_name(endpoint: &AgentEndpoint, object: Option<&Object>, store: &Store) -> String {
    let Some(object) = object.filter(|o| o.id == endpoint.object_id) else {
        return endpoint_name(store, endpoint);
    };
    let name = if object.name().is_empty() { "This object" } else { object.name() };
    match store.agent(&endpoint.agent_id).map(|a| a.name.as_str()) {
        Some(agent) if !agent.is_empty() && agent != name => format!("{name} · {agent}"),
        _ => name.to_string(),
    }
}

fn person_on(object_id: &str) -> AgentEndpoint {
    AgentEndpoint { object_id: object_id.to_string(), agent_id: String::new() }
}

/// Who hears an answer to `message` written by a person on `object_id`: everyone in it, or
/// only `private`, an object's id ("" for everyone).
pub fn audience(message: &AgentMessage, object_id: &str, private: &str) -> Vec<AgentEndpoint> {
    let mut to = reply_recipients(message, &person_on(object_id));
    to.retain(|e| private.is_empty() || e.object_id == private);
    to
}

/// Whom a private answer to `message` goes to: its sender, unless that is `object_id` itself.
pub fn private_to<'a>(message: &'a AgentMessage, object_id: &str) -> Option<&'a str> {
    let sender = message.sender.object_id.as_str();
    (!sender.is_empty() && sender != object_id).then_some(sender)
}

/// A person's answer in an exchange.
pub struct Answer<'a> {
    pub to: &'a AgentMessage,
    /// The object it is written on.
    pub from: &'a str,
    /// The exchange's title.
    pub title: &'a str,
    /// The one object that hears it, "" for everyone. A private answer opens an exchange of
    /// its own.
    pub private: &'a str,
    /// Agents tagged in the text hear it too.
    pub tagged: &'a [AgentEndpoint],
    pub text: String,
    /// Ask the agents who hear it to answer.
    pub ask: bool,
}

impl Answer<'_> {
    /// The message to send. `unsent`, the one that failed before, goes again as itself while it
    /// still says the same: it may have arrived after all, and must not arrive twice.
    pub fn message(self, unsent: Option<&AgentMessage>) -> AgentMessage {
        let audience = audience(self.to, self.from, self.private);
        let recipients = unique_endpoints(audience.iter().chain(self.tagged));
        let (exchange_id, title) = match self.private {
            "" => (self.to.exchange_id.clone(), self.title.to_string()),
            _ => (Uuid::new_v4().to_string(), format!("Private: {}", self.title)),
        };
        let same = unsent.filter(|p| {
            p.text == self.text
                && p.reply_to == self.to.id
                && p.title == title
                && p.request_reply == self.ask
                && p.recipients == recipients
        });
        if let Some(same) = same {
            return same.clone();
        }
        AgentMessage {
            id: Uuid::new_v4().to_string(),
            exchange_id,
            sender: person_on(self.from),
            recipients,
            text: self.text,
            reply_to: self.to.id.clone(),
            sent_at: now_ms(),
            title,
            request_reply: self.ask,
            ..AgentMessage::default()
        }
    }
}

/// The exchanges `object` holds, by thread, the ones it has only as old history too.
pub fn exchanges(object: &Object) -> Vec<String> {
    let old = object.conversations.iter().flatten().filter(|c| c.kind == "a2a").map(|c| c.id.clone());
    let own = object.mailbox.iter().flatten().map(|e| e.thread_id.clone());
    let all: BTreeSet<String> = old.chain(own).filter(|id| id != DISCUSSION).collect();
    all.into_iter().collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::{Conversation, MessageDelivery, MessageProcessing};

    fn end(object: &str, agent: &str) -> AgentEndpoint {
        AgentEndpoint { object_id: object.into(), agent_id: agent.into() }
    }

    /// Asked on "desk" by its agent, of the agent on "home" and of whoever is on "attic".
    fn asked() -> AgentMessage {
        AgentMessage {
            id: "m1".into(),
            exchange_id: "x1".into(),
            sender: end("desk", "dora"),
            recipients: vec![end("home", "hal"), end("attic", "")],
            text: "Look?".into(),
            title: "Plan".into(),
            ..AgentMessage::default()
        }
    }

    fn entry(incoming: bool, status: &str, error: &str) -> MailboxEntry {
        MailboxEntry {
            message: asked(),
            thread_id: "t1".into(),
            incoming,
            outgoing: !incoming,
            processing: MessageProcessing { status: status.into(), error: error.into(), ..Default::default() },
            ..MailboxEntry::default()
        }
    }

    #[test]
    fn a_message_says_how_far_it_got() {
        let mut store = roostr_core::State::unopened().store;
        store.agents = vec![roostr_core::store::AgentRef {
            id: "hal".into(),
            name: "Hal".into(),
            icon: String::new(),
            channel: String::new(),
            chat_color: String::new(),
            served_by: String::new(),
        }];
        let says = |e: &MailboxEntry, on: &str| Standing::of(e, on).map(|s| s.line(None, &store));
        assert_eq!(says(&entry(true, "pending", ""), "home").as_deref(), Some("Waiting for Hal…"));
        assert_eq!(says(&entry(true, "processing", ""), "home").as_deref(), Some("Waiting for Hal…"));
        assert_eq!(says(&entry(true, "held", "no key"), "home").as_deref(), Some("On hold · no key"));
        assert_eq!(
            says(&entry(true, "awaiting_approval", ""), "home").as_deref(),
            Some("Waiting for approval on the serving computer")
        );
        assert_eq!(says(&entry(true, "processed", ""), "home"), None);
        // No agent of the attic was asked: nothing is waited for there.
        assert_eq!(says(&entry(true, "pending", ""), "attic"), None);

        let sent = |status: &str| MailboxEntry {
            deliveries: vec![MessageDelivery {
                recipient: end("home", "hal"),
                status: status.into(),
                error: if status == "failed" { "asleep".into() } else { String::new() },
                at: 1,
            }],
            ..entry(false, "", "")
        };
        assert_eq!(says(&sent("pending"), "desk").as_deref(), Some("Sending…"));
        assert_eq!(says(&sent("failed"), "desk").as_deref(), Some("Not delivered to home · Hal · asleep"));
        assert_eq!(says(&sent("delivered"), "desk"), None);
        let again = Standing::of(&sent("failed"), "desk").expect("a standing");
        assert_eq!(again.retry(), Some(("delivery", Some("home"))));
        let failed = Standing::of(&entry(true, "failed", ""), "home").expect("a standing");
        assert_eq!(failed.retry(), Some(("processing", None)));
    }

    #[test]
    fn an_answer_goes_to_everyone_and_a_private_one_opens_its_own_exchange() {
        let asked = asked();
        let answer = |private, text: &str| Answer {
            to: &asked,
            from: "home",
            title: "Plan",
            private,
            tagged: &[],
            text: text.into(),
            ask: true,
        };
        let all = answer("", "Yes").message(None);
        // The agent of the page it is written on hears it too, the page itself does not.
        assert_eq!(all.recipients, [end("desk", "dora"), end("home", "hal"), end("attic", "")]);
        assert_eq!((all.exchange_id.as_str(), all.title.as_str(), all.reply_to.as_str()), ("x1", "Plan", "m1"));

        assert_eq!(private_to(&asked, "home"), Some("desk"));
        assert_eq!(private_to(&asked, "desk"), None);
        let one = answer("desk", "Psst").message(None);
        assert_eq!(one.recipients, [end("desk", "dora")]);
        assert_eq!(one.title, "Private: Plan");
        assert_ne!(one.exchange_id, "x1");

        // The same words again are the same message; other words are another.
        assert_eq!(answer("desk", "Psst").message(Some(&one)).id, one.id);
        assert_ne!(answer("desk", "Psst!").message(Some(&one)).id, one.id);
    }

    #[test]
    fn a_thread_knows_what_it_is() {
        let conversation = |id: &str, kind: &str, closed| Conversation {
            id: id.into(),
            kind: kind.into(),
            title: "Plan".into(),
            participants: vec!["dora".into()],
            closed,
            ..Default::default()
        };
        let object = Object {
            id: "home".into(),
            conversations: Some(vec![
                conversation(DISCUSSION, "human", false),
                conversation("t1", "a2a", true),
                conversation("old", "a2a", false),
            ]),
            mailbox: Some(vec![entry(true, "pending", "")]),
            ..Default::default()
        };
        let of = |root: &str| Thread::of(&object, root, &crate::chat::chat_messages(&object, root));
        let chat = of(DISCUSSION);
        assert!(!chat.exchange && !chat.read_only);
        let one = of("t1");
        assert!(one.exchange && one.closed && one.read_only && !one.legacy);
        assert_eq!(one.members, [end("desk", "dora"), end("home", "hal"), end("attic", "")]);
        let old = of("old");
        assert!(old.legacy && old.read_only && old.members.is_empty());
        assert_eq!(exchanges(&object), ["old", "t1"]);
    }
}
