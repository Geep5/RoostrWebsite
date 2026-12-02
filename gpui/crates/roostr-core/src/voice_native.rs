//! The voice on desktop and iPhone: the Live API's primary WebSocket on a thread of its own
//! (`async_io::block_on`, the socket stack of roostr-nostr's relays), the microphone and the
//! speaker through cpal.
//!
//! The session's thread opens the audio (asking for the microphone first), connects, sends
//! `session.start`, then writes what the app and the microphone queue and reads the server's
//! events: [`voice::parse_event`] for the app, `session.output_audio.delta` straight into the
//! speaker's queue. It ends on `session.closed`, a lost connection or a failed start, stops the
//! audio and says `State(Closed)` last.
//!
//! Audio runs at the devices' own rates, resampled linearly to and from [`RATE`]: the
//! microphone downmixed to mono and sent in [`CHUNK`]s only while talking (its stream paused
//! otherwise). The session's timeline moves only with input audio, so between turns it hears
//! generated silence on a [`CHUNK_TIME`] clock - without it a commentary is never spoken. The
//! voice's audio is just as continuous (silence between its turns), so `Speaking` follows the
//! loud part of it reaching the speaker, not the queue running dry.

use std::collections::VecDeque;
use std::pin::{Pin, pin};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, LazyLock};
use std::task::Poll;
use std::time::Duration;

use anyhow::{Context, Result, anyhow};
use async_net::TcpStream;
use async_tungstenite::WebSocketStream;
use async_tungstenite::tungstenite::client::IntoClientRequest;
use async_tungstenite::tungstenite::http::HeaderValue;
use async_tungstenite::tungstenite::{self, Message};
use base64::Engine;
use base64::engine::general_purpose::STANDARD as BASE64;
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};
use futures::StreamExt;
use futures::channel::mpsc::{UnboundedReceiver, UnboundedSender, unbounded};
use futures::future::{Either, poll_fn, select};
use futures_rustls::TlsConnector;
use futures_rustls::client::TlsStream;
use futures_rustls::rustls::pki_types::ServerName;
use futures_rustls::rustls::{self, ClientConfig, RootCertStore};
use parking_lot::Mutex;
use serde_json::{Value as Json, json};

use crate::voice::{self, RATE, VoiceEvent, VoiceState};

const HOST: &str = "api.openai.com";
const URL: &str = "wss://api.openai.com/v1/live/sessions";
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
/// How long `session.close` may take to come back as `session.closed`.
const CLOSE_TIMEOUT: Duration = Duration::from_secs(5);
/// Microphone PCM per `session.input_audio.append`: 100 ms.
const CHUNK: usize = RATE as usize / 10;
const CHUNK_TIME: Duration = Duration::from_millis(100);
/// The voice's audio queued before playing (again) after the queue ran dry: it arrives in
/// 100 ms pieces with gaps of up to ~225 ms, so a thinner buffer runs dry mid-word.
const PRIME: usize = RATE as usize * 4 / 10;
/// More queued than this (2 s) drops the oldest, so latency stays bounded.
const MAX_BACKLOG: usize = RATE as usize * 2;
/// A piece of the voice's audio with a sample this loud is speech (the voice streams
/// silence between its turns).
const LOUD: u16 = 200;
/// The voice has finished speaking once nothing loud has played for this long, so pauses
/// between its words don't flicker `Speaking`.
const SPEAKER_QUIET: Duration = Duration::from_millis(500);

#[cfg(target_os = "ios")]
const MIC_DENIED: &str = "Roostr can't use the microphone. Turn it on in Settings > Roostr.";
#[cfg(not(target_os = "ios"))]
const MIC_DENIED: &str = "Roostr can't use the microphone. Allow it in System Settings > Privacy & Security > Microphone.";

/// A live voice session over the WebSocket. Dropping it closes the session.
pub struct Session {
    shared: Arc<Shared>,
}

