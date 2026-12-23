//! The iPhone's own sheets, for both iPhone apps (`roostr-ios` and the NSH app).
//!
//! - [`pickers`]: the photo library, camera and Files behind "add a file".
//! - [`open`]: a file in the system's viewer, which also plays sound and video.
//! - [`share`]: the share sheet, which also saves to Files and Photos.

#![cfg(target_os = "ios")]

mod picker;
mod viewer;

pub use picker::pickers;
pub use viewer::{open, share};

use objc2::MainThreadMarker;
use objc2::rc::Retained;
use objc2_ui_kit::{UIApplication, UIViewController, UIWindowScene};

/// What a sheet is shown over: the topmost controller of the window in front.
fn top(mtm: MainThreadMarker) -> Option<Retained<UIViewController>> {
    let scenes = UIApplication::sharedApplication(mtm).connectedScenes();
    let window = scenes
        .iter()
        .filter_map(|scene| scene.downcast::<UIWindowScene>().ok())
        .find_map(|scene| scene.windows().iter().find(|w| w.isKeyWindow()))?;
    let mut top = window.rootViewController()?;
    while let Some(next) = top.presentedViewController() {
        if next.isBeingDismissed() {
            break;
        }
        top = next;
    }
    Some(top)
}
