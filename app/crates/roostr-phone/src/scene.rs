//! The window scene of an app this one was installed over.
//!
//! iOS restores a scene with the delegate class its session was made with, and asks the app
//! which one it wants only for a new session (iOS 27: also once the app's version changed). A
//! phone that had the SwiftUI app then opens on a delegate that hosts nothing: a black screen.
//! UIKit says so right after connecting the scene, and it gets this app's delegate here.

use std::ptr::NonNull;

use block2::RcBlock;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyClass, NSObject, NSObjectProtocol};
use objc2::{MainThreadMarker, msg_send, sel};
use objc2_foundation::{NSNotification, NSNotificationCenter};
use objc2_ui_kit::{UIApplication, UISceneWillConnectNotification};

/// Follows the scenes that connect, for the life of the app. Call before UIKit starts.
pub fn take_over_restored() {
    let connected = RcBlock::new(|notification: NonNull<NSNotification>| {
        // SAFETY: UIKit passes a valid notification, on the main thread.
        let scene = unsafe { notification.as_ref() }.object();
        if let (Some(scene), Some(mtm)) = (scene.and_then(|s| s.downcast::<NSObject>().ok()), MainThreadMarker::new()) {
            take_over(&scene, mtm);
        }
    });
    // SAFETY: UIKit's own notification; the block lives as long as the observer, forever.
    let observer = unsafe {
        NSNotificationCenter::defaultCenter().addObserverForName_object_queue_usingBlock(
            Some(UISceneWillConnectNotification),
            None,
            None,
            &connected,
        )
    };
    std::mem::forget(observer);
}

/// Gives `scene` the delegate the app asks for with a new session, unless it has it.
fn take_over(scene: &NSObject, mtm: MainThreadMarker) {
    let shared = UIApplication::sharedApplication(mtm);
    // SAFETY: the app's delegate lives as long as the app.
    let Some(app) = (unsafe { shared.delegate() }) else { return };
    if !app.respondsToSelector(sel!(application:configurationForConnectingSceneSession:options:)) {
        return;
    }
    // SAFETY: documented UIKit messages with the types they take. The options the scene came
    // with went to the other delegate; an empty set stands in.
    unsafe {
        let session: Retained<NSObject> = msg_send![scene, session];
        let Some(options) = AnyClass::get(c"UISceneConnectionOptions") else { return };
        let options: Allocated<NSObject> = msg_send![options, alloc];
        let options: Retained<NSObject> = msg_send![options, init];
        let wanted: Retained<NSObject> =
            msg_send![&*app, application: &*shared, configurationForConnectingSceneSession: &*session, options: &*options];
        let Some(class): Option<&AnyClass> = msg_send![&*wanted, delegateClass] else { return };
        let delegate: Option<Retained<NSObject>> = msg_send![scene, delegate];
        if delegate.is_some_and(|d| d.isKindOfClass(class)) {
            return;
        }
        log::warn!("a window scene was restored with another app's delegate: taking it over");
        let delegate: Allocated<NSObject> = msg_send![class, alloc];
        let delegate: Retained<NSObject> = msg_send![delegate, init];
        let _: () = msg_send![scene, setDelegate: &*delegate];
        let _: () = msg_send![&*delegate, scene: scene, willConnectToSession: &*session, options: &*options];
    }
}