impl Session {
    pub fn open(key: &str, session: Json) -> Result<(Session, UnboundedReceiver<VoiceEvent>)> {
        let (events, rx) = unbounded();
        let (out, queue) = unbounded();
        let shared = Arc::new(Shared {
            events,
            out,
            ready: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            speaking: AtomicBool::new(false),
            mic: Mutex::new(Mic::default()),
            speaker: Mutex::new(Speaker::new(RATE)),
            audio: Mutex::new(None),
        });
        shared.emit(VoiceEvent::State(VoiceState::Connecting));
        shared.queue(Out::Event(
            json!({ "type": "session.start", "session": session }),
        ));
        let key = key.to_string();
        let thread = shared.clone();
        std::thread::Builder::new()
            .name("roostr-voice".into())
            .spawn(move || async_io::block_on(run(thread, key, queue)))
            .context("no voice thread")?;
        Ok((Session { shared }, rx))
    }

    /// The microphone reaches the session only while `on`; otherwise the session hears
    /// silence. Pressing again cuts off what the voice still had queued.
    pub fn talk(&self, on: bool) {
        let shared = &self.shared;
        // Audio before the microphone's state: the input callback takes only the latter, and
        // pausing the stream waits for that callback.
        let audio = shared.audio.lock();
        {
            let mut mic = shared.mic.lock();
            if mic.talking == on {
                return;
            }
            mic.talking = on;
            if on {
                mic.pending.clear();
                shared.speaker.lock().clear();
            } else if shared.ready.load(Ordering::Acquire) {
                let rest = std::mem::take(&mut mic.pending);
                if !rest.is_empty() {
                    shared.queue(Out::Mic(rest));
                }
            }
        }
        if let Some(audio) = audio.as_ref() {
            let result = if on {
                audio.input.play()
            } else {
                audio.input.pause()
            };
            if let Err(error) = result {
                log::warn!(
                    "voice: microphone {}: {error}",
                    if on { "start" } else { "pause" }
                );
            }
        }
    }

    pub fn send(&self, event: Json) {
        self.shared.queue(Out::Event(event));
    }

    /// Ask the session to end (`session.close`) and stop the audio at once.
    pub fn close(&self) {
        if !self.shared.closing.swap(true, Ordering::AcqRel) {
            self.shared.queue(Out::Close);
        }
        let audio = self.shared.audio.lock().take();
        drop(audio);
    }
}

impl Drop for Session {
    fn drop(&mut self) {
        self.close();
    }
}

/// What the session's thread writes.
enum Out {
    Event(Json),
    /// PCM16 mono at [`RATE`].
    Mic(Vec<i16>),
    Close,
}

/// What the app, the session's thread and the audio callbacks share.
struct Shared {
    events: UnboundedSender<VoiceEvent>,
    out: UnboundedSender<Out>,
    /// `session.started` seen: the microphone may reach the session.
    ready: AtomicBool,
    /// [`Session::close`] called.
    closing: AtomicBool,
    /// `Speaking(true)` said and not yet taken back (changed under the speaker's lock).
    speaking: AtomicBool,
    mic: Mutex<Mic>,
    speaker: Mutex<Speaker>,
    /// The open streams; taking them out stops them.
    audio: Mutex<Option<Audio>>,
}

impl Shared {
    fn emit(&self, event: VoiceEvent) {
        let _ = self.events.unbounded_send(event);
    }

    fn queue(&self, out: Out) {
        let _ = self.out.unbounded_send(out);
    }

