//! Finder's voice: hold the 🎙 button and talk. OpenAI's Live voice (`roostr_core::voice`)
//! answers at once and hands real work back to the app; Finder's brain (`finder_answer.rs`)
//! does it in this chat - what you said is posted as your message, Finder's reply and buttons
//! show as usual - and the voice says the result. The space's OpenAI credential pays
//! (Settings › OpenAI); the Finder agent's Voice property picks the voice.

use std::time::Duration;

use futures::StreamExt as _;
use roostr_core::voice::{self, VoiceEvent, VoiceSession, VoiceState};
use roostr_core::{State, api};
use roostr_rt::AsyncCx;

use crate::finder::{self, Finder};
use crate::finder_answer;

/// Let the end of what was said arrive before reading it (delegations carry no task text).
const SETTLE: Duration = Duration::from_millis(800);

/// The voice session of the open Finder chat.
#[derive(Default)]
pub(crate) struct Voice {
    pub session: Option<VoiceSession>,
    /// Connecting, or ready to hear.
    pub ready: bool,
    pub connecting: bool,
    /// The talk button is held.
    pub talking: bool,
    /// What the person has said since the last hand-off, as transcribed.
    pub heard: String,
    /// What the voice is saying now.
    pub said: String,
    /// Why voice can't run (no key, no microphone…), shown in the panel.
    pub error: String,
    /// Bumped by every talk and every reply: the idle close checks it.
    activity: u64,
    started: Option<web_time::Instant>,
}

fn voice(s: &mut State) -> &mut Voice {
    s.slot::<Voice>()
}

/// The talk button went down: start talking, opening the session first if there is none.
pub(crate) fn talk_down(s: &mut State) {
    let v = voice(s);
    v.talking = true;
    v.error.clear();
    v.activity += 1;
    if let Some(session) = &v.session {
        session.talk(true);
        return;
    }
    if v.connecting {
        return;
    }
    let Some((session_id, space)) = s.get::<Finder>().and_then(|f| f.session.clone()) else {
        return;
    };
    voice(s).connecting = true;
    s.rt.spawn(async move |cx| {
        match open(&cx, &space).await {
            Ok((session, rx)) => cx.update(|s| {
                let now = s.rt.now();
                let v = voice(s);
                v.connecting = false;
                v.started = Some(now);
                // Still held: the microphone opens as soon as the session can hear.
                session.talk(v.talking);
                v.session = Some(session);
                s.rt.spawn(async move |cx| follow_events(cx, rx, session_id, space).await)
                    .detach();
            }),
            Err(error) => cx.update(|s| {
                let v = voice(s);
                v.connecting = false;
                v.talking = false;
                v.error = format!("{error:#}");
            }),
        }
    })
    .detach();
}

/// The talk button came up: the turn is over; the session closes after a quiet while.
pub(crate) fn talk_up(s: &mut State) {
    let v = voice(s);
    if !v.talking {
        return;
    }
    v.talking = false;
    v.activity += 1;
    if let Some(session) = &v.session {
        session.talk(false);
    }
    idle_close(s);
}

/// End the voice session (the panel closed, or a new chat began).
pub(crate) fn stop(s: &mut State) {
    let v = voice(s);
    if let Some(session) = v.session.take() {
        session.close();
    }
    *v = Voice::default();
}

/// Close the session once nothing happened for [`voice::IDLE_SECS`], or after
/// [`voice::MAX_SESSION_SECS`] whatever happens.
fn idle_close(s: &mut State) {
    let mark = voice(s).activity;
    let timer = s.rt.timer(Duration::from_secs(voice::IDLE_SECS));
    s.rt.spawn(async move |cx| {
        timer.await;
        cx.update(|s| {
            let now = s.rt.now();
            let v = voice(s);
            let capped = v.started.is_some_and(|t| {
                now.duration_since(t) > Duration::from_secs(voice::MAX_SESSION_SECS)
            });
            if (v.activity == mark || capped) && !v.talking {
                stop(s);
            }
        });
    })
    .detach();
}

