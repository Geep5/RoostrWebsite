//! Finder's voice: hold the button and talk. OpenAI's Live voice answers at once and hands real
//! work back; Finder does it in its chat, and the voice says the result. Both sides are kept as
//! messages: each finished turn of the person's as theirs, each of the voice's as Finder's. The
//! space's OpenAI login pays (Settings › OpenAI); the Finder agent's Voice property picks the voice.
//!
//! The rules are [`talk`], the service's messages [`wire`]; a [`Line`] is the sound and the
//! connection, one for the Mac and iPhone (`native`) and one for the browser (`web`).

#[cfg(not(target_family = "wasm"))]
mod native;
mod talk;
#[cfg(target_family = "wasm")]
mod web;
mod wire;

#[cfg(not(target_family = "wasm"))]
use native as platform;
#[cfg(target_family = "wasm")]
use web as platform;

use std::rc::Rc;

use anyhow::{Result, ensure};
use futures::channel::mpsc::UnboundedReceiver;
use futures::future::{FutureExt as _, Shared};
use futures::StreamExt as _;
use roostr_chat::chat::object_chat_messages;
use roostr_core::{State, api};
use roostr_rt::{AsyncCx, Task};
use serde_json::{Value as Json, json};

pub use platform::open_line;
pub use talk::{Event, Phase};
use talk::{Input, Job, Talk};

use crate::pages::{finder_id, first_choice};
use crate::{Finder, answer, mutate};

/// A live line to the voice service. Its [`Event`]s come on a channel of their own; dropping it
/// hangs up.
pub trait Line {
    /// Whether the microphone reaches the service.
    fn mic(&self, on: bool);
    fn send(&self, message: Json);
}

pub type Opened = (Box<dyn Line>, UnboundedReceiver<Event>);
/// Opens a line with an OpenAI key and the session to start.
pub type OpenLine = Rc<dyn Fn(&str, Json) -> Result<Opened>>;

#[derive(Default)]
pub(crate) struct Voice {
    pub talk: Talk,
    line: Option<Box<dyn Line>>,
    /// Opens the line and follows its events.
    events: Option<Task<()>>,
    /// Waits for the time [`Talk::next`] names.
    tick: Option<Task<()>>,
    /// The last turn on its way to the chat; the next waits for it.
    written: Option<Shared<Task<()>>>,
}

/// The talk button went down.
pub fn hold(s: &mut State) {
    if s.slot::<Finder>().here().is_some() {
        s.slot::<Finder>().trouble.clear();
        step(s, Input::Hold);
    }
}

pub fn let_go(s: &mut State) {
    step(s, Input::LetGo);
}

/// Ends the talk; what was said so far still reaches the chat.
pub(crate) fn stop(s: &mut State) {
    step(s, Input::Stop);
}

fn step(s: &mut State, input: Input) {
    let now = s.rt.now();
    let Some((chat, space)) = s.slot::<Finder>().here() else {
        return;
    };
    for job in s.slot::<Finder>().voice.talk.step(input, now) {
        perform(s, job, &chat, &space);
    }
    let tick = s.slot::<Finder>().voice.talk.next().map(|at| {
        let wait = s.rt.timer(at.saturating_duration_since(now));
        s.rt.spawn(async move |cx| {
            wait.await;
            cx.update(|s| step(s, Input::Tick));
        })
    });
    s.slot::<Finder>().voice.tick = tick;
}

fn perform(s: &mut State, job: Job, chat: &str, space: &str) {
    let voice = &mut s.slot::<Finder>().voice;
    match job {
        Job::Open => {
            let space = space.to_string();
            let events = s.rt.spawn(async move |cx| follow(cx, space).await);
            s.slot::<Finder>().voice.events = Some(events);
        }
        Job::Mic(on) => {
            if let Some(line) = &voice.line {
                line.mic(on);
            }
        }
        Job::Say { id, words } => {
            if let Some(line) = &voice.line {
                line.send(wire::result(&words, &id));
            }
        }
        Job::HangUp => {
            voice.line = None;
            voice.events = None;
        }
        Job::Write { person, text } => write(s, person, text, chat.to_string(), space),
        Job::Answer(id) => {
            let written = voice.written.clone();
            let (chat, space) = (chat.to_string(), space.to_string());
            s.rt.spawn(async move |cx| {
                if let Some(written) = written {
                    written.await;
                }
                let words = work(&cx, &chat, &space).await;
                cx.update(|s| step(s, Input::Answered { id, words }));
            })
            .detach();
        }
    }
}

