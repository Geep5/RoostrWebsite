//! The voice in the browser: WebRTC to OpenAI's Live API, which carries the sound itself.
//!
//! The browser's microphone (echo cancelled) goes out as the connection's track, muted unless the
//! button is held; the voice plays through an `<audio>` element; messages travel on the
//! `oai-events` channel. The offer goes to roostr.space's `/api/openai-live`, which passes it on
//! to `POST /v1/live/sessions` (OpenAI refuses browser CORS) and keeps nothing.

use anyhow::{Result, anyhow};
use futures::channel::mpsc::unbounded;
use serde_json::Value as Json;
use wasm_bindgen::prelude::*;

use super::{Event, Line, Opened, wire};

#[wasm_bindgen(inline_js = r#"
const ICE_TIMEOUT_MS = 10000;

function plain(error) {
  if (error?.name === "NotAllowedError") return "Roostr can't use the microphone. Allow it in the browser's settings for this site.";
  if (error?.name === "NotFoundError") return "No microphone found.";
  return String(error?.message || error);
}

/** `tell(kind, text)`: "message" from the service, "failed" and why, and "closed" once, last. */
export class VoiceLine {
  constructor(key, session, tell) {
    this.tell = tell;
    this.held = false;
    this.pending = [];
    this.audio = new Audio();
    this.audio.autoplay = true;
    this.audio.setAttribute("playsinline", "");
    this.connect(key, JSON.parse(session)).catch((error) => this.fail(plain(error)));
  }

  async connect(key, session) {
    const peer = (this.peer = new RTCPeerConnection());
    peer.addEventListener("connectionstatechange", () => {
      if (peer.connectionState === "failed") this.fail("The voice connection was lost.");
    });
    peer.addEventListener("track", ({ track }) => {
      this.audio.srcObject = new MediaStream([track]);
      this.audio.play().catch((error) => this.tell?.("failed", `Can't play the voice: ${plain(error)}`));
    });
    const mic = await navigator.mediaDevices.getUserMedia({
      audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
    });
    if (!this.tell) return mic.getTracks().forEach((track) => track.stop());
    this.mic = mic;
    this.hold(this.held);
    for (const track of mic.getAudioTracks()) peer.addTrack(track, mic);
    const events = (this.events = peer.createDataChannel("oai-events"));
    events.addEventListener("open", () => this.pending.splice(0).forEach((event) => events.send(event)));
    events.addEventListener("message", ({ data }) => this.tell?.("message", String(data)));
    events.addEventListener("close", () => this.end());

    await peer.setLocalDescription(await peer.createOffer());
    await this.gathered(peer);
    if (!this.tell) return;
    const response = await fetch("/api/openai-live", {
      method: "POST",
      credentials: "omit",
      headers: { Authorization: `Bearer ${key}`, "Content-Type": "application/json" },
      body: JSON.stringify({ session, transport: { type: "webrtc", sdp: peer.localDescription.sdp } }),
    });
    const text = await response.text();
    let body = null;
    try { body = JSON.parse(text); } catch {}
    if (!response.ok) {
      const why = body?.error?.message || text.trim() || response.statusText;
      throw new Error(`The voice service refused (${response.status}): ${why}`);
    }
    const sdp = body?.transport?.sdp;
    if (typeof sdp !== "string") throw new Error("The voice service sent no answer.");
    if (this.tell) await peer.setRemoteDescription({ type: "answer", sdp });
  }

  gathered(peer) {
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => reject(new Error("The network gave no way out for the voice.")), ICE_TIMEOUT_MS);
      const check = () => {
        if (peer.iceGatheringState !== "complete") return;
        clearTimeout(timeout);
        resolve();
      };
      peer.addEventListener("icegatheringstatechange", check);
      check();
    });
  }

  hold(on) {
    this.held = on;
    this.mic?.getAudioTracks().forEach((track) => { track.enabled = on; });
  }

  send(event) {
    if (this.events?.readyState === "open") this.events.send(event);
    else this.pending.push(event);
  }

  fail(why) {
    this.tell?.("failed", why);
    this.end();
  }

  end() {
    const tell = this.tell;
    if (!tell) return;
    this.tell = null;
    if (this.events?.readyState === "open") this.events.send(JSON.stringify({ type: "session.close" }));
    this.mic?.getTracks().forEach((track) => track.stop());
    this.peer?.close();
    this.audio.pause();
    this.audio.srcObject = null;
    tell("closed", "");
  }
}
"#)]
extern "C" {
    type VoiceLine;

    #[wasm_bindgen(constructor, catch)]
    fn new(key: &str, session: &str, tell: &Closure<dyn FnMut(String, String)>) -> Result<VoiceLine, JsValue>;
    #[wasm_bindgen(method)]
    fn hold(this: &VoiceLine, on: bool);
    #[wasm_bindgen(method)]
    fn send(this: &VoiceLine, event: &str);
    #[wasm_bindgen(method)]
    fn end(this: &VoiceLine);
}

struct Web {
    line: VoiceLine,
    // Called by `line` until its `end`.
    _tell: Closure<dyn FnMut(String, String)>,
}

pub fn open_line(key: &str, session: Json) -> Result<Opened> {
    let (events, heard) = unbounded();
    let tell = Closure::<dyn FnMut(String, String)>::new(move |kind: String, text: String| {
        let event = match kind.as_str() {
            "failed" => Some(Event::Failed(text)),
            "closed" => Some(Event::Closed),
            _ => serde_json::from_str(&text).ok().as_ref().and_then(wire::read),
        };
        if let Some(event) = event {
            let _ = events.unbounded_send(event);
        }
    });
    let line = VoiceLine::new(key, &session.to_string(), &tell)
        .map_err(|why| anyhow!("Can't start the voice: {}", why.as_string().unwrap_or_else(|| format!("{why:?}"))))?;
    Ok((Box::new(Web { line, _tell: tell }), heard))
}

impl Line for Web {
    fn mic(&self, on: bool) {
        self.line.hold(on);
    }

    fn send(&self, message: Json) {
        self.line.send(&message.to_string());
    }
}

impl Drop for Web {
    fn drop(&mut self) {
        self.line.end();
    }
}
