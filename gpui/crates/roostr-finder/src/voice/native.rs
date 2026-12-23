//! The voice on the Mac and iPhone: the Live API's WebSocket on a thread of its own, the
//! microphone and the speaker through cpal.
//!
//! The microphone runs only while the button is held, sent a [`CHUNK`] at a time. The service's
//! clock moves only with sound arriving: without any it never speaks a result. So between turns
//! it hears generated silence.

use std::collections::VecDeque;
use std::pin::pin;
use std::sync::Arc;
use std::time::Duration;

use anyhow::{Context as _, Result, anyhow, bail, ensure};
use async_net::TcpStream;
use async_tungstenite::WebSocketStream;
use async_tungstenite::smol::{ClientStream, client_async_tls};
use async_tungstenite::tungstenite::client::IntoClientRequest as _;
use async_tungstenite::tungstenite::{self, Message};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD as BASE64;
use cpal::traits::{DeviceTrait as _, HostTrait as _, StreamTrait as _};
use cpal::{ErrorKind, SampleFormat};
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::{Either, select};
use futures::StreamExt as _;
use futures_rustls::rustls::crypto::ring;
use parking_lot::Mutex;
use serde_json::{Value as Json, json};

use super::wire::{self, RATE};
use super::{Event, Line, Opened};
#[cfg(target_vendor = "apple")]
#[path = "apple.rs"]
mod apple;

const URL: &str = "wss://api.openai.com/v1/live/sessions";
const CONNECT_WAIT: Duration = Duration::from_secs(15);
/// How long the service may take to say goodbye.
const CLOSE_WAIT: Duration = Duration::from_secs(5);
/// Sound per message: 100 ms.
const CHUNK: usize = RATE as usize / 10;
const CHUNK_TIME: Duration = Duration::from_millis(100);
const UNREACHABLE: &str = "Couldn't reach the voice service";

#[cfg(target_os = "ios")]
const MIC_DENIED: &str = "Roostr can't use the microphone. Turn it on in Settings > Roostr.";
#[cfg(not(target_os = "ios"))]
const MIC_DENIED: &str =
    "Roostr can't use the microphone. Allow it in System Settings > Privacy & Security > Microphone.";

pub fn open_line(key: &str, session: Json) -> Result<Opened> {
    let (events, heard) = unbounded();
    let (out, queue) = unbounded();
    let line = Native(out.clone());
    let sound = Arc::new(Sound { out, events, mic: Mutex::default(), speaker: Mutex::default() });
    let key = key.to_string();
    std::thread::Builder::new().name("roostr-voice".into()).spawn(move || {
        if let Err(why) = async_io::block_on(run(&sound, &key, session, queue)) {
            sound.tell(Event::Failed(format!("{why:#}")));
        }
        sound.tell(Event::Closed);
    })?;
    Ok((Box::new(line), heard))
}

struct Native(UnboundedSender<Out>);

impl Line for Native {
    fn mic(&self, on: bool) {
        let _ = self.0.unbounded_send(Out::Mic(on));
    }

    fn send(&self, message: Json) {
        let _ = self.0.unbounded_send(Out::Send(message));
    }
}

impl Drop for Native {
    fn drop(&mut self) {
        let _ = self.0.unbounded_send(Out::Close);
    }
}

/// What the line's thread does next.
enum Out {
    Mic(bool),
    Send(Json),
    /// PCM16 mono at [`RATE`].
    Sound(Vec<i16>),
    Close,
}

/// What the line's thread and the audio callbacks share.
struct Sound {
    out: UnboundedSender<Out>,
    events: UnboundedSender<Event>,
    mic: Mutex<Mic>,
    speaker: Mutex<Speaker>,
}

#[derive(Default)]
struct Mic {
    on: bool,
    /// Heard, not yet a whole [`CHUNK`].
    pending: Vec<i16>,
    resampler: Resampler,
}

/// The voice's sound at the speaker's own rate. It arrives in pieces with gaps, so after running
/// dry it waits for 0.4 s of it; more than 2 s drops the oldest, so it never lags far behind.
#[derive(Default)]
struct Speaker {
    queue: VecDeque<f32>,
    playing: bool,
    rate: usize,
    resampler: Resampler,
}

