//! The pickers behind "add a file" ([`roostr_core::create::PickFile`]): the photo library
//! (`PHPickerViewController`), the camera (`UIImagePickerController`) and Files
//! (`UIDocumentPickerViewController`), presented over the window's root view controller.
//!
//! What the person picks is copied into `tmp/roostr-picked/<uuid>/<name>`, one directory per
//! file so names never collide; the app reads it from there. Photos arrive as the library's
//! compatible representation (HEIC as JPEG, HEVC as H.264), otherwise untouched; a camera photo
//! is a JPEG. Directories older than a day are deleted on the next pick.
//!
//! One picker is up at a time. The picker and its delegate live in [`PICKING`] until the person
//! picks or cancels; the picker is then dismissed and the pick's [`Task`] resolves (with nothing
//! when cancelled) through a oneshot, whose wake reaches the shell's waker and so the next tick.

use std::cell::RefCell;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use block2::RcBlock;
use dispatch2::DispatchQueue;
use futures::channel::oneshot;
use objc2::rc::{Allocated, Retained};
use objc2::runtime::{AnyObject, NSObjectProtocol, ProtocolObject};
use objc2::{
    MainThreadMarker, MainThreadOnly, Message as _, define_class, extern_class, extern_methods,
    msg_send,
};
use objc2_foundation::{
    NSArray, NSDate, NSDateFormatter, NSDictionary, NSError, NSItemProvider, NSLocale, NSObject,
    NSString, NSTemporaryDirectory, NSURL, NSUUID,
};
use objc2_photos_ui::{
    PHPickerConfiguration, PHPickerConfigurationAssetRepresentationMode, PHPickerFilter,
    PHPickerResult, PHPickerViewControllerDelegate,
};
use objc2_ui_kit::{
    UIDocumentPickerDelegate, UIDocumentPickerViewController, UIImage, UIImagePickerController,
    UIImagePickerControllerDelegate, UIImagePickerControllerInfoKey,
    UIImagePickerControllerMediaType, UIImagePickerControllerMediaURL,
    UIImagePickerControllerOriginalImage, UIImagePickerControllerQualityType,
    UIImagePickerControllerSourceType, UIModalPresentationStyle, UINavigationControllerDelegate,
    UIResponder, UIViewController,
};
use objc2_uniform_type_identifiers::{UTType, UTTypeItem, UTTypeMovie};
use parking_lot::Mutex;
use roostr_core::State;
use roostr_core::create::{Pick, PickSource};
use roostr_rt::Task;

use crate::host::shell;

/// Picked files are kept this long (for the upload that reads them), then deleted.
const KEEP: Duration = Duration::from_secs(24 * 60 * 60);

/// A camera photo's JPEG quality.
const JPEG_QUALITY: f64 = 0.92;

/// The picker that's up: what resolves the pick, and the picker and its delegate (which the
/// picker holds weakly) until the person is done.
struct Picking {
    reply: oneshot::Sender<Vec<PathBuf>>,
    /// Set once the picker is presented (presenting waits for the frame that asked to end).
    controller: Option<Retained<UIViewController>>,
    delegate: Option<Retained<PickerDelegate>>,
}

thread_local! {
    static PICKING: RefCell<Option<Picking>> = const { RefCell::new(None) };
}

/// Presents `pick`'s picker; resolves to the picked files' copies, none when cancelled (or
/// when another picker is already up).
pub fn pick(s: &mut State, pick: Pick) -> Task<Vec<PathBuf>> {
    let (reply, picked) = oneshot::channel();
    if MainThreadMarker::new().is_none() {
        log::error!("the picker was asked for off the main thread");
        return Task::ready(Vec::new());
    }
    if let Some(stale) = PICKING.with_borrow_mut(take_stale) {
        // Dismissed without telling its delegate: that pick picked nothing.
        let _ = stale.reply.send(Vec::new());
    }
    let busy = PICKING.with_borrow_mut(|slot| {
        if slot.is_some() {
            return true;
        }
        *slot = Some(Picking {
            reply,
            controller: None,
            delegate: None,
        });
        false
    });
    if busy {
        return Task::ready(Vec::new());
    }
    sweep(picked_root());
    // The runtime asked for the picker mid-frame; UIKit presents it after the tick.
    DispatchQueue::main().exec_async(move || present(pick));
    s.rt.spawn(async move |_| picked.await.unwrap_or_default())
}

