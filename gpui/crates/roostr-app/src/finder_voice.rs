//! Finder's voice: hold the 🎙 button and talk. OpenAI's Live voice (`roostr_core::voice`)
//! answers at once and hands real work back to the app; Finder's brain (`finder_answer.rs`)
//! does it in this chat, and the voice says the result. Both sides show as chat bubbles: each
//! finished turn of the person's is posted as their message, each of the voice's as Finder's -
//! except its read-out of a result, which is Finder's reply already in the chat. The space's
//! OpenAI credential pays (Settings › OpenAI); the Finder agent's Voice property picks the voice.

use std::time::Duration;

use futures::StreamExt as _;
use roostr_core::voice::{self, VoiceEvent, VoiceSession, VoiceState};
use roostr_core::{State, api};
use roostr_rt::AsyncCx;
use serde_json::json;

use crate::finder::{self, Finder};
use crate::finder_answer;

/// Let the end of what was said arrive before reading it (delegations carry no task text).
const SETTLE: Duration = Duration::from_millis(800);
/// A turn whose transcript has been quiet this long is finished: it is posted.
const TURN_DONE: Duration = Duration::from_millis(1500);
/// How long a hand-off waits for the turns before it to reach the chat.
const POSTS_WAIT: Duration = Duration::from_secs(5);

/// The voice session of the open Finder chat.
#[derive(Default)]
pub(crate) struct Voice {
    pub session: Option<VoiceSession>,
    /// Connecting, or ready to hear.
    pub ready: bool,
    pub connecting: bool,
    /// The talk button is held.
    pub talking: bool,
    /// The person's turn so far, as transcribed (posted once it ends).
    pub heard: String,
    /// The voice's turn so far (posted once it ends).
    pub said: String,
    /// Why voice can't run (no key, no microphone…), shown in the panel.
    pub error: String,
    /// Turns on their way to the chat: Finder's own answering waits for them.
    pub posting: usize,
    /// The voice's next turn reads out a result Finder already wrote: not posted again.
    skip_said: bool,
    /// Bumped by each piece of transcript: a turn is done when its count stops moving.
    heard_mark: u64,
    said_mark: u64,
    /// Bumped by every talk and every reply: the idle close checks it.
    activity: u64,
    started: Option<web_time::Instant>,
}

fn voice(s: &mut State) -> &mut Voice {
    s.slot::<Voice>()
}

/// Post the person's finished turn as their message. The chat's own answering leaves it to the
/// voice: Finder answers it only if the voice hands it over.
fn flush_heard(s: &mut State) {
    let text = std::mem::take(&mut voice(s).heard).trim().to_string();
    let Some((session_id, space)) = s.get::<Finder>().and_then(|f| f.session.clone()) else {
        return;
    };
    if text.is_empty() {
        return;
    }
    voice(s).posting += 1;
    let post = api::chat::post(&session_id, &text, "", "", &[], s);
    s.rt.spawn(async move |cx| {
        let posted = post.await;
        let session = match posted {
            Ok(_) => cx.update(|s| s.store.fetch_object(&session_id)).await.ok(),
            Err(error) => {
                log::warn!("[finder voice] posting what was said: {error:#}");
                None
            }
        };
        cx.update(|s| {
            let key = session.as_ref().and_then(|o| {
                finder_answer::lines(o)
                    .into_iter()
                    .rfind(|l| !finder::is_finder(l, &space) && l.text.trim() == text)
                    .map(|l| format!("{session_id}:{}", l.ts))
            });
            if let Some(key) = key {
                s.slot::<Finder>().voice_lines.insert(key);
            }
            let v = voice(s);
            v.posting = v.posting.saturating_sub(1);
        });
    })
    .detach();
}

/// Post the voice's finished turn as Finder's message (unless it read out a result).
fn flush_said(s: &mut State) {
    let v = voice(s);
    let text = std::mem::take(&mut v.said).trim().to_string();
    if std::mem::take(&mut v.skip_said) || text.is_empty() {
        return;
    }
    let Some((session_id, space)) = s.get::<Finder>().and_then(|f| f.session.clone()) else {
        return;
    };
    voice(s).posting += 1;
    let params = json!({
        "object_id": session_id,
        "text": text,
        "as_author": roostr_core::finder::finder_id(&space),
    });
    let serde_json::Value::Object(params) = params else {
        return;
    };
    let post = api::mutate("chat_post", params, s);
    s.rt.spawn(async move |cx| {
        if let Err(error) = post.await {
            log::warn!("[finder voice] posting what the voice said: {error:#}");
        }
        cx.update(|s| {
            let v = voice(s);
            v.posting = v.posting.saturating_sub(1);
        });
    })
    .detach();
}

