//! Files going with a message and files a message shows.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::anyhow;
use base64::prelude::*;
use nsh_base::theme;
#[cfg(target_family = "wasm")]
use nsh_core::picker::FilePickRequest;
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::create::{AddFile, FileBytes, add_failure_text};
use roostr_core::nav::{Route, navigate};
use roostr_core::relations::{current_space_id, object_space_id};
use roostr_core::types::field_str;
use roostr_files::PickedFile;

use crate::motion::button;
use crate::chat::Chat;
use crate::live::{act, peek};

/// What is chosen: one picture, or any files.
#[derive(Clone, Copy, PartialEq)]
pub(crate) enum Want {
    Picture,
    Files,
}

/// A file going with the next message; it has a `file_id` once it is a File object.
#[derive(Clone, PartialEq)]
pub(crate) struct Attached {
    local: String,
    name: String,
    picture: Option<SharedString>,
    pub file_id: String,
}

/// A File a message shows, as far as it has loaded.
#[derive(Clone, Default, PartialEq)]
struct Loaded {
    name: String,
    picture: Option<SharedString>,
    error: String,
}

/// The Files shown so far, so scrolling back shows them at once.
#[derive(Clone, Default)]
struct Known(HashMap<String, Signal<Option<Loaded>>>);

/// A picture's bytes as the image element takes them.
pub(crate) fn data_url(mime: &str, bytes: &[u8]) -> SharedString {
    format!("data:{mime};base64,{}", BASE64_STANDARD.encode(bytes)).into()
}

/// The iPhone's own pickers. NSH's have no camera, and leave out videos.
#[cfg(target_os = "ios")]
pub(crate) fn register(s: &mut State) {
    s.pick_file = Some(roostr_sheets::pickers());
}

/// The system's dialog for files, for whatever asks the state for one.
#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
pub(crate) fn register(s: &mut State) {
    use nsh_core::file_dialog::OpenDialog;
    use roostr_core::create::{Pick, PickFile, PickSource};
    let pick = |s: &mut State, pick: Pick| {
        let picked = pick_paths(OpenDialog::files().multiple(pick.multiple));
        s.rt.spawn(async move |_| match picked.await {
            Ok(paths) => paths.unwrap_or_default(),
            Err(why) => {
                log::error!("no files were chosen: {why}");
                Vec::new()
            }
        })
    };
    s.pick_file = Some(PickFile { pick: std::rc::Rc::new(pick), sources: &[PickSource::Files] });
}

/// A browser's files are chosen in the page itself.
#[cfg(target_family = "wasm")]
pub(crate) fn register(_: &mut State) {}

/// The files a person chooses, none when they change their mind. An iPhone asks first where
/// they are.
#[cfg(not(target_family = "wasm"))]
pub(crate) async fn choose(want: Want) -> Vec<PickedFile> {
    use roostr_core::create::{Pick, PickSource};
    let sources = peek(|s| s.pick_file.as_ref().map(|p| p.sources).unwrap_or_default());
    let source = match want {
        Want::Picture if sources.contains(&PickSource::Photos) => PickSource::Photos,
        Want::Files if sources.len() > 1 => match ask(sources).await {
            Some(source) => source,
            None => return Vec::new(),
        },
        _ => PickSource::Files,
    };
    let multiple = want == Want::Files && source != PickSource::Camera;
    act(|s| roostr_files::pick_files(s, Pick { source, multiple })).await
}

/// Where the files are: in Photos, still to be taken, or in Files.
#[cfg(not(target_family = "wasm"))]
async fn ask(sources: &[roostr_core::create::PickSource]) -> Option<roostr_core::create::PickSource> {
    use roostr_core::create::PickSource;
    let label = |source: &PickSource| match source {
        PickSource::Photos => "Photos",
        PickSource::Camera => "Camera",
        PickSource::Files => "Files",
    };
    let sheet = sources.iter().fold(nsh_base::alert_dialog().action_sheet(), |d, s| d.action(label(s), label(s)));
    let chosen = sheet.cancel("Cancel", "Cancel").show().await.ok()?.action?;
    sources.iter().copied().find(|s| label(s) == &*chosen)
}

/// The files a person chooses, none when they change their mind.
#[cfg(target_family = "wasm")]
pub(crate) async fn choose(want: Want) -> Vec<PickedFile> {
    let picked = pick_files(FilePickRequest::new(want == Want::Files, 0)).await;
    picked.into_iter().map(|f| PickedFile { name: f.name, mime: f.mime, bytes: f.data.bytes().to_vec() }).collect()
}

pub(crate) fn pick(chat: Chat, attached: Signal<Vec<Attached>>) {
    spawn(async move {
        for file in choose(Want::Files).await {
            attach(&chat, attached, file.name, file.mime, file.bytes);
        }
    });
}