impl Speaker {
    fn new(rate: u32) -> Self {
        Self { rate: rate as usize, resampler: Resampler::new(RATE, rate), ..Self::default() }
    }

    fn push(&mut self, pcm: impl Iterator<Item = i16>) {
        for sample in pcm {
            self.resampler.push(f32::from(sample) / 32_768.0, |s| self.queue.push_back(s));
        }
        let excess = self.queue.len().saturating_sub(self.rate * 2);
        self.queue.drain(..excess);
    }

    fn next(&mut self) -> f32 {
        self.playing = !self.queue.is_empty() && (self.playing || self.queue.len() >= self.rate * 4 / 10);
        if self.playing { self.queue.pop_front().unwrap_or_default() } else { 0.0 }
    }
}

/// Linear interpolation from one rate to another, a sample at a time.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output falls after `last`, in input samples.
    at: f64,
    last: f32,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new(RATE, RATE)
    }
}

impl Resampler {
    fn new(from: u32, to: u32) -> Self {
        Self { step: f64::from(from) / f64::from(to), at: 0.0, last: 0.0 }
    }

    /// Takes one sample; `emit` gets the outputs due up to it.
    fn push(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        while self.at < 1.0 {
            emit(self.last + (sample - self.last) * self.at as f32);
            self.at += self.step;
        }
        self.at -= 1.0;
        self.last = sample;
    }
}

impl Sound {
    fn tell(&self, event: Event) {
        let _ = self.events.unbounded_send(event);
    }

    /// The microphone's callback.
    fn hear(&self, data: &[f32], channels: usize) {
        let mut mic = self.mic.lock();
        if !mic.on {
            return;
        }
        let Mic { pending, resampler, .. } = &mut *mic;
        for frame in data.chunks(channels) {
            let mono = frame.iter().sum::<f32>() / frame.len() as f32;
            resampler.push(mono, |s| pending.push((s.clamp(-1.0, 1.0) * 32_767.0) as i16));
        }
        while pending.len() >= CHUNK {
            let rest = pending.split_off(CHUNK);
            let _ = self.out.unbounded_send(Out::Sound(std::mem::replace(pending, rest)));
        }
    }

    /// The speaker's callback.
    fn play(&self, data: &mut [f32], channels: usize) {
        let mut speaker = self.speaker.lock();
        for frame in data.chunks_mut(channels) {
            frame.fill(speaker.next());
        }
    }

    /// Turns hearing on or off; what was heard and not sent yet, once off.
    fn listen(&self, on: bool) -> Vec<i16> {
        let mut mic = self.mic.lock();
        mic.on = on;
        std::mem::take(&mut mic.pending)
    }

    /// A stream stopped working. Dropouts and a changed device mend themselves.
    fn broke(&self, error: &cpal::Error) {
        match error.kind() {
            ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => log::debug!("voice: {error}"),
            _ => self.tell(Event::Failed(format!("Audio stopped: {error}"))),
        }
    }
}

/// The open streams, dropped in field order: the iPhone's audio session last.
struct Audio {
    mic: cpal::Stream,
    _speaker: cpal::Stream,
    #[cfg(target_os = "ios")]
    _session: apple::AudioSession,
}

impl Audio {
    /// The microphone, silent for now, and the speaker.
    fn open(sound: &Arc<Sound>) -> Result<Self> {
        #[cfg(target_os = "ios")]
        let session = apple::AudioSession::enter()?;
        let host = cpal::default_host();
        let mic = host.default_input_device().context("No microphone found.")?;
        let speaker = host.default_output_device().context("No speaker found.")?;

        let config = floats(mic.default_input_config().map_err(refused("microphone"))?)?;
        sound.mic.lock().resampler = Resampler::new(config.sample_rate, RATE);
        let (data, errors, channels) = (sound.clone(), sound.clone(), config.channels.into());
        let mic = mic
            .build_input_stream(config, move |s: &[f32], _| data.hear(s, channels), move |e| errors.broke(&e), None)
            .map_err(refused("microphone"))?;
        let _ = mic.pause();

        let config = floats(speaker.default_output_config().map_err(refused("speaker"))?)?;
        *sound.speaker.lock() = Speaker::new(config.sample_rate);
        let (data, errors, channels) = (sound.clone(), sound.clone(), config.channels.into());
        let speaker = speaker
            .build_output_stream(config, move |s: &mut [f32], _| data.play(s, channels), move |e| errors.broke(&e), None)
            .map_err(refused("speaker"))?;
        speaker.play().map_err(refused("speaker"))?;
        Ok(Self {
            mic,
            _speaker: speaker,
            #[cfg(target_os = "ios")]
            _session: session,
        })
    }

