//! Finder: a chat that gets what you say to the right page and agent of the space you're in.
//!
//! The app you type in answers it ([`answer`]), on every device by itself. Each opening starts a
//! new, private session: a `finder_session` object outside every space, so only your own devices
//! hold it. What Finder offers shows as buttons ([`Choice`]); the page it opens, or hands a
//! request to, opens in the app. Holding 🎙 talks instead of typing ([`voice`]).
//!
//! Nothing here draws: a view shows [`shown`] and calls the functions beside it.

mod answer;
mod claude;
#[cfg(any(test, feature = "fake"))]
pub mod fake;
pub mod pages;
#[cfg(test)]
mod tests;
pub mod voice;

use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use anyhow::anyhow;
use futures::future::{Either, select};
use roostr_chat::chat::object_chat_messages;
use roostr_chat::live::now_ms;
use roostr_core::nav::{Route, navigate};
use roostr_core::relations::current_space_id;
use roostr_core::types::{Fields, Value};
use roostr_core::{State, api};
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use pages::{SESSION_TYPE, finder_id};

/// Sessions older than this are removed when Finder first opens.
const SESSION_TTL_MS: i64 = 7 * 86_400_000;
/// How long a new session may take before Finder says it couldn't start.
const START_WAIT: Duration = Duration::from_secs(20);

/// A button under Finder's message.
#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Choice {
    pub id: String,
    pub name: String,
    pub kind: Kind,
    #[serde(default, rename = "type", skip_serializing_if = "String::is_empty")]
    pub type_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub icon: String,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// A page the request may belong on.
    #[default]
    Page,
    /// A new page for it.
    New,
    /// A page to open, offered without a model.
    Open,
    /// Yes, hand it over.
    Do,
    /// Another agent than the one named.
    PickAgent,
    Agent,
}

impl Choice {
    /// What kind of page it is, as a card says it: "Query", "Meeting note".
    pub fn type_name(&self) -> String {
        let name = self.type_key.replace('_', " ");
        let mut letters = name.chars();
        match letters.next() {
            Some(first) => first.to_uppercase().chain(letters).collect(),
            None => name,
        }
    }
}

/// Finder in this window.
pub struct Finder {
    open: bool,
    chat: Chat,
    /// What went wrong last, until the next thing asked.
    trouble: String,
    /// Old sessions were cleared this run.
    swept: bool,
    voice: voice::Voice,
    /// Where Claude answers.
    pub(crate) claude: String,
    /// How a line to the voice service is opened.
    pub(crate) line: voice::OpenLine,
}

impl Default for Finder {
    fn default() -> Self {
        Self {
            open: false,
            chat: Chat::None,
            trouble: String::new(),
            swept: false,
            voice: voice::Voice::default(),
            claude: claude::URL.to_string(),
            line: Rc::new(voice::open_line),
        }
    }
}

enum Chat {
    None,
    Starting,
    Failed { space: String, why: String },
    Open(Session),
}

/// The session shown, and what of it this window has acted on.
struct Session {
    id: String,
    space: String,
    /// The last hand-off (its JSON) whose page this window opened.
    opened: String,
    /// The buttons (their JSON) a tap answered: hidden until Finder offers others.
    tapped: String,
    /// The person's message answered last: each is answered once.
    answered: String,
    /// The person's messages the voice wrote down: answered only when it hands them over.
    spoken: HashSet<String>,
    /// Lines of the voice's on their way to the chat.
    posting: usize,
    /// Finder is working on an answer.
    busy: bool,
    /// Held by the answer being worked on: one at a time.
    turn: Rc<futures::lock::Mutex<()>>,
}

impl Finder {
    /// The session `id`, while it is the one shown.
    fn session(&mut self, id: &str) -> Option<&mut Session> {
        match &mut self.chat {
            Chat::Open(session) if session.id == id => Some(session),
            _ => None,
        }
    }

