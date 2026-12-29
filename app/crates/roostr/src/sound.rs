//! The app's few sounds: what was done, sent, answered, opened or refused. They are Ruido's "glass"
//! cues (`sounds/`, MIT, https://ruido.ana.sh), recorded so every device plays the same ones. An
//! iPhone keeps them quiet in silent mode, and other apps' audio goes on.

use nsh_core::platform::Os;
use nsh_core::prelude::*;
use roostr_chat::live::now_ms;

use crate::live::peek;

/// The key of the preference, kept with this device's settings: on until it is turned off.
pub(crate) const KEY: &str = "sounds";
/// Answers that come together make one sound.
const APART: i64 = 1500;

#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Cue {
    /// An object is done.
    Done,
    /// A line of a list, or another box, is ticked.
    Tick,
    Sent,
    /// Someone else's line came into the open chat, or an object tagged this person.
    Reply,
    Open,
    Close,
    /// Another space or tab, what the sidebar opens, or a step back or forward.
    Go,
    Failed,
}

const FILES: [&[u8]; 8] = [
    include_bytes!("../sounds/done.wav"),
    include_bytes!("../sounds/tick.wav"),
    include_bytes!("../sounds/sent.wav"),
    include_bytes!("../sounds/reply.wav"),
    include_bytes!("../sounds/open.wav"),
    include_bytes!("../sounds/close.wav"),
    include_bytes!("../sounds/go.wav"),
    include_bytes!("../sounds/failed.wav"),
];
/// How loud each is on a computer. The files are as loud as a phone's small speaker needs them.
const DESK: [f32; FILES.len()] = [0.28, 0.121, 0.103, 0.174, 0.194, 0.187, 0.106, 0.355];

#[derive(Clone, Default)]
struct Loaded {
    sounds: [Option<Sound>; FILES.len()],
    /// When an answer last sounded.
    replied: i64,
}

/// Has every sound ready, so that one starts as it is asked for.
pub(crate) fn load() {
    let loaded = global::<Loaded>();
    for (at, bytes) in FILES.into_iter().enumerate() {
        spawn(async move {
            match load_sound(bytes).await {
                Ok(sound) => loaded.update(|l| l.sounds[at] = Some(sound)),
                Err(why) => log::debug!("no sound here: {}", why.message),
            }
        });
    }
}

pub(crate) fn on() -> bool {
    peek(|s| s.ui.get(KEY).unwrap_or(true))
}

/// Not from within [`crate::live::act`]: it reads the state.
pub(crate) fn play(cue: Cue) {
    if !on() {
        return;
    }
    let loaded = global::<Loaded>();
    if cue == Cue::Reply {
        let now = now_ms();
        if now - loaded.with_untracked(|l| l.replied) < APART {
            return;
        }
        loaded.update(|l| l.replied = now);
    }
    if let Some(sound) = loaded.with_untracked(|l| l.sounds[cue as usize].clone()) {
        let volume = if matches!(os(), Os::Ios | Os::Android) { 1.0 } else { DESK[cue as usize] };
        sound.play(volume, 1.0);
    }
}