    fn hear(&self, on: bool) -> Result<()> {
        if on { self.mic.play() } else { self.mic.pause() }.map_err(refused("microphone"))
    }
}

fn refused(what: &'static str) -> impl Fn(cpal::Error) -> anyhow::Error {
    move |error| match error.kind() {
        ErrorKind::PermissionDenied => anyhow!(MIC_DENIED),
        _ => anyhow!("Couldn't use the {what}: {error}"),
    }
}

/// Apple's devices speak in floats.
fn floats(found: cpal::SupportedStreamConfig) -> Result<cpal::StreamConfig> {
    ensure!(found.sample_format() == SampleFormat::F32, "This sound device isn't supported ({}).", found.sample_format());
    Ok(found.config())
}

async fn run(sound: &Arc<Sound>, key: &str, session: Json, mut queue: UnboundedReceiver<Out>) -> Result<()> {
    #[cfg(target_vendor = "apple")]
    ensure!(apple::microphone_allowed()?, MIC_DENIED);
    let audio = Audio::open(sound)?;
    let socket = within(CONNECT_WAIT, connect(URL, key)).await.with_context(|| format!("{UNREACHABLE} (timed out)."))??;
    converse(sound, socket, session, &mut queue, Some(audio)).await
}

type Socket = WebSocketStream<ClientStream<TcpStream>>;

async fn connect(url: &str, key: &str) -> Result<Socket> {
    // Which cryptography TLS uses, where nothing chose yet: the same as roostr-nostr's relays.
    #[allow(deprecated)]
    let _ = ring::default_provider().install_default();
    let mut request = url.into_client_request()?;
    let bearer = format!("Bearer {key}").parse().context("The OpenAI key isn't valid text.")?;
    request.headers_mut().insert("Authorization", bearer);
    let host = request.uri().host().unwrap_or_default().to_string();
    let port = request.uri().port_u16().unwrap_or(443);
    let tcp = TcpStream::connect((host, port)).await.context(UNREACHABLE)?;
    let _ = tcp.set_nodelay(true);
    match client_async_tls(request, tcp).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(answer)) if answer.status() == 401 => bail!("OpenAI didn't accept the key."),
        Err(error) => bail!("{UNREACHABLE}: {error}"),
    }
}