    /// The input callback: while talking, `data` downmixed and resampled into chunks.
    fn hear<T>(&self, data: &[T], channels: usize)
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        if !self.ready.load(Ordering::Acquire) {
            return;
        }
        let mut mic = self.mic.lock();
        if !mic.talking {
            return;
        }
        let Mic {
            pending, resampler, ..
        } = &mut *mic;
        for frame in data.chunks(channels) {
            let mono =
                frame.iter().map(|&s| s.to_sample::<f32>()).sum::<f32>() / frame.len() as f32;
            resampler.push(mono, |s| pending.push(pcm16(s)));
        }
        while pending.len() >= CHUNK {
            let rest = pending.split_off(CHUNK);
            self.queue(Out::Mic(std::mem::replace(pending, rest)));
        }
    }

    /// The output callback: the voice's queue at the device's rate, every channel alike;
    /// `Speaking` follows the loud part of it actually playing.
    fn play<T>(&self, data: &mut [T], channels: usize)
    where
        T: SizedSample + FromSample<f32>,
    {
        let mut speaker = self.speaker.lock();
        for frame in data.chunks_mut(channels) {
            let sample = speaker.next().unwrap_or(0.0);
            frame.fill(T::from_sample(sample));
        }
        if speaker.loud > 0 && !speaker.priming {
            speaker.quiet = 0;
            if !self.speaking.swap(true, Ordering::AcqRel) {
                self.emit(VoiceEvent::Speaking(true));
            }
        } else if self.speaking.load(Ordering::Acquire) {
            speaker.quiet += data.len() / channels.max(1);
            if speaker.quiet >= speaker.quiet_limit {
                self.speaking.store(false, Ordering::Release);
                self.emit(VoiceEvent::Speaking(false));
            }
        }
    }

    /// A stream's error: the ones that lose audio reach the app.
    fn audio_failed(&self, error: cpal::Error) {
        match error.kind() {
            ErrorKind::Xrun | ErrorKind::DeviceChanged | ErrorKind::RealtimeDenied => {
                log::debug!("voice audio: {error}");
            }
            _ => self.emit(VoiceEvent::Error(format!("Audio stopped: {error}"))),
        }
    }

    /// One server event. True on `session.closed`; `failed` notes a server error.
    fn receive(&self, text: &str, failed: &mut bool) -> bool {
        let Ok(event) = serde_json::from_str::<Json>(text) else {
            log::warn!("voice: unreadable server event");
            return false;
        };
        match event["type"].as_str().unwrap_or_default() {
            "session.output_audio.delta" => {
                let Some(Ok(bytes)) = event["delta"].as_str().map(|d| BASE64.decode(d)) else {
                    return false;
                };
                let pcm = bytes
                    .as_chunks::<2>()
                    .0
                    .iter()
                    .map(|&b| i16::from_le_bytes(b));
                let loud = pcm.clone().any(|s| s.unsigned_abs() >= LOUD);
                self.speaker.lock().push(pcm, loud);
            }
            "session.closed" => return true,
            "session.started" => {
                self.ready.store(true, Ordering::Release);
                self.emit(VoiceEvent::State(VoiceState::Ready));
            }
            _ => {
                if let Some(event) = voice::parse_event(&event) {
                    *failed |= matches!(event, VoiceEvent::Error(_));
                    self.emit(event);
                }
            }
        }
        false
    }
}

#[derive(Default)]
struct Mic {
    talking: bool,
    /// PCM16 at [`RATE`] not yet a whole chunk.
    pending: Vec<i16>,
    resampler: Resampler,
}

/// The voice's PCM16 at [`RATE`], played at the device's rate through a jitter buffer.
struct Speaker {
    queue: VecDeque<i16>,
    /// Waiting for [`PRIME`] samples before playing.
    priming: bool,
    /// Input samples per output frame.
    step: f64,
    /// Where the next frame falls between `queue[0]` and `queue[1]`.
    pos: f64,
    /// Queued samples up to the end of the last loud piece.
    loud: usize,
    /// Output frames since anything loud played, and how many mean the voice has finished.
    quiet: usize,
    quiet_limit: usize,
}