pub(crate) fn dropped(event: &FileDropEvent, chat: &Chat, attached: Signal<Vec<Attached>>) {
    for file in &event.files {
        attach(chat, attached, file.name.clone(), file.mime.clone(), file.data.bytes().to_vec());
    }
    #[cfg(not(target_family = "wasm"))]
    for uri in &event.uris {
        let Ok(path) = url::Url::parse(uri).map_err(drop).and_then(|u| u.to_file_path()) else { continue };
        match roostr_files::read_path(&path) {
            Ok(file) => attach(chat, attached, file.name, file.mime, file.bytes),
            Err(why) => chat.error.set(add_failure_text(&why, &path.to_string_lossy())),
        }
    }
}

/// Makes `bytes` a File object of the chat's space, shown over the composer meanwhile.
pub(crate) fn attach(chat: &Chat, attached: Signal<Vec<Attached>>, name: String, mime: String, bytes: Vec<u8>) {
    let error = chat.error;
    error.set(String::new());
    let local = uuid::Uuid::new_v4().to_string();
    let picture = mime.starts_with("image/").then(|| data_url(&mime, &bytes));
    attached.update(|a| {
        a.push(Attached { local: local.clone(), name: name.clone(), picture, file_id: String::new() });
    });
    let object = untracked(|| chat.object());
    let space = peek(|s| match &object {
        Some(object) => object_space_id(&s.store, &object.fields),
        None => current_space_id(s),
    });
    spawn(async move {
        match upload(name, mime, bytes, space).await {
            Ok(id) => attached.update(|a| {
                if let Some(a) = a.iter_mut().find(|a| a.local == local) {
                    a.file_id = id;
                }
            }),
            Err(why) => {
                attached.update(|a| a.retain(|a| a.local != local));
                error.set(why);
            }
        }
    });
}

/// Makes a File object of `bytes` in `space`: its id, or why not.
pub(crate) async fn upload(name: String, mime: String, bytes: Vec<u8>, space: String) -> Result<String, String> {
    if peek(|s| s.get::<crate::boot::Bridged>().is_some()) {
        return Err(format!("{name} can't be added from Chrome's side panel. Add it in Roostr itself."));
    }
    let Some(AddFile(add)) = peek(|s| s.add_file.clone()) else {
        return Err(add_failure_text(&anyhow!("this app can't add files"), &name));
    };
    match act(|s| add(name.clone(), mime, bytes, space, s)).await {
        Ok(id) if !id.is_empty() => Ok(id),
        failed => Err(add_failure_text(&failed.err().unwrap_or_else(|| anyhow!("no File was made")), &name)),
    }
}

/// The picture that was copied, as a file; none when it is something else.
pub(crate) async fn copied() -> Option<PickedFile> {
    let picture = clipboard_image().await?;
    let (about, data) = picture.url.strip_prefix("data:")?.split_once(";base64,")?;
    let kind = about.strip_prefix("image/")?;
    Some(PickedFile {
        name: roostr_core::create::pasted_name(kind),
        mime: about.to_owned(),
        bytes: BASE64_STANDARD.decode(data).ok()?,
    })
}

/// What the button that saves a file says: an iPhone's sheet also hands it to other apps.
pub(crate) const SAVE: &str = if cfg!(target_os = "ios") { "Share or save" } else { "Save a copy" };

/// Says in `trouble` why `done` failed, whether or not the view that asked is still there.
fn tell(done: impl Future<Output = anyhow::Result<()>> + 'static, trouble: Signal<String>) {
    trouble.set(String::new());
    Owner::detached().run(|| {
        spawn(async move {
            if let Err(why) = done.await {
                trouble.try_set(why.to_string());
            }
        })
    });
}

/// Shows a file in the app this device has for it.
#[cfg(not(target_os = "ios"))]
pub(crate) fn open(bytes: Arc<Vec<u8>>, name: String, trouble: Signal<String>) {
    tell(peek(|s| roostr_files::open_externally(bytes, &name, s)), trouble);
}

#[cfg(target_os = "ios")]
pub(crate) fn open(bytes: Arc<Vec<u8>>, name: String, trouble: Signal<String>) {
    let copy = peek(|s| s.rt.background(async move { roostr_files::temp_copy(&bytes, &name) }));
    tell(async move { Ok(roostr_sheets::open(&copy.await?)) }, trouble);
}

/// Saves a file where the person says.
#[cfg(not(any(target_family = "wasm", target_os = "ios")))]
pub(crate) fn save(bytes: Arc<Vec<u8>>, name: String, trouble: Signal<String>) {
    let asked = pick_save_path(nsh_core::file_dialog::SaveDialog::new().file_name(name));
    let save = async move {
        let Some(path) = asked.await.map_err(anyhow::Error::msg)? else { return Ok(()) };
        peek(|s| s.rt.background(async move { roostr_files::write_file(&path, &bytes) })).await
    };
    tell(save, trouble);
}