/// The picker that's up, when UIKit already took it down (an interactive dismissal the picker
/// didn't report).
fn take_stale(slot: &mut Option<Picking>) -> Option<Picking> {
    let gone = slot
        .as_ref()?
        .controller
        .as_ref()
        .is_some_and(|controller| {
            controller.presentingViewController().is_none() && !controller.isBeingPresented()
        });
    if gone { slot.take() } else { None }
}

fn present(pick: Pick) {
    let Some(mtm) = MainThreadMarker::new() else {
        return;
    };
    let Some(shell) = shell() else {
        finish(Vec::new());
        return;
    };
    let delegate = PickerDelegate::new(mtm);
    let controller = match pick.source {
        PickSource::Photos => photo_picker(pick.multiple, &delegate, mtm),
        PickSource::Camera => camera(&delegate, mtm),
        PickSource::Files => file_picker(pick.multiple, &delegate, mtm),
    };
    let Some(controller) = controller else {
        finish(Vec::new());
        return;
    };
    let kept = PICKING.with_borrow_mut(|slot| match slot {
        Some(picking) => {
            picking.controller = Some(controller.clone());
            picking.delegate = Some(delegate);
            true
        }
        None => false,
    });
    if !kept {
        return;
    }
    let root: &UIViewController = &shell.controller;
    let mut top = root.retain();
    while let Some(next) = top.presentedViewController() {
        if next.isBeingDismissed() {
            break;
        }
        top = next;
    }
    top.presentViewController_animated_completion(&controller, true, None);
}

/// The photo library: photos and videos, one or any number, in their compatible
/// representation (JPEG, H.264).
fn photo_picker(
    multiple: bool,
    delegate: &PickerDelegate,
    mtm: MainThreadMarker,
) -> Option<Retained<UIViewController>> {
    // SAFETY: PhotosUI's configuration and filters, built on the main thread.
    let picker = unsafe {
        let configuration = PHPickerConfiguration::new();
        let filters = NSArray::from_retained_slice(&[
            PHPickerFilter::imagesFilter(),
            PHPickerFilter::videosFilter(),
        ]);
        configuration.setFilter(Some(&PHPickerFilter::anyFilterMatchingSubfilters(&filters)));
        configuration.setSelectionLimit(if multiple { 0 } else { 1 });
        configuration.setPreferredAssetRepresentationMode(
            PHPickerConfigurationAssetRepresentationMode::Compatible,
        );
        PhotoPicker::init_with_configuration(PhotoPicker::alloc(mtm), &configuration)
    };
    picker.set_delegate(Some(ProtocolObject::from_ref(delegate)));
    let picker: &UIViewController = &picker;
    Some(picker.retain())
}

/// The camera: a photo or a video. `None` (logged) where there is no camera.
fn camera(delegate: &PickerDelegate, mtm: MainThreadMarker) -> Option<Retained<UIViewController>> {
    let source = UIImagePickerControllerSourceType::Camera;
    if !UIImagePickerController::isSourceTypeAvailable(source, mtm) {
        log::warn!("the camera isn't available on this device");
        return None;
    }
    let available = UIImagePickerController::availableMediaTypesForSourceType(source, mtm)
        .map(|types| types.to_vec())
        .unwrap_or_default();
    let wanted: Vec<Retained<NSString>> = ["public.image", "public.movie"]
        .into_iter()
        .map(NSString::from_str)
        .filter(|kind| available.iter().any(|a| a.isEqualToString(kind)))
        .collect();
    if wanted.is_empty() {
        log::warn!("the camera takes neither photos nor videos here");
        return None;
    }
    let picker = UIImagePickerController::new(mtm);
    picker.setSourceType(source);
    picker.setMediaTypes(&NSArray::from_retained_slice(&wanted));
    picker.setVideoQuality(UIImagePickerControllerQualityType::TypeHigh);
    picker.setModalPresentationStyle(UIModalPresentationStyle::FullScreen);
    let target: &AnyObject = delegate;
    // SAFETY: the delegate implements both protocols the picker's delegate needs.
    unsafe { picker.setDelegate(Some(target)) };
    let picker: &UIViewController = &picker;
    Some(picker.retain())
}

/// Files: any document, one or several, as copies this app owns.
fn file_picker(
    multiple: bool,
    delegate: &PickerDelegate,
    mtm: MainThreadMarker,
) -> Option<Retained<UIViewController>> {
    // SAFETY: a framework constant.
    let item = unsafe { UTTypeItem };
    let types = NSArray::from_slice(&[item]);
    let picker = UIDocumentPickerViewController::initForOpeningContentTypes_asCopy(
        UIDocumentPickerViewController::alloc(mtm),
        &types,
        true,
    );
    picker.setAllowsMultipleSelection(multiple);
    picker.setDelegate(Some(ProtocolObject::from_ref(delegate)));
    let picker: &UIViewController = &picker;
    Some(picker.retain())
}