impl Speaker {
    fn new(device_rate: u32) -> Speaker {
        Speaker {
            queue: VecDeque::new(),
            priming: true,
            step: f64::from(RATE) / f64::from(device_rate),
            pos: 0.0,
            loud: 0,
            quiet: 0,
            quiet_limit: (u128::from(device_rate) * SPEAKER_QUIET.as_millis() / 1000) as usize,
        }
    }

    fn push(&mut self, pcm: impl Iterator<Item = i16>, loud: bool) {
        self.queue.extend(pcm);
        if loud {
            self.loud = self.queue.len();
        }
        if let Some(excess) = self.queue.len().checked_sub(MAX_BACKLOG) {
            self.queue.drain(..excess);
            self.loud = self.loud.saturating_sub(excess);
        }
    }

    fn clear(&mut self) {
        self.queue.clear();
        self.priming = true;
        self.pos = 0.0;
        self.loud = 0;
    }

    fn next(&mut self) -> Option<f32> {
        if self.priming {
            if self.queue.len() < PRIME {
                return None;
            }
            self.priming = false;
        }
        while self.pos >= 1.0 && self.queue.len() > 1 {
            self.queue.pop_front();
            self.loud = self.loud.saturating_sub(1);
            self.pos -= 1.0;
        }
        let (Some(&a), Some(&b)) = (self.queue.front(), self.queue.get(1)) else {
            self.priming = true;
            return None;
        };
        let (a, b) = (f32::from(a), f32::from(b));
        let sample = (a + (b - a) * self.pos as f32) / 32_768.0;
        self.pos += self.step;
        Some(sample)
    }
}

/// Linear interpolation from one rate to another, a sample at a time across callbacks.
struct Resampler {
    /// Input samples per output sample.
    step: f64,
    /// Where the next output falls after `prev`, in input samples.
    pos: f64,
    prev: f32,
}

impl Resampler {
    fn new(from: u32, to: u32) -> Resampler {
        Resampler {
            step: f64::from(from) / f64::from(to),
            pos: 0.0,
            prev: 0.0,
        }
    }

    /// Feed one input sample; `emit` gets the outputs due up to it.
    fn push(&mut self, sample: f32, mut emit: impl FnMut(f32)) {
        while self.pos < 1.0 {
            emit(self.prev + (sample - self.prev) * self.pos as f32);
            self.pos += self.step;
        }
        self.pos -= 1.0;
        self.prev = sample;
    }
}

impl Default for Resampler {
    fn default() -> Resampler {
        Resampler::new(RATE, RATE)
    }
}

fn pcm16(sample: f32) -> i16 {
    (sample.clamp(-1.0, 1.0) * 32_767.0) as i16
}

/// The open audio; dropped in field order: streams first, then the iPhone's audio session.
struct Audio {
    input: cpal::Stream,
    _output: cpal::Stream,
    #[cfg(target_os = "ios")]
    _session: apple::AudioSession,
}

/// Open the microphone (paused until talking) and the speaker. `None`: the session was closed
/// while the system asked for the microphone.
fn open_audio(shared: &Arc<Shared>) -> Result<Option<Audio>> {
    #[cfg(target_vendor = "apple")]
    if !apple::microphone_allowed(&shared.closing)? {
        return Ok(None);
    }
    #[cfg(target_os = "ios")]
    let session = apple::AudioSession::enter()?;
    let host = cpal::default_host();
    let mic = host
        .default_input_device()
        .ok_or_else(|| anyhow!("No microphone found."))?;
    let speaker = host
        .default_output_device()
        .ok_or_else(|| anyhow!("No speaker found."))?;
    let input = open_input(shared, &mic).map_err(audio_error("microphone"))?;
    if let Err(error) = input.pause() {
        log::debug!("voice: microphone pause: {error}");
    }
    let output = open_output(shared, &speaker).map_err(audio_error("speaker"))?;
    output.play().map_err(audio_error("speaker"))?;
    Ok(Some(Audio {
        input,
        _output: output,
        #[cfg(target_os = "ios")]
        _session: session,
    }))
}

