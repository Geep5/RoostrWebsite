//! The messages of OpenAI's Live voice API, the same over its WebSocket and its WebRTC channel.

use serde_json::{Value as Json, json};

use super::talk::Event;

const MODEL: &str = "gpt-live-1.1";
/// The voice a Finder speaks in when its agent names none.
const DEFAULT_VOICE: &str = "marin";
/// The voices the API has.
const VOICES: &[&str] = &[
    "alloy", "ash", "ballad", "beacon", "bossa", "cedar", "cinder", "coral", "delta", "echo", "gleam", "marin",
    "meridian", "quartz", "ripple", "sage", "shida", "shimmer", "stone", "tempo", "verse", "vesper", "willow",
];
/// Sound over the WebSocket, both ways: PCM16 mono at this rate.
pub const RATE: u32 = 24_000;
/// What one result may carry (the API takes 500 tokens).
const MAX_RESULT_CHARS: usize = 1500;

/// The `session` a line starts with. `media`: WebRTC, which has its own sound format and can
/// idle out by itself; the WebSocket names its format and refuses a wake policy.
pub fn session(instructions: &str, voice: &str, media: bool) -> Json {
    let voice = if VOICES.contains(&voice) { voice } else { DEFAULT_VOICE };
    let mut session = json!({
        "model": MODEL,
        "instructions": instructions,
        "audio": { "output": { "voice": voice } },
        "delegation": { "type": "client" },
    });
    if media {
        session["wake_policy"] = json!({ "type": "speech" });
        session["idle_timeout_s"] = json!(super::talk::IDLE.as_secs());
    } else {
        session["audio"]["format"] = json!({ "type": "audio/pcm", "rate": RATE });
    }
    session
}

/// The result of the work `asked` names, for the voice to say.
pub fn result(text: &str, asked: &str) -> Json {
    let content: String = text.chars().take(MAX_RESULT_CHARS).collect();
    json!({ "type": "session.commentary.append", "content": content, "delegation_id": asked })
}

/// What the service's message means here, if anything.
pub fn read(message: &Json) -> Option<Event> {
    let text = |k: &str| message[k].as_str().unwrap_or_default().to_string();
    Some(match message["type"].as_str()? {
        "session.started" => Event::Started,
        "session.closed" => Event::Closed,
        "session.input_transcript.delta" => Event::Heard(text("delta")),
        "session.output_transcript.delta" => Event::Said(text("delta")),
        "session.delegation.created" => {
            let work = &message["delegation"];
            if work["target"].as_str().unwrap_or("client") != "client" {
                return None;
            }
            Event::Asked(work["id"].as_str()?.to_string())
        }
        "error" => Event::Failed(message["error"]["message"].as_str().unwrap_or("The voice service had a problem.").to_string()),
        _ => return None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_services_messages_are_read() {
        let read = |message: Json| read(&message);
        assert_eq!(read(json!({ "type": "session.started" })), Some(Event::Started));
        assert_eq!(read(json!({ "type": "session.closed" })), Some(Event::Closed));
        let heard = json!({ "type": "session.input_transcript.delta", "delta": "add milk" });
        assert_eq!(read(heard), Some(Event::Heard("add milk".into())));
        let said = json!({ "type": "session.output_transcript.delta", "delta": "On it" });
        assert_eq!(read(said), Some(Event::Said("On it".into())));
        let asked = |target: &str| json!({ "type": "session.delegation.created", "delegation": { "id": "d1", "target": target } });
        assert_eq!(read(asked("client")), Some(Event::Asked("d1".into())));
        assert_eq!(read(asked("server")), None);
        let error = json!({ "type": "error", "error": { "message": "no credit" } });
        assert_eq!(read(error), Some(Event::Failed("no credit".into())));
        assert_eq!(read(json!({ "type": "session.output_audio.delta" })), None);
    }

    #[test]
    fn a_session_is_asked_for_as_each_transport_takes_it() {
        assert_eq!(
            session("hi", "nobody", false),
            json!({
                "model": "gpt-live-1.1",
                "instructions": "hi",
                "audio": { "format": { "type": "audio/pcm", "rate": 24_000 }, "output": { "voice": "marin" } },
                "delegation": { "type": "client" },
            })
        );
        assert_eq!(
            session("hi", "cedar", true),
            json!({
                "model": "gpt-live-1.1",
                "instructions": "hi",
                "audio": { "output": { "voice": "cedar" } },
                "delegation": { "type": "client" },
                "wake_policy": { "type": "speech" },
                "idle_timeout_s": 60,
            })
        );
        assert_eq!(
            result(&"é".repeat(2000), "d1"),
            json!({ "type": "session.commentary.append", "content": "é".repeat(1500), "delegation_id": "d1" })
        );
    }
}
