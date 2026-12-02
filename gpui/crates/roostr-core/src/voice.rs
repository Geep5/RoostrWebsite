//! Talking to an app agent: OpenAI's Live voice model (`gpt-live-1.1`), push to talk.
//!
//! The voice answers at once; real work it hands back with a *client delegation*
//! (`session.delegation.created`, no task text - the work is what was just said). The app runs
//! that work (Finder's brain) and gives the result back with `session.commentary.append`
//! carrying the delegation's id; the voice says it.
//!
//! Two transports, one surface ([`VoiceSession`]):
//! - desktop and iPhone (`voice_native.rs`): the Live API's primary WebSocket
//!   (`wss://api.openai.com/v1/live/sessions`, Bearer key), microphone and speaker through the
//!   system's audio, PCM16 mono at [`RATE`] both ways;
//! - browser (`voice_web.rs`): WebRTC - the browser's own microphone (echo cancellation) and
//!   playback, the SDP offer posted through roostr.space's `/api/openai-live` (Anthropic-style
//!   pass-through; OpenAI refuses browser CORS), client events on the `oai-events` data
//!   channel.
//!
//! Push to talk: [`VoiceSession::talk`] `true` while the button is held. Only then does the
//! microphone reach the session; on release the native transport sends a short silence so the
//! model hears the turn end.

use anyhow::Result;
use futures::channel::mpsc::UnboundedReceiver;
use serde_json::{Value as Json, json};

pub const MODEL: &str = "gpt-live-1.1";
/// The voice a Finder speaks in when its agent names none.
pub const DEFAULT_VOICE: &str = "marin";
/// The Live API's built-in voices.
pub const VOICES: &[&str] = &[
    "alloy", "ash", "ballad", "beacon", "bossa", "cedar", "cinder", "coral", "delta", "echo",
    "gleam", "marin", "meridian", "quartz", "ripple", "sage", "shida", "shimmer", "stone", "tempo",
    "verse", "vesper", "willow",
];
/// PCM rate on the WebSocket transport, both ways.
pub const RATE: u32 = 24_000;
/// What one `session.commentary.append` may carry (the API takes 500 tokens).
pub const MAX_COMMENTARY_CHARS: usize = 1500;
/// A session ends after this long with nobody talking (the media transport's own idle timeout;
/// the WebSocket transport has none, so the app closes it).
pub const IDLE_SECS: u64 = 60;
/// A hard cap per session, so a forgotten one can't bill for hours.
pub const MAX_SESSION_SECS: u64 = 600;

/// The `session` of `session.start` (WebSocket) or `POST /live/sessions` (WebRTC). `media`:
/// WebRTC, where the audio format is the media transport's and the session may idle out by
/// itself; the WebSocket names its PCM format and has no wake policy.
pub fn session_config(instructions: &str, voice: &str, media: bool) -> Json {
    let voice = if VOICES.contains(&voice) {
        voice
    } else {
        DEFAULT_VOICE
    };
    if media {
        json!({
            "model": MODEL,
            "instructions": instructions,
            "audio": { "output": { "voice": voice } },
            "delegation": { "type": "client" },
            "wake_policy": { "type": "speech" },
            "idle_timeout_s": IDLE_SECS,
        })
    } else {
        json!({
            "model": MODEL,
            "instructions": instructions,
            "audio": { "format": { "type": "audio/pcm", "rate": RATE }, "output": { "voice": voice } },
            "delegation": { "type": "client" },
        })
    }
}

/// A result for the voice to say: for `delegation` (its id), or general context (`None`).
pub fn commentary(content: &str, delegation: Option<&str>) -> Json {
    let content: String = content.chars().take(MAX_COMMENTARY_CHARS).collect();
    json!({ "type": "session.commentary.append", "content": content, "delegation_id": delegation })
}

/// Where a session is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum VoiceState {
    Connecting,
    /// `session.started`: talking reaches the model.
    Ready,
    Closed,
}