fn audio_error(what: &'static str) -> impl Fn(cpal::Error) -> anyhow::Error {
    move |error| match error.kind() {
        ErrorKind::PermissionDenied => anyhow!(MIC_DENIED),
        _ => anyhow!("Couldn't open the {what}: {error}"),
    }
}

fn open_input(shared: &Arc<Shared>, device: &cpal::Device) -> Result<cpal::Stream, cpal::Error> {
    fn build<T>(
        shared: &Arc<Shared>,
        device: &cpal::Device,
        config: cpal::StreamConfig,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample,
        f32: FromSample<T>,
    {
        let channels = usize::from(config.channels.max(1));
        let (data, errors) = (shared.clone(), shared.clone());
        device.build_input_stream::<T, _, _>(
            config,
            move |samples, _| data.hear(samples, channels),
            move |error| errors.audio_failed(error),
            None,
        )
    }
    let supported = device.default_input_config()?;
    let config = supported.config();
    shared.mic.lock().resampler = Resampler::new(config.sample_rate, RATE);
    match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(shared, device, config),
        SampleFormat::I16 => build::<i16>(shared, device, config),
        SampleFormat::I32 => build::<i32>(shared, device, config),
        SampleFormat::U16 => build::<u16>(shared, device, config),
        format => Err(unsupported(format)),
    }
}

fn open_output(shared: &Arc<Shared>, device: &cpal::Device) -> Result<cpal::Stream, cpal::Error> {
    fn build<T>(
        shared: &Arc<Shared>,
        device: &cpal::Device,
        config: cpal::StreamConfig,
    ) -> Result<cpal::Stream, cpal::Error>
    where
        T: SizedSample + FromSample<f32>,
    {
        let channels = usize::from(config.channels.max(1));
        let (data, errors) = (shared.clone(), shared.clone());
        device.build_output_stream::<T, _, _>(
            config,
            move |samples, _| data.play(samples, channels),
            move |error| errors.audio_failed(error),
            None,
        )
    }
    let supported = device.default_output_config()?;
    let config = supported.config();
    *shared.speaker.lock() = Speaker::new(config.sample_rate);
    match supported.sample_format() {
        SampleFormat::F32 => build::<f32>(shared, device, config),
        SampleFormat::I16 => build::<i16>(shared, device, config),
        SampleFormat::I32 => build::<i32>(shared, device, config),
        SampleFormat::U16 => build::<u16>(shared, device, config),
        format => Err(unsupported(format)),
    }
}

fn unsupported(format: SampleFormat) -> cpal::Error {
    cpal::Error::with_message(ErrorKind::UnsupportedConfig, format!("{format} samples"))
}

/// The session's thread: audio, then the conversation, then `State(Closed)`.
async fn run(shared: Arc<Shared>, key: String, mut queue: UnboundedReceiver<Out>) {
    let result = match open_audio(&shared) {
        Ok(Some(audio)) if !shared.closing.load(Ordering::Acquire) => {
            *shared.audio.lock() = Some(audio);
            converse(&shared, &key, &mut queue).await
        }
        Ok(_) => Ok(()),
        Err(error) => Err(error),
    };
    let audio = shared.audio.lock().take();
    drop(audio);
    shared.ready.store(false, Ordering::Release);
    {
        let _speaker = shared.speaker.lock();
        if shared.speaking.swap(false, Ordering::AcqRel) {
            shared.emit(VoiceEvent::Speaking(false));
        }
    }
    if let Err(error) = result {
        shared.emit(VoiceEvent::Error(format!("{error:#}")));
    }
    shared.emit(VoiceEvent::State(VoiceState::Closed));
    shared.events.close_channel();
}

enum Step {
    Inbound(Option<Result<Message, tungstenite::Error>>),
    Outbound(Option<Out>),
    /// Another [`CHUNK_TIME`] has passed.
    Tick,
    CloseExpired,
}

