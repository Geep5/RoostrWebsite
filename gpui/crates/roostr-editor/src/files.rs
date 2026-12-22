//! The File objects of [`roostr_files`], saved through the window's dialogs and put on its
//! clipboard.

use std::collections::BTreeMap;
#[cfg(not(target_family = "wasm"))]
use std::path::PathBuf;

use anyhow::{Result, anyhow};
use roostr_core::State;
pub use roostr_files::*;
use rune::Tx;

/// A pasted clipboard image as a file (Rune hands every pasted image over as PNG).
pub fn pasted_image(image: &rune::ClipboardImage) -> PickedFile {
    pasted_png(image.png().to_vec())
}

/// The Save dialog for a file named `name`, in the Downloads folder (else home).
#[cfg(not(target_family = "wasm"))]
fn save_options(name: String) -> rune::FileDialogOptions {
    let dir = dirs::download_dir()
        .or_else(dirs::home_dir)
        .unwrap_or_else(|| PathBuf::from("."));
    rune::FileDialogOptions {
        title: "Save".into(),
        directory: Some(dir),
        file_name: Some(name),
        ..Default::default()
    }
}

/// Save a File block's bytes under its name (`downloadFileBlock`). The
/// desktop asks where first (the Save dialog needs this handler's `tx`),
/// then fetches and writes; the browser fetches, then downloads. A failed
/// fetch or write reaches `on_error`; a cancelled dialog does nothing.
pub fn download_file_block(
    meta: &BTreeMap<String, String>,
    name: String,
    s: &mut State,
    tx: &mut Tx,
    on_error: impl FnOnce(&mut State, anyhow::Error) + 'static,
) {
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = &s;
        let meta = meta.clone();
        tx.save_file(save_options(name), move |s: &mut State, result, _| {
            let path = match result {
                Ok(Some(path)) => path,
                Ok(None) => return,
                Err(error) => return on_error(s, anyhow!("{error}")),
            };
            let blob = file_block_blob(&meta, s);
            s.rt.spawn(async move |cx| {
                let saved = async {
                    let (bytes, _) = blob.await?;
                    cx.background(async move { write_file(&path, &bytes) })
                        .await
                }
                .await;
                if let Err(error) = saved {
                    cx.update(|s| on_error(s, error));
                }
            })
            .detach();
        });
    }
    #[cfg(target_family = "wasm")]
    {
        let _ = tx;
        let blob = file_block_blob(meta, s);
        s.rt.spawn(async move |cx| {
            let saved = blob.await.and_then(|(bytes, _)| {
                roostr_core::web::download(&bytes, &name, &download_mime(&name))
            });
            if let Err(error) = saved {
                cx.update(|s| on_error(s, error));
            }
        })
        .detach();
    }
}

/// Put an image's bytes on the clipboard as PNG (`copyImageBlock`): other
/// formats are decoded and encoded again.
pub fn copy_image(bytes: &[u8], tx: &mut Tx) -> Result<()> {
    let png = if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        bytes.to_vec()
    } else {
        let image = image::load_from_memory(bytes)
            .map_err(|_| anyhow!("could not convert the image to PNG"))?;
        let mut out = std::io::Cursor::new(Vec::new());
        image
            .write_to(&mut out, image::ImageFormat::Png)
            .map_err(|_| anyhow!("could not convert the image to PNG"))?;
        out.into_inner()
    };
    let image = rune::ClipboardImage::from_png(png)
        .ok_or_else(|| anyhow!("could not convert the image to PNG"))?;
    tx.copy_rich(rune::ClipboardContent::default().with_image(image));
    Ok(())
}

/// Save bytes under `name`: the browser's download.
#[cfg(target_family = "wasm")]
pub fn save_bytes(bytes: Vec<u8>, name: String, _tx: &mut Tx) {
    if let Err(error) = roostr_core::web::download(&bytes, &name, &download_mime(&name)) {
        log::error!("{error:#}");
    }
}

/// Save bytes under `name` where the person chooses: the system's Save
/// dialog, opened in the Downloads folder with the name filled in.
#[cfg(not(target_family = "wasm"))]
pub fn save_bytes(bytes: Vec<u8>, name: String, tx: &mut Tx) {
    tx.save_file(
        save_options(name),
        move |s: &mut State, result, _| match result {
            Ok(Some(path)) => {
                s.rt.background(async move { write_file(&path, &bytes) })
                    .detach_and_log_err(&s.rt)
            }
            Ok(None) => {}
            Err(error) => log::error!("save dialog: {error}"),
        },
    );
}
