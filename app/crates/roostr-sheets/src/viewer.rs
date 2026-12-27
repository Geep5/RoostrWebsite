//! Looking at a file and handing it on, with the system's own sheets.

use std::cell::RefCell;
use std::path::Path;

use dispatch2::DispatchQueue;
use objc2::rc::Retained;
use objc2::runtime::{NSObject, NSObjectProtocol, ProtocolObject};
use objc2::{MainThreadMarker, MainThreadOnly, define_class, msg_send};
use objc2_core_foundation::{CGPoint, CGRect, CGSize};
use objc2_foundation::{NSArray, NSURL};
use objc2_ui_kit::{
    UIActivityViewController, UIDocumentInteractionController,
    UIDocumentInteractionControllerDelegate, UIViewController,
};

use crate::top;

thread_local! {
    /// The viewer that is up: the system keeps neither it nor its delegate.
    static VIEWING: RefCell<Option<(Retained<UIDocumentInteractionController>, Retained<Viewer>)>> =
        const { RefCell::new(None) };
}

/// Shows the file at `path` in the system's viewer, or, for a kind it can't show, the apps that
/// can.
pub fn open(path: &Path) {
    let path = path.to_owned();
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let Some(url) = NSURL::from_file_path(&path) else { return };
        let viewer = Viewer::new(mtm);
        let shown = UIDocumentInteractionController::interactionControllerWithURL(&url, mtm);
        shown.setDelegate(Some(ProtocolObject::from_ref(&*viewer)));
        VIEWING.set(Some((shown.clone(), viewer)));
        if !shown.presentPreviewAnimated(true) {
            share(&path);
        }
    });
}

/// The share sheet for the file at `path`: other apps, Files, Photos.
pub fn share(path: &Path) {
    let path = path.to_owned();
    DispatchQueue::main().exec_async(move || {
        let Some(mtm) = MainThreadMarker::new() else { return };
        let (Some(url), Some(top)) = (NSURL::from_file_path(&path), top(mtm)) else { return };
        let items = NSArray::from_slice(&[url.as_ref()]);
        // SAFETY: a file's address is something the share sheet takes.
        let sheet = unsafe {
            UIActivityViewController::initWithActivityItems_applicationActivities(
                UIActivityViewController::alloc(mtm),
                &items,
                None,
            )
        };
        // An iPad shows it as a popover, which has to point somewhere.
        if let (Some(popover), Some(view)) = (sheet.popoverPresentationController(), top.view()) {
            let size = view.bounds().size;
            popover.setSourceView(Some(&view));
            popover.setSourceRect(CGRect::new(
                CGPoint::new(size.width / 2.0, size.height / 2.0),
                CGSize::new(1.0, 1.0),
            ));
        }
        top.presentViewController_animated_completion(&sheet, true, None);
    });
}

define_class!(
    /// Tells the viewer what it is shown over.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "RoostrViewer"]
    struct Viewer;

    unsafe impl NSObjectProtocol for Viewer {}

    unsafe impl UIDocumentInteractionControllerDelegate for Viewer {
        #[unsafe(method_id(documentInteractionControllerViewControllerForPreview:))]
        fn over(&self, _shown: &UIDocumentInteractionController) -> Retained<UIViewController> {
            top(self.mtm()).unwrap_or_else(|| UIViewController::new(self.mtm()))
        }
    }
);

impl Viewer {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        // SAFETY: `NSObject`'s init.
        unsafe { msg_send![super(this), init] }
    }
}