#[cfg(target_os = "ios")]
pub(crate) fn save(bytes: Arc<Vec<u8>>, name: String, trouble: Signal<String>) {
    let copy = peek(|s| s.rt.background(async move { roostr_files::temp_copy(&bytes, &name) }));
    tell(async move { Ok(roostr_sheets::share(&copy.await?)) }, trouble);
}

#[cfg(target_family = "wasm")]
pub(crate) fn save(bytes: Arc<Vec<u8>>, name: String, trouble: Signal<String>) {
    let saved = roostr_core::web::download(&bytes, &name, &roostr_files::download_mime(&name));
    tell(async move { saved }, trouble);
}

/// The files going with the next message.
pub(crate) fn strip(attached: Signal<Vec<Attached>>) -> impl IntoElement {
    when(move || attached.with(|a| !a.is_empty()), move || {
        view().flex_row().flex_wrap().gap(px(8.0)).child(each(
            move || attached.get(),
            |a| a.local.clone(),
            move |file, _| {
                let picture = file.with_untracked(|a| a.picture.clone());
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .p(px(5.0))
                    .rounded(px(8.0))
                    .bg(|| theme().card)
                    .opacity(move || if file.with(|a| a.file_id.is_empty()) { 0.5_f32 } else { 1.0 })
                    .child(match picture {
                        Some(data) => image(data).size(px(44.0)).rounded(px(5.0)).into_element(),
                        None => text(move || SharedString::from(format!("📎 {}", file.with(|a| a.name.clone()))))
                            .text_size(px(12.0))
                            .into_element(),
                    })
                    .child(
                        button()
                            .accessibility_label(move || Some(SharedString::from(format!("Remove {}", file.with(|a| a.name.clone())))))
                            .on_press(move || {
                                let local = file.with_untracked(|a| a.local.clone());
                                attached.update(|a| a.retain(|a| a.local != local));
                            })
                            .child(text("×").text_color(|| theme().muted_foreground)),
                    )
            },
        ))
    })
}

/// The File `id` as far as it has loaded; the first to ask loads it.
fn known(id: &str) -> Signal<Option<Loaded>> {
    if let Some(file) = global::<Known>().with_untracked(|k| k.0.get(id).copied()) {
        return file;
    }
    // It outlives what is on screen.
    let file = Owner::detached().run(|| signal(None));
    global::<Known>().update(|k| {
        k.0.insert(id.to_owned(), file);
    });
    load(id.to_owned(), file);
    file
}

/// The picture of the File `id`, once it is here.
pub(crate) fn picture(id: &str) -> impl Fn() -> Option<SharedString> + Clone + 'static {
    let file = known(id);
    move || file.with(|f| f.as_ref()?.picture.clone())
}

/// Whether the File `id` is known to be no picture.
pub(crate) fn no_picture(id: &str) -> impl Fn() -> bool + 'static {
    let file = known(id);
    move || file.with(|f| f.as_ref().is_some_and(|f| f.picture.is_none()))
}

/// A File a message shows: its picture, else its name. A press opens it.
pub(crate) fn shown(id: &str) -> impl IntoElement + use<> {
    let file = known(id);
    let (id, of) = (id.to_owned(), id.to_owned());
    button()
        .on_press(move || {
            let id = id.clone();
            act(|s| navigate(Route::Object(id), s));
        })
        .child(dynamic(move || {
            let label = |line: String| {
                text(line).text_size(px(12.0)).px(px(10.0)).py(px(7.0)).rounded(px(8.0)).bg(|| theme().card).into_element()
            };
            match file.get() {
                None => label("📎 …".to_owned()),
                Some(Loaded { picture: Some(data), name, .. }) => crate::chat::picture(&of, data, name).into_element(),
                Some(Loaded { error, name, .. }) if !error.is_empty() => label(format!("📎 {name} ({error})")),
                Some(Loaded { name, .. }) => label(format!("📎 {name}")),
            }
        }))
}

fn load(id: String, file: Signal<Option<Loaded>>) {
    let asked = peek(|s| s.store.fetch_object(&id));
    let load = async move {
        let fields = match asked.await {
            Ok(object) => object.fields,
            Err(why) => return file.set(Some(Loaded { error: why.to_string(), ..Loaded::default() })),
        };
        let mut out = Loaded { name: field_str(&fields, "name").to_owned(), ..Loaded::default() };
        let kept = fields.clone();
        if field_str(&fields, "file_mime").starts_with("image/")
            && let Some(FileBytes(bytes)) = peek(|s| s.file_bytes.clone())
        {
            match peek(|s| bytes(fields, s)).await {
                Ok((bytes, _)) => out.picture = Some(data_url(field_str(&kept, "file_mime"), &bytes)),
                Err(why) => out.error = roostr_files::view_failure_text(&why),
            }
        }
        file.set(Some(out));
    };
    Owner::detached().run(|| spawn(load));
}
