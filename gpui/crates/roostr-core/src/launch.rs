//! A session handed to the web app in its address: Roostr Ext's side panel
//! opens this computer's local app (`http://127.0.0.1:5190/app`) with
//! `#roostr-pair=<session JSON, URI-encoded>`, a UI session the harness had
//! the daemon mint for that origin. The app keeps it as its pairing and takes
//! it out of the address before anything reads the route (`web.rs`
//! `take_fragment_pairing`).

use percent_encoding::percent_decode_str;
use serde_json::Value as Json;

/// What the fragment starts with when it carries a session.
pub const PAIR_FRAGMENT: &str = "#roostr-pair=";

/// The session a page's fragment (`location.hash`) carries, as JSON; `None` for any other fragment.
pub fn pairing_in_fragment(hash: &str) -> Option<Json> {
    let encoded = hash.strip_prefix(PAIR_FRAGMENT)?;
    let raw = percent_decode_str(encoded).decode_utf8().ok()?;
    serde_json::from_str::<Json>(&raw)
        .ok()
        .filter(Json::is_object)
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
    }
}