/// What a session tells the app, in order.
#[derive(Clone, Debug, PartialEq)]
pub enum VoiceEvent {
    State(VoiceState),
    /// A piece of what the person said (`session.input_transcript.delta`).
    Heard(String),
    /// A piece of what the voice said (`session.output_transcript.delta`).
    Said(String),
    /// The voice handed work to the app (`session.delegation.created`, target client): answer
    /// it with [`commentary`] carrying this id.
    Delegated(String),
    /// The voice is speaking (true) or has finished (false) - for the UI only.
    Speaking(bool),
    Error(String),
}

/// One server event as a [`VoiceEvent`], if it is one the app follows. Both transports
/// deliver the same JSON events.
pub fn parse_event(event: &Json) -> Option<VoiceEvent> {
    let text = |k: &str| event[k].as_str().unwrap_or_default().to_string();
    Some(match event["type"].as_str()? {
        "session.started" => VoiceEvent::State(VoiceState::Ready),
        "session.closed" => VoiceEvent::State(VoiceState::Closed),
        "session.input_transcript.delta" => VoiceEvent::Heard(text("delta")),
        "session.output_transcript.delta" => VoiceEvent::Said(text("delta")),
        "session.delegation.created"
            if event["delegation"]["target"].as_str().unwrap_or("client") == "client" =>
        {
            VoiceEvent::Delegated(event["delegation"]["id"].as_str()?.to_string())
        }
        "error" => VoiceEvent::Error(
            event["error"]["message"]
                .as_str()
                .unwrap_or("voice session error")
                .to_string(),
        ),
        _ => return None,
    })
}

/// A live voice session. Dropping it closes the session.
pub struct VoiceSession {
    #[cfg(not(target_family = "wasm"))]
    inner: crate::voice_native::Session,
    #[cfg(target_family = "wasm")]
    inner: crate::voice_web::Session,
}

impl VoiceSession {
    /// Open a session with OpenAI `key` and `session` ([`session_config`] for this transport -
    /// call [`media_transport`] to know which). Events arrive on the receiver until the
    /// session closes; the first is `State(Connecting)`.
    pub fn open(key: &str, session: Json) -> Result<(VoiceSession, UnboundedReceiver<VoiceEvent>)> {
        #[cfg(not(target_family = "wasm"))]
        let (inner, rx) = crate::voice_native::Session::open(key, session)?;
        #[cfg(target_family = "wasm")]
        let (inner, rx) = crate::voice_web::Session::open(key, session)?;
        Ok((VoiceSession { inner }, rx))
    }

    /// The microphone reaches the session only while `on` (the hold-to-talk button is down).
    pub fn talk(&self, on: bool) {
        self.inner.talk(on);
    }

    /// Send a client event (e.g. [`commentary`]).
    pub fn send(&self, event: Json) {
        self.inner.send(event);
    }

    /// Ask the session to end (`session.close`); `State(Closed)` follows.
    pub fn close(&self) {
        self.inner.close();
    }
}

/// Whether this build's transport is WebRTC (pass `media: true` to [`session_config`]).
pub const fn media_transport() -> bool {
    cfg!(target_family = "wasm")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn server_events_become_voice_events() {
        let delegated = json!({ "type": "session.delegation.created", "delegation": { "id": "d1", "target": "client" } });
        assert_eq!(
            parse_event(&delegated),
            Some(VoiceEvent::Delegated("d1".into()))
        );
        let heard = json!({ "type": "session.input_transcript.delta", "delta": "add milk" });
        assert_eq!(
            parse_event(&heard),
            Some(VoiceEvent::Heard("add milk".into()))
        );
        assert_eq!(
            parse_event(&json!({ "type": "session.output_audio.delta" })),
            None
        );
    }

    #[test]
    fn the_websocket_names_its_audio_and_webrtc_idles_out() {
        let ws = session_config("hi", "nobody", false);
        assert_eq!(ws["audio"]["format"]["rate"], RATE);
        assert_eq!(ws["audio"]["output"]["voice"], DEFAULT_VOICE);
        assert!(
            ws.get("wake_policy").is_none(),
            "the WebSocket refuses a wake policy"
        );
        let rtc = session_config("hi", "cedar", true);
        assert_eq!(rtc["wake_policy"]["type"], "speech");
        assert_eq!(rtc["audio"]["output"]["voice"], "cedar");
    }
}