    /// The session shown: its id and its space.
    fn here(&self) -> Option<(String, String)> {
        match &self.chat {
            Chat::Open(session) => Some((session.id.clone(), session.space.clone())),
            _ => None,
        }
    }
}

/// What a view shows of an open Finder.
#[derive(Clone, Debug, PartialEq)]
pub struct Shown {
    pub title: String,
    pub stage: Stage,
    /// Finder is working on an answer.
    pub thinking: bool,
    pub choices: Vec<Choice>,
    pub trouble: String,
    /// The talk button is held.
    pub held: bool,
    /// What the voice hears, says or waits for; empty while it is off.
    pub voice: String,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Stage {
    Starting,
    /// No session could be made, and why; [`new_chat`] tries again.
    Failed(String),
    /// The session's object, whose chat it is.
    Open(String),
}

/// Keeps the session in step with the panel. Call once on a new [`State`].
pub fn register(s: &mut State) {
    s.on_poll(follow);
}

pub fn is_open(s: &State) -> bool {
    s.get::<Finder>().is_some_and(|f| f.open)
}

/// Opens Finder, on a new session, or closes it.
pub fn set_open(s: &mut State, open: bool) {
    if is_open(s) == open {
        return;
    }
    voice::stop(s);
    let f = s.slot::<Finder>();
    f.open = open;
    f.trouble.clear();
    f.chat = Chat::None;
}

/// Starts over: a new session for the space shown.
pub fn new_chat(s: &mut State) {
    voice::stop(s);
    let space = current_space_id(s);
    let f = s.slot::<Finder>();
    if matches!(f.chat, Chat::Starting) {
        return;
    }
    f.trouble.clear();
    f.chat = Chat::Starting;
    if !std::mem::replace(&mut f.swept, true) {
        sweep(s);
    }
    let fields: Fields = [("finder_space".to_string(), Value::string(&space))].into();
    let made = api::note::create("Finder", Some(SESSION_TYPE), Some(fields), s);
    let wait = s.rt.timer(START_WAIT);
    s.rt.spawn(async move |cx| {
        // A store still loading answers no write: say so after a while (it may still land).
        let made = match select(made, wait).await {
            Either::Left((made, _)) => made,
            Either::Right(_) => Err(anyhow!(
                "Roostr on this device hasn't answered in {} s. It may still be loading your spaces.",
                START_WAIT.as_secs()
            )),
        };
        cx.update(move |s| {
            let f = s.slot::<Finder>();
            if !matches!(f.chat, Chat::Starting) {
                return;
            }
            f.chat = match made {
                Ok(id) => Chat::Open(Session {
                    id: id.clone(),
                    space,
                    opened: String::new(),
                    tapped: String::new(),
                    answered: String::new(),
                    spoken: HashSet::new(),
                    posting: 0,
                    busy: false,
                    turn: Rc::default(),
                }),
                Err(why) => Chat::Failed { space, why: format!("{why:#}") },
            };
            if let Some((id, _)) = f.here() {
                s.store.ensure_object(&id);
            }
        });
    })
    .detach();
}

/// Removes this person's sessions older than a week.
fn sweep(s: &mut State) {
    let rows = api::query_all(json!({ "type": SESSION_TYPE }), s);
    s.rt.spawn(async move |cx| {
        let cutoff = now_ms() - SESSION_TTL_MS;
        for old in rows.await?.into_iter().filter(|r| r.updated_at < cutoff) {
            mutate(&cx, "delete", json!({ "object_id": old.id })).await?;
        }
        anyhow::Ok(())
    })
    .detach_and_log_err(&s.rt);
}

/// After every poll: a session for the space shown, an answer to what was typed, and the page of
/// a new hand-off opened. True when it changed what shows.
fn follow(s: &mut State) -> bool {
    if !is_open(s) {
        return false;
    }
    let space = current_space_id(s);
    if space.is_empty() {
        return false;
    }
    let id = match &s.slot::<Finder>().chat {
        Chat::Starting => return false,
        Chat::Failed { space: of, .. } if *of == space => return false,
        Chat::Open(session) if session.space == space => session.id.clone(),
        _ => {
            new_chat(s);
            return true;
        }
    };
    let Some(object) = s.store.object(&id) else {
        return false;
    };
    let finder = finder_id(&space);
    let newest = object_chat_messages(&object).into_iter().rfind(|m| m.author != finder);
    let handoff = object.field_str("finder_handoff");
    let Some(session) = s.slot::<Finder>().session(&id) else {
        return false;
    };
    let asked = newest.filter(|m| {
        !session.busy
            && session.posting == 0
            && session.answered != m.id
            && !session.spoken.contains(&m.id)
    });
    let opens = !handoff.is_empty() && session.opened != handoff;
    if opens {
        session.opened = handoff.to_string();
    }
    let answers = asked.is_some();
    if let Some(asked) = asked {
        session.answered = asked.id;
        session.busy = true;
        s.rt.spawn(async move |cx| {
            answer::answer(&cx, &id, &space).await;
        })
        .detach();
    }
    if opens {
        let page = serde_json::from_str::<Json>(handoff).unwrap_or_default();
        if let Some(page) = page["page"].as_str() {
            navigate(Route::Object(page.to_string()), s);
        }
    }
    answers || opens
}

/// Presses a button Finder offered: its name goes to the chat as the person's answer.
pub fn choose(s: &mut State, choice: &Choice) {
    let Some((id, _)) = s.slot::<Finder>().here() else {
        return;
    };
    let offered = options(s, &id).to_string();
    let f = s.slot::<Finder>();
    f.trouble.clear();
    if let Some(session) = f.session(&id) {
        session.tapped = offered;
    }
    let post = api::chat::post(&id, &choice.name, "", "", &[], s);
    s.rt.spawn(async move |cx| {
        if let Err(why) = post.await {
            cx.update(|s| {
                let f = s.slot::<Finder>();
                if let Some(session) = f.session(&id) {
                    session.tapped.clear();
                    f.trouble = format!("Not sent: {why:#}");
                }
            });
        }
    })
    .detach();
}

/// The buttons on a session's object, as JSON.
fn options(s: &State, id: &str) -> String {
    let object = s.store.object(id);
    object.map(|o| o.field_str("finder_options").to_string()).unwrap_or_default()
}

/// What to show, while Finder is open.
pub fn shown(s: &State) -> Option<Shown> {
    let f = s.get::<Finder>().filter(|f| f.open)?;
    let space = s.store.space(&current_space_id(s)).map(|c| c.name.as_str());
    let mut shown = Shown {
        title: match space {
            Some(name) if !name.is_empty() => format!("Finder · {name}"),
            _ => "Finder".to_string(),
        },
        stage: Stage::Starting,
        thinking: false,
        choices: Vec::new(),
        trouble: f.trouble.clone(),
        held: f.voice.talk.held,
        voice: String::new(),
    };
    match &f.chat {
        Chat::None | Chat::Starting => {}
        Chat::Failed { why, .. } => shown.stage = Stage::Failed(why.clone()),
        Chat::Open(session) => {
            shown.stage = Stage::Open(session.id.clone());
            shown.thinking = session.busy;
            let offered = options(s, &session.id);
            if !session.busy && session.tapped != offered {
                shown.choices = serde_json::from_str(&offered).unwrap_or_default();
            }
        }
    }
    match &f.voice.talk.phase {
        voice::Phase::Failed(why) => shown.trouble = why.clone(),
        _ => shown.voice = f.voice.talk.line(),
    }
    Some(shown)
}

/// `api::mutate` from async code.
async fn mutate(
    cx: &roostr_rt::AsyncCx<State>,
    action: &str,
    params: Json,
) -> anyhow::Result<roostr_core::JsonMap> {
    let params = serde_json::from_value(params)?;
    cx.update(|s| api::mutate(action, params, s)).await
}
