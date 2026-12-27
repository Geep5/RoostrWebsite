//! An object's icon: an emoji, or a picture by its address or as a `data:` URL.

use std::sync::LazyLock;

use anyhow::{Context as _, Result, anyhow, bail};
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD;
use regex::Regex;
use roostr_core::objects::is_image_icon;
use roostr_core::types::Value;
use roostr_core::{State, api};
use roostr_rt::Task;

/// Pictures are scaled to fit this many pixels.
const SIDE: u32 = 256;
/// A picture, as a `data:` URL, may not be larger than this.
const MAX_BYTES: usize = 200_000;

/// Emoji people often want as an icon: each with its name, and words it is also found by.
pub const WORDS: &[(&str, &str, &str)] = &[
    ("📝", "memo", "note memo"),
    ("📄", "page facing up", "page"),
    ("📋", "clipboard", "clipboard list"),
    ("📌", "pushpin", "pin"),
    ("📎", "paperclip", "clip attach"),
    ("🍾", "bottle with popping cork", "champagne"),
    ("✏️", "pencil", "edit"),
    ("🗂️", "card index dividers", "files organize"),
    ("🗃️", "card file box", "archive"),
    ("🗄️", "file cabinet", "cabinet"),
    ("✅", "check mark button", "done task"),
    ("☑️", "check box with check", "todo"),
    ("🎯", "bullseye", "goal"),
    ("🚀", "rocket", "launch ship"),
    ("🔥", "fire", "hot"),
    ("⭐", "star", "favorite"),
    ("💡", "light bulb", "idea"),
    ("⚡", "high voltage", "zap fast"),
    ("🧠", "brain", "mind think"),
    ("💭", "thought balloon", "thought"),
    ("🗒️", "spiral notepad", "notepad"),
    ("📅", "calendar", "date"),
    ("⏰", "alarm clock", "time"),
    ("⌛", "hourglass done", "time"),
    ("🏢", "office building", "office work"),
    ("🏗️", "building construction", "build"),
    ("💼", "briefcase", "work business"),
    ("🛠️", "hammer and wrench", "tools build fix"),
    ("⚙️", "gear", "settings config"),
    ("🔧", "wrench", "fix"),
    ("🔨", "hammer", "build"),
    ("💻", "laptop", "laptop code"),
    ("🖥️", "desktop computer", "desktop"),
    ("⌨️", "keyboard", "type"),
    ("📱", "mobile phone", "phone mobile"),
    ("🌐", "globe with meridians", "web internet"),
    ("🔗", "link", "link"),
    ("🧩", "puzzle piece", "puzzle"),
    ("🤖", "robot", "bot agent ai"),
    ("🎮", "video game", "game"),
    ("🕹️", "joystick", "arcade"),
    ("💰", "money bag", "money"),
    ("💵", "dollar banknote", "cash money"),
    ("🪙", "coin", "bitcoin crypto"),
    ("📈", "chart increasing", "growth stocks up"),
    ("📉", "chart decreasing", "down"),
    ("📊", "bar chart", "data chart"),
    ("🛒", "shopping cart", "shopping groceries"),
    ("🛍️", "shopping bags", "shopping"),
    ("🎁", "wrapped gift", "present"),
    ("❤️", "red heart", "love"),
    ("😀", "grinning face", "happy"),
    ("😂", "face with tears of joy", "funny lol"),
    ("😎", "smiling face with sunglasses", "cool"),
    ("🤔", "thinking face", "hmm"),
    ("😴", "sleeping face", "tired"),
    ("🥳", "partying face", "celebrate"),
    ("🤝", "handshake", "deal"),
    ("👍", "thumbs up", "ok approve"),
    ("👀", "eyes", "look watch"),
    ("💪", "flexed biceps", "strong gym"),
    ("🙏", "folded hands", "thanks please"),
    ("👋", "waving hand", "hello bye"),
    ("🌲", "evergreen tree", "nature"),
    ("🍀", "four leaf clover", "luck"),
    ("☀️", "sun", "sunny"),
    ("🌙", "crescent moon", "night"),
    ("🪐", "ringed planet", "space"),
    ("🌍", "globe showing Europe-Africa", "world"),
    ("☄️", "comet", "space"),
    ("☕", "hot beverage", "cafe"),
    ("🧋", "bubble tea", "boba"),
    ("🚗", "automobile", "drive"),
    ("✈️", "airplane", "travel flight"),
    ("🚲", "bicycle", "bike"),
    ("⛵", "sailboat", "boat"),
    ("🗺️", "world map", "travel"),
    ("🧳", "luggage", "trip"),
    ("🎵", "musical note", "song"),
    ("🎨", "artist palette", "art design"),
    ("📷", "camera", "photo"),
    ("🎬", "clapper board", "movie film"),
    ("⚽", "soccer ball", "football"),
    ("🧘", "person in lotus position", "yoga zen meditate"),
    ("🏃", "person running", "exercise"),
    ("🏋️", "person lifting weights", "gym weights"),
    ("🔒", "locked", "secure private"),
    ("🔑", "key", "access"),
    ("🛡️", "shield", "security"),
    ("⚠️", "warning", "caution"),
    ("❗", "red exclamation mark", "important"),
    ("🧪", "test tube", "experiment science"),
    ("🔬", "microscope", "research"),
    ("🧬", "dna", "biology"),
    ("💊", "pill", "medicine health"),
    ("🩺", "stethoscope", "doctor health"),
];