/// Post the person's turn once its transcript stops moving and the button is up.
fn heard_done_later(s: &mut State) {
    let mark = voice(s).heard_mark;
    let timer = s.rt.timer(TURN_DONE);
    s.rt.spawn(async move |cx| {
        timer.await;
        cx.update(|s| {
            let v = voice(s);
            if v.heard_mark == mark && !v.talking {
                flush_heard(s);
            }
        });
    })
    .detach();
}

/// Post the voice's turn once its transcript stops moving.
fn said_done_later(s: &mut State) {
    let mark = voice(s).said_mark;
    let timer = s.rt.timer(TURN_DONE);
    s.rt.spawn(async move |cx| {
        timer.await;
        cx.update(|s| {
            if voice(s).said_mark == mark {
                flush_said(s);
            }
        });
    })
    .detach();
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
    // The last words' transcript may still be on its way.
    heard_done_later(s);
    idle_close(s);
}

/// End the voice session (the panel closed, or a new chat began).
pub(crate) fn stop(s: &mut State) {
    // What was said so far still reaches the chat.
    flush_heard(s);
    flush_said(s);
    let v = voice(s);
    if let Some(session) = v.session.take() {
        session.close();
    }
    let posting = v.posting;
    *v = Voice {
        posting,
        ..Voice::default()
    };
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
                    // The person talking again: the voice's turn before is over.
                    if !v.said.trim().is_empty() {
                        flush_said(s);
                    }
                    let v = voice(s);
                    v.heard.push_str(text);
                    v.heard_mark += 1;
                    heard_done_later(s);
                }
                VoiceEvent::Said(text) => {
                    // The voice answering: the person's turn is over.
                    if !v.heard.trim().is_empty() {
                        flush_heard(s);
                    }
                    let v = voice(s);
                    v.said.push_str(text);
                    v.said_mark += 1;
                    said_done_later(s);
                }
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
        flush_heard(s);
        flush_said(s);
        let v = voice(s);
        v.session = None;
        v.ready = false;
        v.talking = false;
    });
}

/// The voice handed work over: the turns before it reach the chat, Finder answers the person's
/// last message there, and the voice says the answer.
async fn delegated(cx: AsyncCx<State>, delegation: String, session_id: String, space: String) {
    cx.update(|s| s.rt.timer(SETTLE)).await;
    // What was said, and the voice's "On it", go to the chat first (in that order).
    cx.update(|s| {
        flush_heard(s);
        flush_said(s);
    });
    let deadline = cx.update(|s| s.rt.now()) + POSTS_WAIT;
    while cx.update(|s| voice(s).posting > 0 && s.rt.now() < deadline) {
        cx.update(|s| s.rt.timer(Duration::from_millis(100))).await;
    }
    // The person's newest message, unless Finder answered it already.
    let session = cx.update(|s| s.store.fetch_object(&session_id)).await.ok();
    let asked = session.as_ref().and_then(|o| {
        finder_answer::lines(o)
            .into_iter()
            .rfind(|l| !finder::is_finder(l, &space))
            .map(|l| format!("{session_id}:{}", l.ts))
    });
    let fresh = asked
        .as_ref()
        .is_some_and(|key| cx.update(|s| s.get::<Finder>().is_none_or(|f| &f.answered != key)));
    let reply = if !fresh {
        "I didn't catch that - hold the button and say it again.".to_string()
    } else {
        // Finder answers it here, not the chat's own follow-up.
        cx.update(|s| {
            let f = s.slot::<Finder>();
            f.busy = true;
            f.answered = asked.clone().unwrap_or_default();
        });
        let since = roostr_core::finder::now_ms();
        finder_answer::answer(cx.clone(), session_id.clone(), space.clone()).await;
        let session = cx.update(|s| s.store.fetch_object(&session_id)).await.ok();
        cx.update(|s| s.slot::<Finder>().busy = false);
        session
            .map(|o| spoken(&o, &space, since))
            .unwrap_or_else(|| "Done.".to_string())
    };
    cx.update(|s| {
        let v = voice(s);
        v.activity += 1;
        if let Some(session) = &v.session {
            // Its read-out is Finder's reply, already in the chat.
            v.skip_said = true;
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
        .filter(|l| l.author == finder_id && l.ts >= since)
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