/// The space's OpenAI key, the Finder's voice and instructions; then the session.
async fn open(
    cx: &AsyncCx<State>,
    space: &str,
) -> anyhow::Result<(
    VoiceSession,
    futures::channel::mpsc::UnboundedReceiver<VoiceEvent>,
)> {
    let credential = cx
        .update(|s| s.store.fetch_object(&format!("openai-{space}")))
        .await
        .ok()
        .filter(|o| !o.deleted);
    let key = credential
        .as_ref()
        .map(|o| o.field_str("key_api_key").trim().to_string())
        .unwrap_or_default();
    anyhow::ensure!(
        !key.is_empty(),
        "Voice needs your OpenAI API key: add it in Settings › OpenAI."
    );
    let finder_agent = cx
        .update(|s| s.store.fetch_object(&roostr_core::finder::finder_id(space)))
        .await
        .ok();
    let voice_name = finder_agent
        .as_ref()
        .map(|a| roostr_core::finder::first_choice(&a.fields, "voice"))
        .unwrap_or_default();
    let space_name = cx
        .update(|s| s.store.space(space).map(|sp| sp.name.clone()))
        .unwrap_or_default();
    let session = voice::session_config(
        &instructions(&space_name),
        &voice_name,
        voice::media_transport(),
    );
    VoiceSession::open(&key, session)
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

/// The session's events until it closes.
async fn follow_events(
    cx: AsyncCx<State>,
    mut rx: futures::channel::mpsc::UnboundedReceiver<VoiceEvent>,
    session_id: String,
    space: String,
) {
    while let Some(event) = rx.next().await {
        let closed = cx.update(|s| {
            let v = voice(s);
            match &event {
                VoiceEvent::State(VoiceState::Ready) => v.ready = true,
                VoiceEvent::State(VoiceState::Closed) => return true,
                VoiceEvent::State(VoiceState::Connecting) => {}
                VoiceEvent::Heard(text) => {
                    v.heard.push_str(text);
                    v.said.clear();
                }
                VoiceEvent::Said(text) => v.said.push_str(text),
                VoiceEvent::Speaking(_) => {}
                VoiceEvent::Error(error) => {
                    log::warn!("[finder voice] {error}");
                    v.error = error.clone();
                }
                VoiceEvent::Delegated(id) => {
                    v.activity += 1;
                    let (id, session_id, space) = (id.clone(), session_id.clone(), space.clone());
                    s.rt.spawn(async move |cx| delegated(cx, id, session_id, space).await)
                        .detach();
                }
            }
            false
        });
        if closed {
            break;
        }
    }
    cx.update(|s| {
        let v = voice(s);
        v.session = None;
        v.ready = false;
        v.talking = false;
    });
}

/// The voice handed work over: what was said goes to Finder as the person's message, Finder
/// answers in the chat, and the voice says the answer.
async fn delegated(cx: AsyncCx<State>, delegation: String, session_id: String, space: String) {
    cx.update(|s| s.rt.timer(SETTLE)).await;
    let said = cx.update(|s| std::mem::take(&mut voice(s).heard).trim().to_string());
    let reply = if said.is_empty() {
        "I didn't catch that - hold the button and say it again.".to_string()
    } else {
        // Finder answers it here, not the chat's own follow-up.
        cx.update(|s| s.slot::<Finder>().busy = true);
        let posted = cx
            .update(|s| api::chat::post(&session_id, &said, "", "", &[], s))
            .await;
        let since = roostr_core::finder::now_ms();
        if let Err(error) = posted {
            cx.update(|s| s.slot::<Finder>().busy = false);
            format!("I couldn't add that to the chat: {error}")
        } else {
            finder_answer::answer(cx.clone(), session_id.clone(), space.clone()).await;
            let session = cx.update(|s| s.store.fetch_object(&session_id)).await.ok();
            cx.update(|s| {
                let f = s.slot::<Finder>();
                if let Some(newest) = session.as_ref().and_then(|o| {
                    finder_answer::lines(o)
                        .into_iter()
                        .rfind(|l| !finder::is_finder(l, &space))
                }) {
                    f.answered = format!("{session_id}:{}", newest.ts);
                }
                f.busy = false;
            });
            session
                .map(|o| spoken(&o, &space, since))
                .unwrap_or_else(|| "Done.".to_string())
        }
    };
    cx.update(|s| {
        let v = voice(s);
        v.activity += 1;
        if let Some(session) = &v.session {
            session.send(voice::commentary(&reply, Some(&delegation)));
        }
    });
    cx.update(idle_close);
}

/// What Finder said since `since`, then its buttons, as words to speak.
pub(crate) fn spoken(session: &roostr_core::types::Object, space: &str, since: i64) -> String {
    let finder_id = roostr_core::finder::finder_id(space);
    let said: Vec<String> = finder_answer::lines(session)
        .into_iter()
        .filter(|l| l.author == finder_id && l.ts >= since - 1000)
        .map(|l| plain(&l.text))
        .collect();
    let mut out = said.join(" ");
    let options: Vec<finder_answer::Choice> =
        serde_json::from_str(session.field_str("finder_options")).unwrap_or_default();
    let names: Vec<String> = options
        .iter()
        .filter(|o| o.kind != "pick_agent")
        .map(|o| match o.kind.as_str() {
            "new" => "a new page".to_string(),
            "do" => "yes".to_string(),
            _ => o.name.clone(),
        })
        .collect();
    if !names.is_empty() && !options.iter().any(|o| o.kind == "do") {
        out.push_str(&format!(" Options: {}.", join_or(&names)));
    }
    if out.trim().is_empty() {
        "Done.".to_string()
    } else {
        out.trim().to_string()
    }
}

/// Chat text as speech: `[Name](/app/object/…)` reads "Name", `@Agent` reads "Agent",
/// emoji arrows and ticks go.
fn plain(text: &str) -> String {
    // Each markdown link keeps its text.
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let Some(close) = rest[open..].find("](").map(|i| open + i) else {
            break;
        };
        let Some(end) = rest[close..].find(')').map(|i| close + i) else {
            break;
        };
        out.push_str(&rest[..open]);
        out.push_str(&rest[open + 1..close]);
        rest = &rest[end + 1..];
    }
    out.push_str(rest);
    out.replace('@', "")
        .replace("➡️", "")
        .replace("✅", "")
        .trim()
        .to_string()
}

fn join_or(items: &[String]) -> String {
    match items {
        [] => String::new(),
        [one] => one.clone(),
        [rest @ .., last] => format!("{}, or {last}", rest.join(", ")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chat_text_reads_aloud_without_its_markup() {
        assert_eq!(
            plain("➡️ Sent to @Grant Private Space on [Hunter Overview](/app/object/abc)."),
            "Sent to Grant Private Space on Hunter Overview."
        );
        assert_eq!(
            join_or(&[
                "Groceries".into(),
                "Hunter Overview".into(),
                "a new page".into()
            ]),
            "Groceries, Hunter Overview, or a new page"
        );
    }
}