/// The conversation on an open socket, until either side ends it.
async fn converse(
    sound: &Sound,
    socket: Socket,
    session: Json,
    queue: &mut UnboundedReceiver<Out>,
    mut audio: Option<Audio>,
) -> Result<()> {
    let (mut sink, stream) = socket.split();
    enum Next {
        Heard(Option<Result<Message, tungstenite::Error>>),
        Out(Out),
        /// Time for silence.
        Quiet,
    }
    let clock = async_io::Timer::interval(CHUNK_TIME).map(|_| Next::Quiet);
    let heard = stream.map(|m| Next::Heard(Some(m))).chain(futures::stream::iter([Next::Heard(None)]));
    let mut both = futures::stream_select!(heard, queue.map(Next::Out), clock);
    let silence = pcm(&[0; CHUNK]);
    let (mut ready, mut held) = (false, false);

    sink.send(message(&json!({ "type": "session.start", "session": session }))).await.map_err(lost)?;
    while let Some(next) = both.next().await {
        let out = match next {
            Next::Heard(Some(Ok(Message::Text(text)))) => {
                let Ok(event) = serde_json::from_str::<Json>(&text) else {
                    continue;
                };
                if event["type"] == "session.output_audio.delta" {
                    let bytes = BASE64.decode(event["delta"].as_str().unwrap_or_default()).unwrap_or_default();
                    let samples = bytes.as_chunks::<2>().0.iter().map(|&b| i16::from_le_bytes(b));
                    sound.speaker.lock().push(samples);
                    continue;
                }
                match wire::read(&event) {
                    Some(Event::Closed) => return Ok(()),
                    Some(event) => {
                        if event == Event::Started {
                            ready = true;
                            sound.listen(held);
                        }
                        sound.tell(event);
                    }
                    None => {}
                }
                continue;
            }
            Next::Heard(Some(Ok(Message::Close(Some(why))))) if !why.reason.is_empty() => {
                bail!("The voice service hung up: {}", why.reason)
            }
            Next::Heard(Some(Ok(Message::Close(_))) | None) => bail!("The voice service hung up."),
            Next::Heard(Some(Ok(_))) => continue,
            Next::Heard(Some(Err(error))) => return Err(lost(error)),
            Next::Quiet if ready && !held => silence.clone(),
            Next::Quiet => continue,
            Next::Out(Out::Mic(on)) => {
                held = on;
                if let Some(audio) = &audio {
                    audio.hear(on)?;
                }
                let rest = sound.listen(on && ready);
                if on {
                    // Talking cuts off what the voice still had to say.
                    sound.speaker.lock().queue.clear();
                }
                if !on && !rest.is_empty() {
                    // After the pieces already waiting.
                    let _ = sound.out.unbounded_send(Out::Sound(rest));
                }
                continue;
            }
            Next::Out(Out::Sound(samples)) => pcm(&samples),
            Next::Out(Out::Send(event)) => message(&event),
            Next::Out(Out::Close) => {
                drop(audio.take());
                sink.send(message(&json!({ "type": "session.close" }))).await.map_err(lost)?;
                // The service says goodbye, or has had its time.
                let goodbye = |n| matches!(n, Next::Heard(Some(Ok(Message::Text(t)))) if t.contains("session.closed"));
                within(CLOSE_WAIT, both.any(async |n| goodbye(n))).await;
                return Ok(());
            }
        };
        sink.send(out).await.map_err(lost)?;
    }
    Ok(())
}

fn lost(error: tungstenite::Error) -> anyhow::Error {
    anyhow!("The voice connection was lost: {error}")
}

fn message(event: &Json) -> Message {
    Message::text(event.to_string())
}

/// A piece of sound, as the service takes it.
fn pcm(samples: &[i16]) -> Message {
    let bytes: Vec<u8> = samples.iter().flat_map(|s| s.to_le_bytes()).collect();
    message(&json!({ "type": "session.input_audio.append", "audio": BASE64.encode(bytes) }))
}