/// The session's timeline moves only with input audio: a commentary isn't spoken while none
/// arrives. So when nobody is talking the session hears silence, a chunk per [`CHUNK_TIME`].
fn silence() -> String {
    let audio = BASE64.encode([0u8; CHUNK * 2]);
    json!({ "type": "session.input_audio.append", "audio": audio }).to_string()
}

async fn converse(shared: &Shared, key: &str, queue: &mut UnboundedReceiver<Out>) -> Result<()> {
    let socket = within(CONNECT_TIMEOUT, connect(key))
        .await
        .ok_or_else(|| anyhow!("Couldn't reach the voice service (timed out)."))??;
    let (mut sink, mut stream) = socket.split();
    let silence = silence();
    let mut clock = async_io::Timer::interval(CHUNK_TIME);
    // Set once `session.close` is sent: the time left for `session.closed`.
    let mut closing: Option<async_io::Timer> = None;
    let mut failed = false;
    let result = loop {
        let step = poll_fn(|cx| {
            if let Poll::Ready(message) = stream.poll_next_unpin(cx) {
                return Poll::Ready(Step::Inbound(message));
            }
            if let Some(timer) = closing.as_mut() {
                if Pin::new(timer).poll(cx).is_ready() {
                    return Poll::Ready(Step::CloseExpired);
                }
            } else if let Poll::Ready(out) = queue.poll_next_unpin(cx) {
                return Poll::Ready(Step::Outbound(out));
            } else if clock.poll_next_unpin(cx).is_ready() {
                return Poll::Ready(Step::Tick);
            }
            Poll::Pending
        })
        .await;
        let text = match step {
            Step::Inbound(Some(Ok(Message::Text(text)))) => text,
            Step::Inbound(Some(Ok(Message::Close(frame)))) => {
                break match frame {
                    _ if closing.is_some() || failed => Ok(()),
                    Some(frame) if !frame.reason.is_empty() => {
                        Err(anyhow!("The voice service hung up: {}", frame.reason))
                    }
                    _ => Err(anyhow!("The voice service hung up.")),
                };
            }
            Step::Inbound(Some(Ok(_))) => continue,
            Step::Inbound(Some(Err(error))) => {
                break Err(anyhow!("The voice connection failed: {error}"));
            }
            Step::Inbound(None) if closing.is_some() || failed => break Ok(()),
            Step::Inbound(None) => break Err(anyhow!("The voice connection dropped.")),
            Step::Outbound(Some(Out::Event(event))) => {
                if let Err(error) = sink.send(Message::text(event.to_string())).await {
                    break Err(anyhow!("The voice connection failed: {error}"));
                }
                continue;
            }
            Step::Outbound(Some(Out::Mic(pcm))) => {
                let bytes: Vec<u8> = pcm.iter().flat_map(|s| s.to_le_bytes()).collect();
                let event =
                    json!({ "type": "session.input_audio.append", "audio": BASE64.encode(bytes) });
                if let Err(error) = sink.send(Message::text(event.to_string())).await {
                    break Err(anyhow!("The voice connection failed: {error}"));
                }
                continue;
            }
            Step::Tick => {
                let talking = shared.mic.lock().talking;
                if shared.ready.load(Ordering::Acquire)
                    && !talking
                    && let Err(error) = sink.send(Message::text(silence.clone())).await
                {
                    break Err(anyhow!("The voice connection failed: {error}"));
                }
                continue;
            }
            Step::Outbound(Some(Out::Close) | None) => {
                let close = json!({ "type": "session.close" }).to_string();
                if sink.send(Message::text(close)).await.is_err() {
                    break Ok(());
                }
                closing = Some(async_io::Timer::after(CLOSE_TIMEOUT));
                continue;
            }
            Step::CloseExpired => break Ok(()),
        };
        if shared.receive(text.as_str(), &mut failed) {
            break Ok(());
        }
    };
    let _ = within(Duration::from_secs(1), sink.close(None)).await;
    result
}

