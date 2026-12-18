//! What Roostr Ext's side panel hands the web app in its address.
//!
//! On a computer running Roostr it opens the local app
//! (`http://127.0.0.1:5190/app`) with `#roostr-pair=<session JSON,
//! URI-encoded>`, a UI session the harness had the daemon mint for that
//! origin. The app keeps it as its pairing and takes it out of the address
//! before anything reads the route (`web.rs` `take_fragment_pairing`).
//!
//! On a computer without Roostr it frames `https://roostr.space/app` with
//! `#roostr-bridge=1`: bridge mode ([`crate::bridge`]), the requests going to
//! the extension, which carries them to the serving computer.
//!
//! Either hand-over may add `&roostr-embed=1`: the panel frames a site's chat
//! page (`/app/chat/<id>`) under its own header, so the page shows its
//! messages and composer alone - no tab strip, back button or title
//! ([`Embedded`]).

use percent_encoding::percent_decode_str;
use serde_json::Value as Json;

use crate::State;
use crate::nav::Route;

/// What the fragment starts with when it carries a session.
pub const PAIR_FRAGMENT: &str = "#roostr-pair=";
/// The fragment that starts bridge mode.
pub const BRIDGE_FRAGMENT: &str = "#roostr-bridge=1";
/// The fragment parameter asking for the chat page alone.
pub const EMBED_PARAM: &str = "roostr-embed=1";
/// The fragment parameter carrying which Chrome the side panel is on.
pub const BROWSER_PARAM: &str = "roostr-browser=";

/// Which Chrome the person is chatting from, handed over by Roostr Ext. `machine` routes browser
/// tools; `host` and `url` tell the agent where and about what. Never shown as message text.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct BrowserSource {
    pub machine: String,
    pub host: String,
    pub url: String,
    /// The exact Chrome tab the person was on, when the extension supplied it.
    #[serde(default)]
    pub tab: Option<u32>,
}

impl BrowserSource {
    /// The hidden chat context the harness reads (`browserOrigin` in conversation.ts).
    pub fn context(&self) -> String {
        let tab = self
            .tab
            .map_or_else(String::new, |tab| format!("\nBrowser tab: {tab}"));
        format!(
            "Browser machine: {}\nChrome: {}\nPage: {}{}",
            self.machine, self.host, self.url, tab
        )
    }
}

/// The browser hand-over in a fragment, alongside a pairing or bridge hand-over.
pub fn browser_in_fragment(hash: &str) -> Option<BrowserSource> {
    let encoded = hash
        .strip_prefix('#')
        .unwrap_or(hash)
        .split('&')
        .find_map(|part| part.strip_prefix(BROWSER_PARAM))?;
    let raw = percent_decode_str(encoded).decode_utf8().ok()?;
    let source: BrowserSource = serde_json::from_str(&raw).ok()?;
    (!source.machine.is_empty()
        && source.machine.len() <= 128
        && source.host.len() <= 200
        && source.url.len() <= 1500)
        .then_some(source)
}

/// The session a page's fragment (`location.hash`) carries, as JSON; `None` for any other fragment.
pub fn pairing_in_fragment(hash: &str) -> Option<Json> {
    let encoded = hash.strip_prefix(PAIR_FRAGMENT)?;
    // The session is URI-encoded, so a raw `&` starts the next parameter.
    let encoded = encoded.split('&').next().unwrap_or_default();
    let raw = percent_decode_str(encoded).decode_utf8().ok()?;
    serde_json::from_str::<Json>(&raw)
        .ok()
        .filter(Json::is_object)
}

/// Whether a page's fragment (`location.hash`) asks for bridge mode.
pub fn bridge_in_fragment(hash: &str) -> bool {
    hash.strip_prefix(BRIDGE_FRAGMENT)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('&'))
}

/// Whether a page's fragment is Roostr Ext's hand-over (a session or bridge mode), and if so
/// whether it asks for the chat page alone; `None` for any other fragment (a reload's, none).
pub fn embed_in_fragment(hash: &str) -> Option<bool> {
    if !hash.starts_with(PAIR_FRAGMENT) && !hash.starts_with(BRIDGE_FRAGMENT) {
        return None;
    }
    Some(
        hash[1..]
            .split('&')
            .skip(1)
            .any(|param| param == EMBED_PARAM),
    )
}