static EMOJI: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"[\p{Extended_Pictographic}\p{Regional_Indicator}]").expect("valid"));
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"^https?://\S+$").expect("valid"));
static SVG: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)<svg[\s>]").expect("valid"));

/// Whether `typed` has an emoji in it, pasted or from the system's own picker.
pub fn is_emoji(typed: &str) -> bool {
    EMOJI.is_match(typed)
}

/// Whether `typed` is a web address.
pub fn is_address(typed: &str) -> bool {
    ADDRESS.is_match(typed)
}

/// The picture file `name` as an icon: an SVG as it is, any other scaled to fit as a PNG.
pub fn from_picture(name: &str, bytes: &[u8]) -> Result<String> {
    let icon = if name.to_lowercase().ends_with(".svg") {
        if !SVG.is_match(&String::from_utf8_lossy(bytes)) {
            bail!("That file isn't an SVG picture.");
        }
        format!("data:image/svg+xml;base64,{}", STANDARD.encode(bytes))
    } else {
        let picture = image::load_from_memory(bytes)
            .map_err(|_| anyhow!("Choose a picture: PNG, JPEG, WebP, GIF or SVG."))?;
        let picture = if picture.width().max(picture.height()) > SIDE {
            picture.resize(SIDE, SIDE, image::imageops::FilterType::Lanczos3)
        } else {
            picture
        };
        let mut out = std::io::Cursor::new(Vec::new());
        picture.write_to(&mut out, image::ImageFormat::Png).context("The picture couldn't be made smaller")?;
        format!("data:image/png;base64,{}", STANDARD.encode(out.get_ref()))
    };
    if icon.len() > MAX_BYTES {
        bail!("That picture is too big for an icon, even made smaller. Try a simpler one.");
    }
    Ok(icon)
}

/// Gives object `id` this icon, "" for none. An emoji and a picture take each other's place.
pub fn set(id: &str, icon: &str, s: &mut State) -> Task<Result<()>> {
    let (key, other) =
        if is_image_icon(icon) { ("iconImage", "iconEmoji") } else { ("iconEmoji", "iconImage") };
    let set = api::note::set_field(id, key, Value::string(icon), s);
    let id = id.to_owned();
    s.rt.spawn(async move |cx| {
        set.await?;
        cx.update(|s| api::note::delete_field(&id, other, s)).await?;
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_was_typed_is_told_apart() {
        assert!(is_emoji("🦀"));
        assert!(is_emoji("🇫🇷"));
        assert!(!is_emoji("crab 2"));
        assert!(is_address("https://example.com/a.png"));
        assert!(!is_address("https://"));
        assert!(!is_address("see https://example.com"));
    }

    #[test]
    fn a_big_picture_is_made_smaller_and_keeps_its_shape() {
        let mut png = std::io::Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(1000, 500).write_to(&mut png, image::ImageFormat::Png).unwrap();
        let icon = from_picture("a.png", png.get_ref()).unwrap();
        let bytes = STANDARD.decode(icon.strip_prefix("data:image/png;base64,").unwrap()).unwrap();
        let small = image::load_from_memory(&bytes).unwrap();
        assert_eq!((small.width(), small.height()), (256, 128));
    }

    #[test]
    fn only_pictures_become_icons() {
        assert!(from_picture("a.svg", b"<svg width='1'/>").unwrap().starts_with("data:image/svg+xml;base64,"));
        assert!(from_picture("a.svg", b"hello").is_err());
        assert!(from_picture("a.txt", b"hello").is_err());
        let big = format!("<svg>{}</svg>", " ".repeat(MAX_BYTES));
        assert!(from_picture("a.svg", big.as_bytes()).is_err());
    }
}
