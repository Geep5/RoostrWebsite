//! Files going with a message and files a message shows.

use std::collections::HashMap;
use std::sync::Arc;

use anyhow::anyhow;
use base64::prelude::*;
use nsh_base::{button, theme};
use nsh_core::picker::FilePickRequest;
use nsh_core::prelude::*;
use roostr_core::create::{AddFile, FileBytes, add_failure_text};
use roostr_core::nav::{Route, navigate};
use roostr_core::relations::{current_space_id, object_space_id};
use roostr_core::types::field_str;

use crate::chat::Chat;
use crate::live::{act, peek};

/// The most files one pick adds.
const AT_ONCE: u32 = 20;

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

pub(crate) fn pick(chat: Chat, attached: Signal<Vec<Attached>>) {
    let mut request = FilePickRequest::default();
    request.limit = AT_ONCE;
    let picked = pick_files(request);
    spawn(async move {
        for file in picked.await {
            attach(&chat, attached, file.name, file.mime, file.data.bytes().to_vec());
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
    let Some(AddFile(add)) = peek(|s| s.add_file.clone()) else {
        return Err(add_failure_text(&anyhow!("this app can't add files"), &name));
    };
    match act(|s| add(name.clone(), mime, bytes, space, s)).await {
        Ok(id) if !id.is_empty() => Ok(id),
        failed => Err(add_failure_text(&failed.err().unwrap_or_else(|| anyhow!("no File was made")), &name)),
    }
}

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

/// Saves a file where the person says.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn save(bytes: Arc<Vec<u8>>, name: String, trouble: Signal<String>) {
    let asked = pick_save_path(nsh_core::file_dialog::SaveDialog::new().file_name(name));
    let save = async move {
        let Some(path) = asked.await.map_err(anyhow::Error::msg)? else { return Ok(()) };
        peek(|s| s.rt.background(async move { roostr_files::write_file(&path, &bytes) })).await
    };
    tell(save, trouble);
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

/// A File a message shows: its picture, else its name. A press opens it.
pub(crate) fn shown(id: &str) -> impl IntoElement + use<> {
    let file = known(id);
    let id = id.to_owned();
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
                Some(Loaded { picture: Some(data), name, .. }) => image(data)
                    .object_fit(ResizeMode::Cover)
                    .w(px(240.0))
                    .h(px(170.0))
                    .rounded(px(8.0))
                    .label(name)
                    .into_element(),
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