/// The picker is done: takes it down and resolves the pick with `paths`.
fn finish(paths: Vec<PathBuf>) {
    if let Some(reply) = done() {
        let _ = reply.send(paths);
    }
}

/// Ends the pick that's up, taking its picker down; its reply, if there was one.
fn done() -> Option<oneshot::Sender<Vec<PathBuf>>> {
    let picking = PICKING.with_borrow_mut(Option::take)?;
    if let Some(controller) = &picking.controller
        && controller.presentingViewController().is_some()
        && !controller.isBeingDismissed()
    {
        controller.dismissViewControllerAnimated_completion(true, None);
    }
    Some(picking.reply)
}

/// The photo library's picks: each item's file is loaded (off the main thread) and copied
/// before the loader deletes it; the pick resolves, in the picked order, once all are in.
fn picked_photos(results: &NSArray<PHPickerResult>) {
    let Some(reply) = done() else {
        return;
    };
    // SAFETY: results PhotosUI handed the main thread.
    let providers: Vec<Retained<NSItemProvider>> = results
        .iter()
        .map(|result| unsafe { result.itemProvider() })
        .collect();
    if providers.is_empty() {
        let _ = reply.send(Vec::new());
        return;
    }
    let gather = Arc::new(Mutex::new(Gather {
        reply: Some(reply),
        slots: vec![None; providers.len()],
        left: providers.len(),
    }));
    let root = picked_root();
    for (index, provider) in providers.iter().enumerate() {
        let Some(kind) = representation(provider) else {
            log::warn!("a picked item has nothing to load");
            gather_one(&gather, index, None);
            continue;
        };
        let stem = provider.suggestedName().map(|name| name.to_string());
        let extension = UTType::typeWithIdentifier(&kind)
            .and_then(|kind| kind.preferredFilenameExtension())
            .map(|extension| extension.to_string());
        let dir = root.join(uuid());
        let gather = gather.clone();
        let loaded = RcBlock::new(move |url: *mut NSURL, error: *mut NSError| {
            // SAFETY: the loader's URL and error, valid for this call.
            let (url, error) = unsafe { (url.as_ref(), error.as_ref()) };
            let path = match url.and_then(NSURL::to_file_path) {
                Some(source) => {
                    let name = picked_name(stem.as_deref(), &source, extension.as_deref());
                    copy_into(&source, &dir, &name)
                }
                None => {
                    let reason = error.map(|error| error.localizedDescription().to_string());
                    log::warn!("a picked item didn't load: {}", reason.unwrap_or_default());
                    None
                }
            };
            gather_one(&gather, index, path);
        });
        // SAFETY: the handler only touches what it owns, on whichever thread it's called.
        let _ = unsafe {
            provider.loadFileRepresentationForTypeIdentifier_completionHandler(&kind, &loaded)
        };
    }
}

/// The photo library's picks as they load.
struct Gather {
    reply: Option<oneshot::Sender<Vec<PathBuf>>>,
    slots: Vec<Option<PathBuf>>,
    left: usize,
}

fn gather_one(gather: &Mutex<Gather>, index: usize, path: Option<PathBuf>) {
    let mut gather = gather.lock();
    gather.slots[index] = path;
    gather.left -= 1;
    if gather.left == 0
        && let Some(reply) = gather.reply.take()
    {
        let _ = reply.send(gather.slots.drain(..).flatten().collect());
    }
}

/// The type to load an item as: a photo as JPEG (or PNG) when it has one, which the
/// compatible mode gives a HEIC photo; else any image; a video as a movie.
fn representation(provider: &NSItemProvider) -> Option<Retained<NSString>> {
    let registered = provider.registeredTypeIdentifiers();
    for kind in ["public.jpeg", "public.png"] {
        let kind = NSString::from_str(kind);
        if registered.iter().any(|r| r.isEqualToString(&kind)) {
            return Some(kind);
        }
    }
    for kind in ["public.image", "public.movie"] {
        let kind = NSString::from_str(kind);
        if provider.hasItemConformingToTypeIdentifier(&kind) {
            return Some(kind);
        }
    }
    registered.firstObject()
}

