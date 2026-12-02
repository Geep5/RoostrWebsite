//! The browser's voice transport: WebRTC to OpenAI's Live API.
//!
//! The browser does the audio: its microphone (echo cancellation, noise suppression, gain)
//! goes out as the peer connection's track - muted unless the talk button is held - and the
//! voice plays from the remote track through an `<audio>` element. Server and client events
//! travel on the `oai-events` data channel. The SDP offer goes to roostr.space's
//! `/api/openai-live`, which passes it on to `POST /v1/live/sessions` (OpenAI refuses browser
//! CORS); the caller's key rides in its `Authorization` header and nothing there keeps it.
//!
//! The JS below owns the browser objects; Rust gets three callbacks: a data-channel message,
//! an error, and the end (once, last).

use std::cell::Cell;
use std::rc::Rc;

use anyhow::{Result, anyhow};
use futures::channel::mpsc::{self, UnboundedReceiver, UnboundedSender};
use serde_json::Value as Json;
use wasm_bindgen::prelude::*;

use crate::voice::{VoiceEvent, VoiceState, parse_event};

#[wasm_bindgen(inline_js = r#"
const ICE_TIMEOUT_MS = 10000;
const CLOSE_GRACE_MS = 5000;

function messageOf(error) {
  if (error?.name === "NotAllowedError") return "Roostr may not use the microphone.";
  if (error?.name === "NotFoundError") return "No microphone found.";
  return String(error?.message || error);
}

export class VoiceRtc {
  constructor(key, session, onMessage, onError, onClosed) {
    this.onMessage = onMessage;
    this.onError = onError;
    this.onClosed = onClosed;
    this.dead = false;
    this.talking = false;
    this.peer = null;
    this.events = null;
    this.mic = null;
    this.pending = [];
    this.closeTimer = 0;
    this.audio = new Audio();
    this.audio.autoplay = true;
    this.audio.setAttribute("playsinline", "");
    this.connect(key, JSON.parse(session));
  }

  async connect(key, session) {
    try {
      const peer = new RTCPeerConnection();
      this.peer = peer;
      peer.addEventListener("connectionstatechange", () => {
        if (peer.connectionState === "failed") this.fail("The voice connection was lost.");
        else if (peer.connectionState === "closed") this.teardown();
      });
      peer.addEventListener("track", ({ track }) => {
        if (this.dead) return;
        this.audio.srcObject = new MediaStream([track]);
        this.audio.play().catch((error) => this.error(`Can't play the voice: ${messageOf(error)}`));
      });
      const mic = await navigator.mediaDevices.getUserMedia({
        audio: { echoCancellation: true, noiseSuppression: true, autoGainControl: true },
      });
      if (this.dead) {
        mic.getTracks().forEach((track) => track.stop());
        return;
      }
      this.mic = mic;
      for (const track of mic.getAudioTracks()) {
        track.enabled = this.talking; // push to talk: silent unless the button is held
        peer.addTrack(track, mic);
      }
      const events = peer.createDataChannel("oai-events");
      this.events = events;
      events.addEventListener("open", () => {
        for (const event of this.pending.splice(0)) events.send(event);
      });
      events.addEventListener("message", ({ data }) => {
        if (this.dead) return;
        const text = String(data);
        this.onMessage(text);
        let type;
        try { type = JSON.parse(text).type; } catch {}
        if (type === "session.closed") this.teardown();
      });
      events.addEventListener("close", () => this.teardown());

      await peer.setLocalDescription(await peer.createOffer());
      await this.gathered(peer);
      if (this.dead) return;
      const response = await fetch("/api/openai-live", {
        method: "POST",
        credentials: "omit",
        headers: { Authorization: `Bearer ${key}`, "Content-Type": "application/json" },
        body: JSON.stringify({ session, transport: { type: "webrtc", sdp: peer.localDescription.sdp } }),
      });
      const text = await response.text();
      if (this.dead) return;
      let body = null;
      try { body = JSON.parse(text); } catch {}
      if (!response.ok) {
        const detail = body?.error?.message || text.trim() || response.statusText;
        throw new Error(`The voice service refused the session (${response.status}): ${detail}`);
      }
      const answer = body?.transport?.sdp;
      if (typeof answer !== "string") throw new Error("The voice service sent no SDP answer.");
      await peer.setRemoteDescription({ type: "answer", sdp: answer });
    } catch (error) {
      this.fail(messageOf(error));
    }
  }

  gathered(peer) {
    return new Promise((resolve, reject) => {
      const timeout = setTimeout(() => {
        peer.removeEventListener("icegatheringstatechange", check);
        reject(new Error("Timed out gathering ICE candidates."));
      }, ICE_TIMEOUT_MS);
      const check = () => {
        if (peer.iceGatheringState !== "complete") return;
        clearTimeout(timeout);
        peer.removeEventListener("icegatheringstatechange", check);
        resolve();
      };
      peer.addEventListener("icegatheringstatechange", check);
      check();
    });
  }

