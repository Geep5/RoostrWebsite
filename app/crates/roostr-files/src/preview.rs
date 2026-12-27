//! What a file's page can show of it, by its MIME type.

/// A text's preview stops here; the download is always the whole file.
pub const TEXT_BYTES: usize = 200 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Image,
    Video,
    Audio,
    Pdf,
    Text,
    None,
}

/// A MIME type without its parameters.
fn bare(mime: &str) -> String {
    mime.split(';').next().unwrap_or("").trim().to_ascii_lowercase()
}

pub fn kind_of(mime: &str) -> Kind {
    let t = bare(mime);
    if t.starts_with("image/") {
        Kind::Image
    } else if t.starts_with("video/") {
        Kind::Video
    } else if t.starts_with("audio/") {
        Kind::Audio
    } else if t == "application/pdf" {
        Kind::Pdf
    } else if t.starts_with("text/") || t == "application/json" || t.ends_with("+json") {
        Kind::Text
    } else {
        Kind::None
    }
}

/// Image types the app draws.
pub fn drawable_image(mime: &str) -> bool {
    matches!(
        bare(mime).as_str(),
        "image/png"
            | "image/jpeg"
            | "image/jpg"
            | "image/webp"
            | "image/gif"
            | "image/svg+xml"
            | "image/bmp"
            | "image/tiff"
            | "image/x-icon"
            | "image/vnd.microsoft.icon"
    )
}

/// The start of a text file, to read in the app; none for any other file.
pub fn text_of(mime: &str, bytes: &[u8]) -> Option<String> {
    (kind_of(mime) == Kind::Text)
        .then(|| String::from_utf8_lossy(&bytes[..bytes.len().min(TEXT_BYTES)]).into_owned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn previews_follow_the_mime_type() {
        assert_eq!(kind_of("image/png"), Kind::Image);
        assert_eq!(kind_of("Text/Plain; charset=utf-8"), Kind::Text);
        assert_eq!(kind_of("application/ld+json"), Kind::Text);
        assert_eq!(kind_of("application/pdf"), Kind::Pdf);
        assert_eq!(kind_of("audio/mpeg"), Kind::Audio);
        assert_eq!(kind_of("video/mp4"), Kind::Video);
        assert_eq!(kind_of("application/zip"), Kind::None);
        assert!(drawable_image("image/jpeg"));
        assert!(!drawable_image("image/heic"));
    }

    #[test]
    fn only_the_start_of_a_text_is_shown() {
        assert_eq!(text_of("text/plain", &vec![b'a'; TEXT_BYTES + 5]).unwrap().len(), TEXT_BYTES);
        assert_eq!(text_of("application/zip", b"PK"), None);
    }
}