/// The camera's photo or video: a photo becomes `IMG_<yyyyMMdd_HHmmss>.jpg`, a video
/// `VID_<yyyyMMdd_HHmmss>.<its extension>`.
fn picked_from_camera(info: &NSDictionary<UIImagePickerControllerInfoKey, AnyObject>) {
    let Some(reply) = done() else {
        return;
    };
    // SAFETY: UIKit's constant keys.
    let (kind_key, url_key, image_key) = unsafe {
        (
            UIImagePickerControllerMediaType,
            UIImagePickerControllerMediaURL,
            UIImagePickerControllerOriginalImage,
        )
    };
    let movie = info
        .objectForKey(kind_key)
        .and_then(|kind| kind.downcast::<NSString>().ok())
        .and_then(|kind| UTType::typeWithIdentifier(&kind))
        // SAFETY: a framework constant.
        .is_some_and(|kind| kind.conformsToType(unsafe { UTTypeMovie }));
    let dir = picked_root().join(uuid());
    let stamp = timestamp();
    let path = if movie {
        info.objectForKey(url_key)
            .and_then(|url| url.downcast::<NSURL>().ok())
            .and_then(|url| url.to_file_path())
            .and_then(|source| {
                let extension = source
                    .extension()
                    .map_or_else(|| "mov".into(), |e| e.to_string_lossy().into_owned());
                copy_into(&source, &dir, &format!("VID_{stamp}.{extension}"))
            })
    } else {
        info.objectForKey(image_key)
            .and_then(|image| image.downcast::<UIImage>().ok())
            .and_then(|image| image.jpeg_representation(JPEG_QUALITY))
            .and_then(|jpeg| write_into(&dir, &format!("IMG_{stamp}.jpg"), &jpeg.to_vec()))
    };
    if path.is_none() {
        log::warn!(
            "the camera's {} didn't save",
            if movie { "video" } else { "photo" }
        );
    }
    let _ = reply.send(path.into_iter().collect());
}

/// Files' picks: the copies Files made for this app, moved into the picked directory.
fn picked_files(urls: &NSArray<NSURL>) {
    let Some(reply) = done() else {
        return;
    };
    let root = picked_root();
    let paths = urls
        .iter()
        .filter_map(|url| {
            let source = url.to_file_path()?;
            let name = source.file_name()?.to_string_lossy().into_owned();
            let dir = root.join(uuid());
            fs::create_dir_all(&dir).ok()?;
            let target = dir.join(&name);
            // The copy is this app's (`asCopy`): moved when it can be, else copied.
            match fs::rename(&source, &target).or_else(|_| fs::copy(&source, &target).map(drop)) {
                Ok(()) => Some(target),
                Err(error) => {
                    log::warn!("couldn't keep the picked file {name}: {error}");
                    None
                }
            }
        })
        .collect();
    let _ = reply.send(paths);
}

/// `tmp/roostr-picked`.
fn picked_root() -> PathBuf {
    PathBuf::from(NSTemporaryDirectory().to_string()).join("roostr-picked")
}

fn uuid() -> String {
    NSUUID::UUID().UUIDString().to_string()
}

/// Now, as `yyyyMMdd_HHmmss` in the device's time zone.
fn timestamp() -> String {
    let format = NSDateFormatter::new();
    format.setLocale(Some(&NSLocale::localeWithLocaleIdentifier(
        &NSString::from_str("en_US_POSIX"),
    )));
    format.setDateFormat(Some(&NSString::from_str("yyyyMMdd_HHmmss")));
    format.stringFromDate(&NSDate::now()).to_string()
}

/// A picked item's file name: its suggested name (else the loaded file's) with the loaded
/// file's extension (else the type's).
fn picked_name(stem: Option<&str>, source: &Path, extension: Option<&str>) -> String {
    let stem = stem
        .filter(|stem| !stem.is_empty())
        .map(str::to_owned)
        .or_else(|| source.file_stem().map(|s| s.to_string_lossy().into_owned()))
        .unwrap_or_else(|| "file".into());
    let stem = stem.replace(['/', '\0'], "_");
    let extension = source
        .extension()
        .map(|e| e.to_string_lossy().into_owned())
        .or_else(|| extension.map(str::to_owned));
    match extension {
        Some(extension)
            if !stem
                .to_lowercase()
                .ends_with(&format!(".{}", extension.to_lowercase())) =>
        {
            format!("{stem}.{extension}")
        }
        _ => stem,
    }
}