/// `future`, unless `limit` passes first.
async fn within<F: Future>(limit: Duration, future: F) -> Option<F::Output> {
    match select(pin!(future), async_io::Timer::after(limit)).await {
        Either::Left((output, _)) => Some(output),
        Either::Right(_) => None,
    }
}

async fn connect(key: &str) -> Result<WebSocketStream<TlsStream<TcpStream>>> {
    let unreachable = "Couldn't reach the voice service";
    let tcp = TcpStream::connect((HOST, 443)).await.context(unreachable)?;
    let _ = tcp.set_nodelay(true);
    let tls = TlsConnector::from(TLS_CONFIG.clone())
        .connect(ServerName::try_from(HOST)?, tcp)
        .await
        .context(unreachable)?;
    let mut request = URL.into_client_request()?;
    let bearer = HeaderValue::from_str(&format!("Bearer {key}"))
        .context("The OpenAI key isn't valid text.")?;
    request.headers_mut().insert("Authorization", bearer);
    match async_tungstenite::client_async(request, tls).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(response)) if response.status() == 401 => {
            Err(anyhow!("OpenAI didn't accept the key."))
        }
        Err(error) => Err(anyhow!("{unreachable}: {error}")),
    }
}

/// One TLS client configuration per process: ring, the Mozilla roots.
static TLS_CONFIG: LazyLock<Arc<ClientConfig>> = LazyLock::new(|| {
    let roots = RootCertStore {
        roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
    };
    let config =
        ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
            .with_safe_default_protocol_versions()
            .expect("ring supports the default TLS versions")
            .with_root_certificates(roots)
            .with_no_client_auth();
    Arc::new(config)
});

/// The microphone permission (macOS and iOS) and the iPhone's audio session.
#[cfg(target_vendor = "apple")]
mod apple {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::sync::mpsc::{self, RecvTimeoutError};
    use std::time::Duration;

    use anyhow::{Result, anyhow, bail};
    use block2::RcBlock;
    use objc2::runtime::Bool;
    use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

    use super::MIC_DENIED;