/// Opens the line, then takes its events until it closes.
async fn follow(cx: AsyncCx<State>, space: String) {
    let mut events = match open(&cx, &space).await {
        Ok((line, events)) => {
            cx.update(|s| {
                let voice = &mut s.slot::<Finder>().voice;
                line.mic(voice.talk.held);
                voice.line = Some(line);
            });
            events
        }
        Err(why) => {
            return cx.update(|s| {
                step(s, Input::Line(Event::Failed(format!("{why:#}"))));
                step(s, Input::Line(Event::Closed));
            });
        }
    };
    while let Some(event) = events.next().await {
        cx.update(|s| step(s, Input::Line(event)));
        if cx.read(|s| s.get::<Finder>().is_none_or(|f| f.voice.line.is_none())) {
            return;
        }
    }
}

/// A line with the space's OpenAI key, in the Finder agent's voice.
async fn open(cx: &AsyncCx<State>, space: &str) -> Result<Opened> {
    let login = cx.update(|s| s.store.fetch_object(&format!("openai-{space}"))).await;
    let key = login.ok().filter(|o| !o.deleted).map(|o| o.field_str("key_api_key").trim().to_string());
    let key = key.unwrap_or_default();
    ensure!(!key.is_empty(), "Voice needs your OpenAI API key: add it in Settings › OpenAI.");
    let finder = cx.update(|s| s.store.fetch_object(&finder_id(space))).await;
    let voice = finder.map(|a| first_choice(&a.fields, "voice")).unwrap_or_default();
    cx.update(|s| {
        let name = s.store.space(space).map(|c| c.name.clone()).unwrap_or_default();
        let session = wire::session(&instructions(&name), &voice, cfg!(target_family = "wasm"));
        let open = s.slot::<Finder>().line.clone();
        open(&key, session)
    })
}

fn instructions(space: &str) -> String {
    format!(
        "You are Finder, the voice of Roostr's Finder for the {space} space. The person holds a \
         talk button while speaking, so every turn is meant for you. Keep replies very short. \
         You can't see or change Roostr yourself: for anything about their pages, notes, lists, \
         tasks, people or agents - finding, opening, adding, sending something somewhere - \
         delegate, and say only a couple of words like \"On it\" while it works. When the \
         result arrives as commentary, say it naturally and briefly. If it offers choices, read \
         them out and let the person pick by voice, then delegate their pick. Never say \
         something was done unless the result says so."
    )
}

/// Writes a finished turn in the chat, after the one before it.
fn write(s: &mut State, person: bool, text: String, chat: String, space: &str) {
    let f = s.slot::<Finder>();
    if let Some(session) = f.session(&chat) {
        session.posting += 1;
    }
    let before = f.voice.written.take();
    let author = finder_id(space);
    let write = s.rt.spawn(async move |cx| {
        if let Some(before) = before {
            before.await;
        }
        let sent = if person {
            cx.update(|s| api::chat::post(&chat, &text, "", "", &[], s)).await
        } else {
            mutate(&cx, "chat_post", json!({ "object_id": chat, "text": text, "as_author": author })).await
        };
        cx.update(|s| {
            let f = s.slot::<Finder>();
            let Some(session) = f.session(&chat) else {
                return;
            };
            session.posting -= 1;
            match sent {
                // Finder answers it only if the voice hands it over.
                Ok(line) if person => {
                    let id = line.get("id").and_then(Json::as_str).unwrap_or_default();
                    session.spoken.insert(id.to_string());
                }
                Ok(_) => {}
                Err(why) => f.trouble = format!("What was said isn't in the chat: {why:#}"),
            }
        });
    });
    s.slot::<Finder>().voice.written = Some(write.shared());
}

/// The voice handed work over: Finder answers the person's last message. Its answer in words.
async fn work(cx: &AsyncCx<State>, chat: &str, space: &str) -> String {
    let object = cx.update(|s| s.store.fetch_object(chat)).await.ok();
    let finder = finder_id(space);
    let asked = object.and_then(|o| object_chat_messages(&o).into_iter().rfind(|m| m.author != finder));
    let fresh = asked.is_some_and(|asked| {
        cx.update(|s| match s.slot::<Finder>().session(chat) {
            Some(session) if session.answered == asked.id => false,
            Some(session) => {
                session.answered = asked.id;
                true
            }
            None => true,
        })
    });
    if fresh {
        answer::answer(cx, chat, space).await
    } else {
        "I didn't catch that - hold the button and say it again.".to_string()
    }
}
