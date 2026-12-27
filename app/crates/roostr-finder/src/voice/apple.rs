//! The microphone's permission (macOS and iOS) and the iPhone's audio session.

use std::sync::mpsc;

use anyhow::{Context as _, Result};
#[cfg(target_os = "ios")]
use anyhow::anyhow;
use block2::RcBlock;
use objc2::runtime::Bool;
use objc2_av_foundation::{AVAuthorizationStatus, AVCaptureDevice, AVMediaTypeAudio};

/// Whether the microphone may be used; waits for the person's answer if they haven't been asked.
pub(super) fn microphone_allowed() -> Result<bool> {
    // SAFETY: a framework constant, read-only.
    let audio = unsafe { AVMediaTypeAudio }.context("no audio media type")?;
    // SAFETY: `audio` is AVMediaTypeAudio, one of the two types the call accepts.
    let status = unsafe { AVCaptureDevice::authorizationStatusForMediaType(audio) };
    if status != AVAuthorizationStatus::NotDetermined {
        return Ok(status == AVAuthorizationStatus::Authorized);
    }
    let (tx, rx) = mpsc::channel();
    let answered = RcBlock::new(move |granted: Bool| {
        let _ = tx.send(granted.as_bool());
    });
    // SAFETY: as above; the handler runs once on some dispatch queue and only sends.
    unsafe { AVCaptureDevice::requestAccessForMediaType_completionHandler(audio, &answered) };
    Ok(rx.recv().unwrap_or(false))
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
        let constants = unsafe { AVAudioSessionCategoryPlayAndRecord.zip(AVAudioSessionModeDefault) };
        let (category, mode) = constants.context("no audio session category")?;
        let options = Options::DefaultToSpeaker | Options::AllowBluetoothHFP;
        // SAFETY: valid category, mode and options for play-and-record.
        let set = unsafe {
            session.setCategory_mode_options_error(category, mode, options).and_then(|()| session.setActive_error(true))
        };
        set.map_err(|error| anyhow!("Couldn't set up the audio: {error:?}"))?;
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
            let (category, mode) = (NSString::from_str(&self.category), NSString::from_str(&self.mode));
            if let Err(error) = session.setCategory_mode_options_error(&category, &mode, self.options) {
                log::warn!("voice: audio session category restore: {error:?}");
            }
        }
    }
}