    /// Whether the microphone may be used, asking the person if they haven't been asked yet.
    /// `Ok(false)`: `closing` was set while waiting for their answer.
    pub(super) fn microphone_allowed(closing: &AtomicBool) -> Result<bool> {
        // SAFETY: a framework constant, read-only.
        let audio = unsafe { AVMediaTypeAudio }.ok_or_else(|| anyhow!("no audio media type"))?;
        // SAFETY: `audio` is AVMediaTypeAudio, one of the two types the call accepts.
        let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
        if status == AVAuthorizationStatus::Authorized {
            return Ok(true);
        }
        if status != AVAuthorizationStatus::NotDetermined {
            bail!(MIC_DENIED);
        }
        let (tx, rx) = mpsc::channel();
        let answered = RcBlock::new(move |granted: Bool| {
            let _ = tx.send(granted.as_bool());
        });
        // SAFETY: as above; the handler runs once on some dispatch queue and only sends.
        unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &answered) };
        loop {
            match rx.recv_timeout(Duration::from_millis(250)) {
                Ok(true) => return Ok(true),
                Ok(false) | Err(RecvTimeoutError::Disconnected) => bail!(MIC_DENIED),
                Err(RecvTimeoutError::Timeout) if closing.load(Ordering::Acquire) => {
                    return Ok(false);
                }
                Err(RecvTimeoutError::Timeout) => {}
            }
        }
    }

    /// While alive, the app's audio session plays and records (speaker by default, Bluetooth
    /// headsets allowed); dropping it deactivates the session and restores its category.
    #[cfg(target_os = "ios")]
    pub(super) struct AudioSession {
        category: String,
        mode: String,
        options: objc2_avf_audio::AVAudioSessionCategoryOptions,
    }

    #[cfg(target_os = "ios")]
    impl AudioSession {
        pub(super) fn enter() -> Result<AudioSession> {
            use objc2_avf_audio::{
                AVAudioSession, AVAudioSessionCategoryOptions as Options,
                AVAudioSessionCategoryPlayAndRecord, AVAudioSessionModeDefault,
            };
            // SAFETY: the process's audio session; these calls are thread-safe.
            let session = unsafe { AVAudioSession::sharedInstance() };
            let previous = unsafe {
                AudioSession {
                    category: session.category().to_string(),
                    mode: session.mode().to_string(),
                    options: session.categoryOptions(),
                }
            };
            // SAFETY: framework constants, read-only.
            let (category, mode) = unsafe {
                (
                    AVAudioSessionCategoryPlayAndRecord,
                    AVAudioSessionModeDefault,
                )
            };
            let (category, mode) = category
                .zip(mode)
                .ok_or_else(|| anyhow!("no audio session category"))?;
            // SAFETY: valid category, mode and options for play-and-record.
            unsafe {
                session.setCategory_mode_options_error(
                    category,
                    mode,
                    Options::DefaultToSpeaker | Options::AllowBluetoothHFP,
                )
            }
            .map_err(|error| anyhow!("Couldn't set up the audio: {error:?}"))?;
            // SAFETY: as above.
            unsafe { session.setActive_error(true) }
                .map_err(|error| anyhow!("Couldn't start the audio: {error:?}"))?;
            Ok(previous)
        }
    }

    #[cfg(target_os = "ios")]
    impl Drop for AudioSession {
        fn drop(&mut self) {
            use objc2_avf_audio::{AVAudioSession, AVAudioSessionSetActiveOptions};
            use objc2_foundation::NSString;
            // SAFETY: as in `enter`; the category and mode are the session's own earlier ones.
            unsafe {
                let session = AVAudioSession::sharedInstance();
                if let Err(error) = session.setActive_withOptions_error(
                    false,
                    AVAudioSessionSetActiveOptions::NotifyOthersOnDeactivation,
                ) {
                    log::debug!("voice: audio session deactivation: {error:?}");
                }
                let (category, mode) = (
                    NSString::from_str(&self.category),
                    NSString::from_str(&self.mode),
                );
                if let Err(error) =
                    session.setCategory_mode_options_error(&category, &mode, self.options)
                {
                    log::warn!("voice: audio session category restore: {error:?}");
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resampler_keeps_the_rate() {
        let mut down = Resampler::new(48_000, RATE);
        let mut out = Vec::new();
        for i in 0..4800 {
            down.push((i % 2) as f32, |s| out.push(s));
        }
        assert_eq!(out.len(), 2400);
        let mut up = Resampler::new(16_000, RATE);
        let mut out = Vec::new();
        for _ in 0..1600 {
            up.push(0.5, |s| out.push(s));
        }
        assert!(out.len().abs_diff(2400) <= 1, "{} samples", out.len());
        assert!(out[2..].iter().all(|&s| (s - 0.5).abs() < 1e-6));
    }

    #[test]
    fn speaker_primes_tracks_speech_and_bounds_its_backlog() {
        let mut speaker = Speaker::new(RATE);
        speaker.push(std::iter::repeat_n(1000, PRIME - 1), true);
        assert_eq!(speaker.next(), None, "waits for a primed buffer");
        speaker.push(std::iter::once(1000), false);
        assert_eq!(speaker.next(), Some(1000.0 / 32_768.0));
        assert_eq!(speaker.loud, PRIME - 1);
        speaker.push(std::iter::repeat_n(0, MAX_BACKLOG), false);
        assert_eq!(speaker.queue.len(), MAX_BACKLOG);
        assert_eq!(speaker.loud, 0, "the speech was dropped as backlog");
        speaker.clear();
        assert_eq!(speaker.next(), None);
    }
}
