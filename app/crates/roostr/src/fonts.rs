//! The fonts the app's text can be set in: IBM Plex Sans, unless another is picked in Settings.

use nsh_core::prelude::*;

use crate::live::{act, peek};

macro_rules! faces {
    ($($file:literal),*) => {
        &[$(Face {
            #[cfg(target_family = "wasm")]
            file: $file,
            #[cfg(not(target_family = "wasm"))]
            data: include_bytes!(concat!("../../../../gpui/crates/roostr-ui/fonts/", $file)),
        }),*]
    };
}

/// One file of a font. The web page fetches it from beside itself (`fonts/`); elsewhere it is
/// part of the app.
struct Face {
    #[cfg(target_family = "wasm")]
    file: &'static str,
    #[cfg(not(target_family = "wasm"))]
    data: &'static [u8],
}

pub(crate) struct Font {
    /// The name it is kept under, as the older app wrote it.
    pub name: &'static str,
    pub label: &'static str,
    /// The families named to the text engine, the first that has a letter draws it.
    families: &'static str,
    faces: &'static [Face],
}

pub(crate) const FONTS: [Font; 8] = [
    Font {
        name: "plex",
        label: "IBM Plex Sans",
        families: "'IBM Plex Sans', sans-serif",
        faces: faces!(
            "IBMPlexSans-Regular.ttf",
            "IBMPlexSans-Italic.ttf",
            "IBMPlexSans-Medium.ttf",
            "IBMPlexSans-SemiBold.ttf",
            "IBMPlexSans-Bold.ttf"
        ),
    },
    Font { name: "intern", label: "Intern", families: "Intern, sans-serif", faces: faces!("Intern.ttf") },
    Font { name: "geist", label: "Geist", families: "Geist, sans-serif", faces: faces!("Geist.ttf", "Geist-Italic.ttf") },
    Font { name: "allo", label: "Allo", families: "'Allo Variable', sans-serif", faces: faces!("Allo.ttf") },
    Font {
        name: "satoshi",
        label: "Satoshi",
        families: "'Satoshi Variable', sans-serif",
        faces: faces!("Satoshi-Variable.ttf", "Satoshi-VariableItalic.ttf"),
    },
    Font {
        name: "sentient",
        label: "Sentient",
        families: "'Sentient Variable', serif",
        faces: faces!("Sentient-Variable.ttf", "Sentient-VariableItalic.ttf"),
    },
    Font { name: "inter", label: "Inter", families: "Inter, sans-serif", faces: faces!("../../../../static/fonts/Inter.ttf") },
    Font { name: "helvetica", label: "Helvetica", families: "'Helvetica Neue', Helvetica, Arial, sans-serif", faces: &[] },
];

/// The font picked on this device.
pub(crate) fn kept() -> &'static Font {
    let name = peek(|s| s.ui.font_name().to_owned());
    FONTS.iter().find(|f| f.name == name).unwrap_or(&FONTS[0])
}

/// Sets the app's text in the font picked here, its files loaded first.
pub(crate) fn apply() {
    let font = kept();
    let set = || {
        let mut next = (*tokens()).clone();
        next.set_font("font-sans", font.families);
        set_tokens(next);
    };
    // At once: a font that takes a moment draws in the system's meanwhile.
    set();
    let loaded: Vec<_> = font.faces.iter().map(load).collect();
    spawn(async move {
        for face in loaded {
            if let Err(why) = face.await {
                log::error!("the font {} can't be read: {why}", font.label);
            }
        }
    });
}

#[cfg(not(target_family = "wasm"))]
fn load(face: &'static Face) -> impl Future<Output = Result<String, String>> {
    let read = register_font(face.data);
    async move { read.await }
}

#[cfg(target_family = "wasm")]
fn load(face: &'static Face) -> impl Future<Output = Result<String, String>> {
    let name = face.file.rsplit('/').next().unwrap_or(face.file);
    let asked = fetch(format!("{}/fonts/{name}", crate::boot::base()).as_str());
    async move {
        let file = asked.await.map_err(|e| e.to_string())?;
        register_font(file.body).await
    }
}

pub(crate) fn pick(name: &str) {
    act(|s| s.ui.set_font_name(name));
    apply();
}