/// `future`, unless `limit` passes first.
async fn within<F: Future>(limit: Duration, future: F) -> Option<F::Output> {
    match select(pin!(future), async_io::Timer::after(limit)).await {
        Either::Left((output, _)) => Some(output),
        Either::Right(_) => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    use async_tungstenite::tungstenite::handshake::server::{Request, Response};

    #[test]
    fn sound_keeps_its_rate_and_the_speaker_waits_and_never_lags() {
        let mut down = Resampler::new(48_000, RATE);
        let mut out = Vec::new();
        (0..4800).for_each(|i| down.push((i % 2) as f32, |s| out.push(s)));
        assert_eq!(out.len(), 2400);
        let mut speaker = Speaker::new(48_000);
        speaker.push(std::iter::repeat_n(16_384, RATE as usize / 4));
        assert_eq!(speaker.next(), 0.0, "waits for 0.4 s");
        speaker.push(std::iter::repeat_n(16_384, RATE as usize / 4));
        speaker.next();
        assert!((speaker.next() - 0.25).abs() < 0.26 && speaker.playing);
        speaker.push(std::iter::repeat_n(0, RATE as usize * 9));
        assert_eq!(speaker.queue.len(), 96_000, "two seconds at most");
    }

    /// A voice service on this computer, no sound: what goes over the wire, in order.
    #[test]
    fn a_line_speaks_the_services_language() {
        let (events, mut told) = unbounded();
        let (out, mut queue) = unbounded();
        let sound = Arc::new(Sound {
            out: out.clone(),
            events,
            mic: Mutex::default(),
            speaker: Mutex::default(),
        });
        *sound.speaker.lock() = Speaker::new(RATE);
        let service = async_net::TcpListener::bind("127.0.0.1:0");
        async_io::block_on(async {
            let service = service.await.unwrap();
            let port = service.local_addr().unwrap().port();
            let app = async {
                let socket = connect(&format!("ws://127.0.0.1:{port}/v1/live/sessions"), "sk-test").await.unwrap();
                converse(&sound, socket, json!({ "model": "m" }), &mut queue, None).await
            };
            let service = async {
                let (tcp, _) = service.accept().await.unwrap();
                #[allow(clippy::result_large_err)]
                let greet = |asked: &Request, answer: Response| {
                    assert_eq!(asked.uri().path(), "/v1/live/sessions");
                    assert_eq!(asked.headers()["authorization"], "Bearer sk-test");
                    Ok(answer)
                };
                let mut socket = async_tungstenite::accept_hdr_async(tcp, greet).await.unwrap();
                let start = heard(&mut socket).await;
                assert_eq!(start, json!({ "type": "session.start", "session": { "model": "m" } }));
                tell(&mut socket, json!({ "type": "session.started" })).await;
                // Silence keeps its clock going between turns: 100 ms of PCM16.
                let quiet = heard(&mut socket).await;
                assert_eq!(quiet["type"], "session.input_audio.append");
                assert_eq!(BASE64.decode(quiet["audio"].as_str().unwrap()).unwrap(), [0; 4800]);
                // Held: the microphone, and on letting go the end of what it heard.
                out.unbounded_send(Out::Mic(true)).unwrap();
                while !sound.mic.lock().on {
                    async_io::Timer::after(Duration::from_millis(5)).await;
                }
                sound.hear(&vec![1.0; (CHUNK + 10) * 2], 2);
                out.unbounded_send(Out::Mic(false)).unwrap();
                let mut spoken = Vec::new();
                while spoken.len() < 2 {
                    let sound = BASE64.decode(heard(&mut socket).await["audio"].as_str().unwrap()).unwrap();
                    if sound.iter().any(|b| *b != 0) {
                        spoken.push(sound.len());
                    }
                }
                assert_eq!(spoken, [CHUNK * 2, 20]);
                let loud = BASE64.encode([1u8; 8]);
                tell(&mut socket, json!({ "type": "session.output_audio.delta", "delta": loud })).await;
                tell(&mut socket, json!({ "type": "session.input_transcript.delta", "delta": "hi" })).await;
                assert_eq!(told.next().await, Some(Event::Started));
                assert_eq!(told.next().await, Some(Event::Heard("hi".into())));
                out.unbounded_send(Out::Send(wire::result("Done.", "d1"))).unwrap();
                out.unbounded_send(Out::Close).unwrap();
                let mut last = Vec::new();
                while last.len() < 2 {
                    last.extend(Some(heard(&mut socket).await).filter(|m| m["type"] != "session.input_audio.append"));
                }
                assert_eq!(last[0], json!({ "type": "session.commentary.append", "content": "Done.", "delegation_id": "d1" }));
                assert_eq!(last[1], json!({ "type": "session.close" }));
                tell(&mut socket, json!({ "type": "session.closed" })).await;
            };
            let (ended, ()) = futures::join!(app, service);
            ended.unwrap();
        });
        assert_eq!(sound.speaker.lock().queue.len(), 4, "the voice's sound goes to the speaker");
    }

    async fn heard(socket: &mut WebSocketStream<TcpStream>) -> Json {
        serde_json::from_str(socket.next().await.unwrap().unwrap().to_text().unwrap()).unwrap()
    }

    async fn tell(socket: &mut WebSocketStream<TcpStream>, event: Json) {
        socket.send(message(&event)).await.unwrap();
    }
}
