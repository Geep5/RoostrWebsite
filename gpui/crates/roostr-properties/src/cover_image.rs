//! Cover images ([`roostr_core::cover`]): a page's cover File, loaded once per
//! File through the app's File loader ([`State::file_bytes`]) into the shared
//! [`Images`] cache under [`uri`]. The object page's banner and the sidebar's
//! pinned gallery cards both draw from here.

use std::collections::HashMap;

use anyhow::{Result, anyhow};
use roostr_core::State;
use roostr_core::create::FileBytes;
use roostr_ui::Images;
use rune::Image;

/// Where a cover File's image stands.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Load {
    Loading,
    /// Its bytes are in [`Images`] (decoding, or decoded).
    Ready,
    /// The File could not be read, or is not an image.
    Unreadable,
}

/// Every cover File asked for, by File id.
#[derive(Default)]
struct CoverImages {
    files: HashMap<String, Load>,
}

/// Where a File's bytes are kept in [`Images`].
pub fn uri(file_id: &str) -> String {
    format!("roostr-file:{file_id}")
}

/// Where `file_id`'s image stands; `None` until something [`request`]s it.
pub fn status(s: &State, file_id: &str) -> Option<Load> {
    s.get::<CoverImages>()?.files.get(file_id).copied()
}

/// Load `file_id`'s image unless it is loading or loaded (one that failed is
/// tried again). Bytes another view already put in [`Images`] count as loaded.
pub fn request(s: &mut State, file_id: &str) {
    if image(s, file_id).is_some() {
        set(s, file_id, Load::Ready);
        return;
    }
    if status(s, file_id) == Some(Load::Loading) {
        return;
    }
    let Some(FileBytes(bytes)) = s.file_bytes.clone() else {
        set(s, file_id, Load::Unreadable);
        return;
    };
    set(s, file_id, Load::Loading);
    let fetch = s.store.fetch_object(file_id);
    let file = file_id.to_string();
    s.rt.spawn(async move |cx| {
        let loaded: Result<Vec<u8>> = async {
            let fields = fetch.await?.fields;
            let (bytes, mime) = cx.update(|s| bytes(fields, s)).await?;
            if !mime.to_ascii_lowercase().starts_with("image/") {
                return Err(anyhow!("{mime} is not an image"));
            }
            Ok(bytes)
        }
        .await;
        cx.update(|s| {
            let load = match loaded {
                Ok(bytes) => match s.get::<Images>() {
                    Some(images) => {
                        images.insert(&uri(&file), bytes);
                        Load::Ready
                    }
                    None => Load::Unreadable,
                },
                Err(error) => {
                    log::warn!("cover {file}: {error:#}");
                    Load::Unreadable
                }
            };
            set(s, &file, load);
        });
    })
    .detach();
}

/// `file_id`'s image once its bytes are in [`Images`]: it may still be
/// decoding ([`Image::size`]) or have failed to ([`Image::error`]).
pub fn image(s: &State, file_id: &str) -> Option<Image> {
    // The size only rasterizes SVG `data:` URLs; inserted bytes keep their own.
    s.get::<Images>()?.image(&uri(file_id), 0.)
}

fn set(s: &mut State, file_id: &str, load: Load) {
    s.slot::<CoverImages>()
        .files
        .insert(file_id.to_string(), load);
}

/// The image positioned like CSS `object-fit: cover` with
/// `object-position: 50% (y * 100)%`: `[x, y, w, h]` inside a frame of `frame` `[w, h]`.
pub fn cover_rect(frame: [f32; 2], image: [f32; 2], y: f32) -> [f32; 4] {
    let [w, h] = frame;
    let scale = (w / image[0]).max(h / image[1]);
    let (iw, ih) = (image[0] * scale, image[1] * scale);
    [(w - iw) / 2., (h - ih) * y, iw, ih]
}