/// Present (`s.put(Embedded)`) while Roostr Ext's side panel frames the app under its own
/// header: the chat page (`/app/chat/<id>`) shows its messages and composer alone.
pub struct Embedded;

/// Whether the shown route is the chat page framed by Roostr Ext's side panel, whose header
/// stands in for the app's tab strip, back button and title.
pub fn chat_alone(s: &State) -> bool {
    s.get::<Embedded>().is_some() && matches!(s.nav.route(), Route::Chat(_))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_session_in_the_fragment_is_read_and_nothing_else_is() {
        let token = "ab".repeat(32);
        let hash = format!(
            "#roostr-pair=%7B%22token%22%3A%22{token}%22%2C%22expiresAt%22%3A1900000000000%2C%22role%22%3A%22ui%22%7D"
        );
        let session = pairing_in_fragment(&hash).expect("a session");
        assert_eq!(session["token"], token);
        assert_eq!(session["role"], "ui");
        assert_eq!(session["expiresAt"], 1_900_000_000_000_i64);
        assert!(pairing_in_fragment("#/app/object/x").is_none());
        assert!(pairing_in_fragment("").is_none());
        assert!(pairing_in_fragment("#roostr-pair=not%20json").is_none());
        assert!(pairing_in_fragment("#roostr-pair=%5B1%5D").is_none());
        let embedded = format!("{hash}&roostr-embed=1");
        assert_eq!(
            pairing_in_fragment(&embedded).expect("a session")["token"],
            token
        );
    }

    #[test]
    fn the_chat_alone_is_asked_for_beside_a_hand_over() {
        assert_eq!(
            embed_in_fragment("#roostr-bridge=1&roostr-embed=1"),
            Some(true)
        );
        assert_eq!(
            embed_in_fragment("#roostr-pair=%7B%7D&roostr-embed=1"),
            Some(true)
        );
        assert_eq!(embed_in_fragment("#roostr-bridge=1"), Some(false));
        assert_eq!(embed_in_fragment("#roostr-pair=%7B%7D"), Some(false));
        assert_eq!(
            embed_in_fragment("#roostr-bridge=1&roostr-embed=0"),
            Some(false)
        );
        // Not a hand-over: a reload keeps what the tab was told.
        assert_eq!(embed_in_fragment("#roostr-embed=1"), None);
        assert_eq!(embed_in_fragment(""), None);
    }

    #[test]
    fn bridge_mode_is_asked_for_by_its_fragment_alone() {
        assert!(bridge_in_fragment("#roostr-bridge=1"));
        assert!(bridge_in_fragment("#roostr-bridge=1&v=2"));
        assert!(!bridge_in_fragment("#roostr-bridge=0"));
        assert!(!bridge_in_fragment("#roostr-bridge=10"));
        assert!(!bridge_in_fragment("#roostr-bridge="));
        assert!(!bridge_in_fragment("roostr-bridge=1"));
        assert!(!bridge_in_fragment("#roostr-pair=%7B%7D"));
        assert!(!bridge_in_fragment(""));
        assert!(pairing_in_fragment("#roostr-bridge=1").is_none());
    }

    #[test]
    fn the_side_panels_chrome_rides_beside_the_hand_over() {
        let source = BrowserSource {
            machine: "machine-laptop".into(),
            host: "Grant’s MacBook Pro".into(),
            url: "https://qbo.intuit.com/app?a=1&b=2".into(),
            tab: Some(42),
        };
        let fragment = format!(
            "#roostr-bridge=1&roostr-embed=1&roostr-browser={}",
            percent_encoding::utf8_percent_encode(
                &serde_json::to_string(&source).unwrap(),
                percent_encoding::NON_ALPHANUMERIC
            )
        );
        assert_eq!(browser_in_fragment(&fragment), Some(source.clone()));
        assert_eq!(
            source.context(),
            "Browser machine: machine-laptop\nChrome: Grant’s MacBook Pro\nPage: https://qbo.intuit.com/app?a=1&b=2\nBrowser tab: 42"
        );
        assert_eq!(browser_in_fragment("#roostr-bridge=1"), None);
        assert_eq!(browser_in_fragment("#roostr-browser=not-json"), None);
    }
}