/// Copies `source` to `dir/name`.
fn copy_into(source: &Path, dir: &Path, name: &str) -> Option<PathBuf> {
    let target = dir.join(name);
    let copied = fs::create_dir_all(dir).and_then(|()| fs::copy(source, &target));
    match copied {
        Ok(_) => Some(target),
        Err(error) => {
            log::warn!("couldn't keep the picked file {name}: {error}");
            None
        }
    }
}

/// Writes `bytes` to `dir/name`.
fn write_into(dir: &Path, name: &str, bytes: &[u8]) -> Option<PathBuf> {
    let target = dir.join(name);
    let written = fs::create_dir_all(dir).and_then(|()| fs::write(&target, bytes));
    match written {
        Ok(()) => Some(target),
        Err(error) => {
            log::warn!("couldn't save {name}: {error}");
            None
        }
    }
}

/// Deletes picked directories older than [`KEEP`], off the main thread.
fn sweep(root: PathBuf) {
    std::thread::spawn(move || {
        let Ok(entries) = fs::read_dir(&root) else {
            return;
        };
        for entry in entries.flatten() {
            let old = entry
                .metadata()
                .and_then(|meta| meta.modified())
                .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age > KEEP));
            if old && let Err(error) = fs::remove_dir_all(entry.path()) {
                log::warn!("couldn't delete old picked files: {error}");
            }
        }
    });
}

extern_class!(
    /// PhotosUI's picker; objc2-photos-ui declares it only for macOS.
    #[unsafe(super(UIViewController, UIResponder, NSObject))]
    #[thread_kind = MainThreadOnly]
    #[name = "PHPickerViewController"]
    struct PhotoPicker;
);

impl PhotoPicker {
    extern_methods!(
        #[unsafe(method(initWithConfiguration:))]
        #[unsafe(method_family = init)]
        fn init_with_configuration(
            this: Allocated<Self>,
            configuration: &PHPickerConfiguration,
        ) -> Retained<Self>;

        #[unsafe(method(setDelegate:))]
        #[unsafe(method_family = none)]
        fn set_delegate(
            &self,
            delegate: Option<&ProtocolObject<dyn PHPickerViewControllerDelegate>>,
        );
    );
}

define_class!(
    /// The delegate of whichever picker is up.
    #[unsafe(super = NSObject)]
    #[thread_kind = MainThreadOnly]
    #[name = "RoostrPickerDelegate"]
    struct PickerDelegate;

    unsafe impl NSObjectProtocol for PickerDelegate {}
    unsafe impl PHPickerViewControllerDelegate for PickerDelegate {}
    unsafe impl UINavigationControllerDelegate for PickerDelegate {}

    impl PickerDelegate {
        // PHPickerViewControllerDelegate (its method is declared only for macOS).
        #[unsafe(method(picker:didFinishPicking:))]
        fn did_finish_picking(&self, _picker: &PhotoPicker, results: &NSArray<PHPickerResult>) {
            // The pick lets go of this delegate.
            let _alive = self.retain();
            picked_photos(results);
        }
    }

    unsafe impl UIImagePickerControllerDelegate for PickerDelegate {
        #[unsafe(method(imagePickerController:didFinishPickingMediaWithInfo:))]
        fn did_finish_picking_media(
            &self,
            _picker: &UIImagePickerController,
            info: &NSDictionary<UIImagePickerControllerInfoKey, AnyObject>,
        ) {
            let _alive = self.retain();
            picked_from_camera(info);
        }

        #[unsafe(method(imagePickerControllerDidCancel:))]
        fn image_picker_did_cancel(&self, _picker: &UIImagePickerController) {
            let _alive = self.retain();
            finish(Vec::new());
        }
    }

    unsafe impl UIDocumentPickerDelegate for PickerDelegate {
        #[unsafe(method(documentPicker:didPickDocumentsAtURLs:))]
        fn did_pick_documents(
            &self,
            _picker: &UIDocumentPickerViewController,
            urls: &NSArray<NSURL>,
        ) {
            let _alive = self.retain();
            picked_files(urls);
        }

        #[unsafe(method(documentPickerWasCancelled:))]
        fn document_picker_was_cancelled(&self, _picker: &UIDocumentPickerViewController) {
            let _alive = self.retain();
            finish(Vec::new());
        }
    }
);

impl PickerDelegate {
    fn new(mtm: MainThreadMarker) -> Retained<Self> {
        let this = Self::alloc(mtm).set_ivars(());
        unsafe { msg_send![super(this), init] }
    }
}
