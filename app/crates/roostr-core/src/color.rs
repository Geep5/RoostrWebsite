//! Chat bubble colors, as `#RRGGBB` hex.

/// Roostr cream: the front page background.
pub const DEFAULT_CHAT_COLOR: &str = "#EDCF7F";

/// A #RGB or #RRGGBB hex, normalized to upper-case #RRGGBB; `None` when invalid.
pub fn normalize_hex(raw: &str) -> Option<String> {
    let s = raw.trim();
    let h = s.strip_prefix('#').unwrap_or(s);
    if !(h.len() == 3 || h.len() == 6) || !h.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let full: String = if h.len() == 3 {
        h.chars().flat_map(|c| [c, c]).collect()
    } else {
        h.to_string()
    };
    Some(format!("#{}", full.to_uppercase()))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_short_and_long_hex() {
        assert_eq!(normalize_hex("#abc").as_deref(), Some("#AABBCC"));
        assert_eq!(normalize_hex(" edcf7f ").as_deref(), Some("#EDCF7F"));
        assert_eq!(normalize_hex("#abcd"), None);
        assert_eq!(normalize_hex("#ggg"), None);
    }

    #[test]
    fn hex_validation_normalizes_short_and_long_and_refuses_the_rest() {
        assert_eq!(normalize_hex("#edcf7f").as_deref(), Some("#EDCF7F"));
        assert_eq!(normalize_hex(" 0af ").as_deref(), Some("#00AAFF"));
        assert_eq!(normalize_hex("#123456").as_deref(), Some("#123456"));
        for bad in [
            "",
            "#",
            "#12",
            "#1234",
            "#12345g",
            "red",
            "rgb(0,0,0)",
            "#1234567",
        ] {
            assert_eq!(normalize_hex(bad), None, "{bad:?}");
        }
    }

}
