//! Taps on reminders ([`roostr_phone::reminders`] schedules them), and how one shows while the
//! app is in front.

use std::cell::RefCell;

use block2::DynBlock;
use futures::channel::mpsc;
use objc2::rc::Retained;
use objc2::runtime::ProtocolObject;
use objc2::{AnyThread, DefinedClass, define_class, msg_send};
use objc2_foundation::{NSObject, NSObjectProtocol, NSString};
use objc2_user_notifications::{
    UNNotification, UNNotificationPresentationOptions, UNNotificationResponse,
    UNUserNotificationCenter, UNUserNotificationCenterDelegate,
};
use roostr_phone::reminders::OBJECT_KEY;

define_class!(
    #[unsafe(super = NSObject)]
    #[name = "RoostrNotificationDelegate"]
    #[ivars = mpsc::UnboundedSender<String>]
    struct Delegate;

    unsafe impl NSObjectProtocol for Delegate {}

    unsafe impl UNUserNotificationCenterDelegate for Delegate {
        #[unsafe(method(userNotificationCenter:willPresentNotification:withCompletionHandler:))]
        fn will_present(
            &self,
            _center: &UNUserNotificationCenter,
            _notification: &UNNotification,
            completion: &DynBlock<dyn Fn(UNNotificationPresentationOptions)>,
        ) {
            completion.call((
                UNNotificationPresentationOptions::Banner | UNNotificationPresentationOptions::Sound,
            ));
        }

        #[unsafe(method(userNotificationCenter:didReceiveNotificationResponse:withCompletionHandler:))]
        fn did_receive(
            &self,
            _center: &UNUserNotificationCenter,
            response: &UNNotificationResponse,
            completion: &DynBlock<dyn Fn()>,
        ) {
            let info = response.notification().request().content().userInfo();
            let key = NSString::from_str(OBJECT_KEY);
            let object_id = info
                .objectForKey(&key)
                .and_then(|value| value.downcast::<NSString>().ok());
            if let Some(object_id) = object_id {
                let _ = self.ivars().unbounded_send(object_id.to_string());
            }
            completion.call(());
        }
    }
);

thread_local! {
    /// The notification center holds its delegate weakly.
    static DELEGATE: RefCell<Option<Retained<Delegate>>> = const { RefCell::new(None) };
}

/// Become the notification center's delegate. Call before UIKit finishes
/// launching, so the tap that launched the app is delivered too. Yields
/// the object id of every tapped reminder.
pub fn install() -> mpsc::UnboundedReceiver<String> {
    let (tx, rx) = mpsc::unbounded();
    let delegate = Delegate::alloc().set_ivars(tx);
    let delegate: Retained<Delegate> = unsafe { msg_send![super(delegate), init] };
    UNUserNotificationCenter::currentNotificationCenter()
        .setDelegate(Some(ProtocolObject::from_ref(&*delegate)));
    DELEGATE.with_borrow_mut(|slot| *slot = Some(delegate));
    rx
}