  talk(on) {
    this.talking = on;
    this.mic?.getAudioTracks().forEach((track) => { track.enabled = on; });
  }

  send(event) {
    if (this.dead) return;
    if (this.events?.readyState === "open") this.events.send(event);
    else if (!this.events || this.events.readyState === "connecting") this.pending.push(event);
  }

  close() {
    if (this.dead) return;
    if (this.events?.readyState !== "open") return this.teardown();
    this.events.send(JSON.stringify({ type: "session.close" }));
    clearTimeout(this.closeTimer);
    this.closeTimer = setTimeout(() => this.teardown(), CLOSE_GRACE_MS);
  }

  dispose() {
    if (this.events?.readyState === "open") this.events.send(JSON.stringify({ type: "session.close" }));
    this.teardown();
  }

  error(message) {
    if (!this.dead) this.onError(message);
  }

  fail(message) {
    if (this.dead) return;
    this.onError(message);
    this.teardown();
  }

  teardown() {
    if (this.dead) return;
    this.dead = true;
    clearTimeout(this.closeTimer);
    this.pending = [];
    this.mic?.getTracks().forEach((track) => track.stop());
    this.events?.close();
    this.peer?.close();
    this.audio.pause();
    this.audio.srcObject = null;
    this.mic = this.events = this.peer = null;
    const onClosed = this.onClosed;
    this.onMessage = this.onError = this.onClosed = null;
    onClosed();
  }
}
"#)]
extern "C" {
    type VoiceRtc;

    #[wasm_bindgen(constructor, catch)]
    fn new(
        key: &str,
        session: &str,
        on_message: &Closure<dyn FnMut(String)>,
        on_error: &Closure<dyn FnMut(String)>,
        on_closed: &Closure<dyn FnMut()>,
    ) -> Result<VoiceRtc, JsValue>;

    #[wasm_bindgen(method)]
    fn talk(this: &VoiceRtc, on: bool);

    #[wasm_bindgen(method)]
    fn send(this: &VoiceRtc, event: &str);

    #[wasm_bindgen(method)]
    fn close(this: &VoiceRtc);

    #[wasm_bindgen(method)]
    fn dispose(this: &VoiceRtc);
}

/// The receiver's sender: nothing after `State(Closed)`.
struct Events {
    tx: UnboundedSender<VoiceEvent>,
    closed: Cell<bool>,
}

impl Events {
    fn emit(&self, event: VoiceEvent) {
        if self.closed.get() {
            return;
        }
        let last = event == VoiceEvent::State(VoiceState::Closed);
        let _ = self.tx.unbounded_send(event);
        if last {
            self.closed.set(true);
            self.tx.close_channel();
        }
    }
}

pub struct Session {
    rtc: VoiceRtc,
    // Called by `rtc` until it tears down; dropped after it (see `Drop`).
    _on_message: Closure<dyn FnMut(String)>,
    _on_error: Closure<dyn FnMut(String)>,
    _on_closed: Closure<dyn FnMut()>,
}

impl Session {
    pub fn open(key: &str, session: Json) -> Result<(Session, UnboundedReceiver<VoiceEvent>)> {
        let (tx, rx) = mpsc::unbounded();
        let events = Rc::new(Events {
            tx,
            closed: Cell::new(false),
        });
        events.emit(VoiceEvent::State(VoiceState::Connecting));
        let on_message = Closure::<dyn FnMut(String)>::new({
            let events = events.clone();
            move |text: String| {
                if let Some(event) = serde_json::from_str::<Json>(&text)
                    .ok()
                    .as_ref()
                    .and_then(parse_event)
                {
                    events.emit(event);
                }
            }
        });
        let on_error = Closure::<dyn FnMut(String)>::new({
            let events = events.clone();
            move |message: String| events.emit(VoiceEvent::Error(message))
        });
        let on_closed = Closure::<dyn FnMut()>::new({
            let events = events.clone();
            move || events.emit(VoiceEvent::State(VoiceState::Closed))
        });
        let rtc = VoiceRtc::new(
            key,
            &session.to_string(),
            &on_message,
            &on_error,
            &on_closed,
        )
        .map_err(|e| {
            anyhow!(
                "can't start the voice: {}",
                e.as_string().unwrap_or_else(|| format!("{e:?}"))
            )
        })?;
        Ok((
            Session {
                rtc,
                _on_message: on_message,
                _on_error: on_error,
                _on_closed: on_closed,
            },
            rx,
        ))
    }

    pub fn talk(&self, on: bool) {
        self.rtc.talk(on);
    }

    pub fn send(&self, event: Json) {
        self.rtc.send(&event.to_string());
    }

    pub fn close(&self) {
        self.rtc.close();
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        // Tears down synchronously (`State(Closed)` goes out now), so the callbacks are never
        // called once the fields drop.
        self.rtc.dispose();
    }
}
