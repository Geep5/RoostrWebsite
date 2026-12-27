//! Find in page (⌘F / Ctrl+F on an object page): what the bar searches for,
//! every match in what the open object shows (its title, its body, its
//! Properties pane), and which one is current.
//!
//! The app indexes the page's texts in reading order ([`PageFind::index`]),
//! each under a *spot* (`"title"`, [`block`], [`cell`], [`prop_name`],
//! [`prop_value`]); the views that draw those texts ask [`marks`] for the
//! ranges to wash, by the same spot and the text as they show it. Matching
//! ignores case.

use std::ops::Range;

use crate::State;

/// The page title's spot.
pub const TITLE: &str = "title";

/// The spot of body block `id`'s text (a table cell is a block too).
pub fn block(id: &str) -> String {
    format!("block:{id}")
}

/// The spot of a data view table's cell: row `row`'s column `key` (`"name"`
/// for its Name).
pub fn cell(row: &str, key: &str) -> String {
    format!("cell:{row}:{key}")
}

/// The row and column a table cell's spot names, if it is one.
pub fn cell_of(spot: &str) -> Option<(&str, &str)> {
    spot.strip_prefix("cell:")?.split_once(':')
}

/// The spot of the Properties pane's name of property `key`.
pub fn prop_name(key: &str) -> String {
    format!("prop:{key}:name")
}

/// The spot of the `index`th value property `key` shows (a chip of a list, or
/// its one value).
pub fn prop_value(key: &str, index: usize) -> String {
    format!("prop:{key}:value:{index}")
}

/// Whether `spot` is in the Properties pane.
pub fn in_properties(spot: &str) -> bool {
    spot.starts_with("prop:")
}

/// The body block a spot names, if any.
pub fn block_of(spot: &str) -> Option<&str> {
    spot.strip_prefix("block:")
}

/// One match: `range` (UTF-8 bytes) of the text shown at `spot`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Hit {
    pub spot: String,
    pub range: Range<usize>,
}

/// The find bar's search (a `State` slot). Closed while `object` is empty.
#[derive(Clone, Default, Debug)]
pub struct PageFind {
    /// The object whose page is searched.
    pub object: String,
    /// What is searched for, as typed.
    pub needle: String,
    /// Every match, in reading order.
    pub hits: Vec<Hit>,
    /// The current match's index in `hits`.
    pub current: usize,
}

impl PageFind {
    /// The bar is open on `object`'s page.
    pub fn is_open_on(&self, object: &str) -> bool {
        !self.object.is_empty() && self.object == object
    }

    /// Match the needle in `texts` (`(spot, text)` in reading order). The current
    /// match stays current while it is still found; otherwise the one now at its
    /// place is. Returns whether the matches changed.
    pub fn index(&mut self, texts: impl IntoIterator<Item = (String, String)>) -> bool {
        let mut hits = Vec::new();
        if !self.needle.is_empty() {
            for (spot, text) in texts {
                for range in matches(&text, &self.needle) {
                    hits.push(Hit {
                        spot: spot.clone(),
                        range,
                    });
                }
            }
        }
        if hits == self.hits {
            return false;
        }
        let kept = self
            .current_hit()
            .and_then(|was| hits.iter().position(|h| h == was));
        self.current = kept
            .unwrap_or(self.current)
            .min(hits.len().saturating_sub(1));
        self.hits = hits;
        true
    }

    /// The current match.
    pub fn current_hit(&self) -> Option<&Hit> {
        self.hits.get(self.current)
    }

    /// Move to the next match (`forward`) or the previous one, wrapping around.
    pub fn step(&mut self, forward: bool) {
        let n = self.hits.len();
        if n == 0 {
            return;
        }
        self.current = if forward {
            (self.current + 1) % n
        } else {
            (self.current + n - 1) % n
        };
    }

    /// "3 of 12", "No results", or nothing while the needle is empty.
    pub fn count_text(&self) -> String {
        if self.needle.is_empty() {
            String::new()
        } else if self.hits.is_empty() {
            "No results".into()
        } else {
            format!("{} of {}", self.current + 1, self.hits.len())
        }
    }

    /// The ranges of `text` (shown at `spot`) to highlight, each with whether it
    /// is the current match.
    pub fn marks_in(&self, spot: &str, text: &str) -> Vec<(Range<usize>, bool)> {
        let current = self.current_hit().filter(|h| h.spot == spot);
        matches(text, &self.needle)
            .into_iter()
            .map(|r| {
                let is_current = current.is_some_and(|h| h.range == r);
                (r, is_current)
            })
            .collect()
    }
}

/// The open search over `object`'s page, if one has a needle.
pub fn active<'a>(s: &'a State, object: &str) -> Option<&'a PageFind> {
    s.get::<PageFind>()
        .filter(|f| f.is_open_on(object) && !f.needle.is_empty())
}

/// The ranges of `text` (shown at `spot` of `object`'s page) to highlight, each
/// with whether it is the current match. Empty while no search is open there.
pub fn marks(s: &State, object: &str, spot: &str, text: &str) -> Vec<(Range<usize>, bool)> {
    active(s, object).map_or_else(Vec::new, |find| find.marks_in(spot, text))
}

/// Every non-overlapping occurrence of `needle` in `hay`, ignoring case, as
/// byte ranges of `hay` on character boundaries.
pub fn matches(hay: &str, needle: &str) -> Vec<Range<usize>> {
    if needle.is_empty() || hay.is_empty() {
        return Vec::new();
    }
    let needle: Vec<char> = needle.chars().flat_map(char::to_lowercase).collect();
    // The folded haystack, each folded char with the bytes of the char it came from.
    let mut folded: Vec<(char, usize, usize)> = Vec::with_capacity(hay.len());
    for (at, c) in hay.char_indices() {
        let end = at + c.len_utf8();
        folded.extend(c.to_lowercase().map(|l| (l, at, end)));
    }
    let mut out: Vec<Range<usize>> = Vec::new();
    let mut k = 0;
    while k + needle.len() <= folded.len() {
        let found = folded[k..k + needle.len()]
            .iter()
            .zip(&needle)
            .all(|((c, _, _), n)| c == n);
        if found {
            let range = folded[k].1..folded[k + needle.len() - 1].2;
            if out.last().is_none_or(|last| last.end <= range.start) {
                out.push(range);
            }
            k += needle.len();
        } else {
            k += 1;
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn texts(items: &[(&str, &str)]) -> Vec<(String, String)> {
        items
            .iter()
            .map(|(spot, text)| (spot.to_string(), text.to_string()))
            .collect()
    }

    #[test]
    fn matching_ignores_case_and_keeps_byte_ranges() {
        let hay = "Import PayPal transactions; paypal again, PAYPAL!";
        let found = matches(hay, "paypal");
        assert_eq!(found.len(), 3);
        assert_eq!(&hay[found[0].clone()], "PayPal");
        assert_eq!(&hay[found[1].clone()], "paypal");
        assert_eq!(&hay[found[2].clone()], "PAYPAL");
        // Multi-byte text around and in the match.
        let hay = "Größe — ÄPFEL und äpfel";
        let found = matches(hay, "äpfel");
        assert_eq!(
            found.iter().map(|r| &hay[r.clone()]).collect::<Vec<_>>(),
            ["ÄPFEL", "äpfel"]
        );
        assert!(matches(hay, "").is_empty());
        assert!(matches("", "x").is_empty());
        // Non-overlapping, left to right.
        assert_eq!(matches("aaaa", "aa"), vec![0..2, 2..4]);
    }

    #[test]
    fn matches_run_across_blocks_and_properties_in_order() {
        let mut find = PageFind {
            object: "o".into(),
            needle: "Pay".into(),
            ..PageFind::default()
        };
        let changed = find.index(texts(&[
            (TITLE, "Payroll"),
            (&block("b1"), "January"),
            (&block("b2"), "Import PayPal: pay it"),
            (&prop_name("payee"), "Payee"),
            (&prop_value("status", 0), "Prepay"),
        ]));
        assert!(changed);
        let spots: Vec<&str> = find.hits.iter().map(|h| h.spot.as_str()).collect();
        assert_eq!(
            spots,
            [
                TITLE,
                "block:b2",
                "block:b2",
                "prop:payee:name",
                "prop:status:value:0"
            ]
        );
        assert_eq!(find.count_text(), "1 of 5");
        assert!(in_properties(&find.hits[3].spot));
        assert_eq!(block_of(&find.hits[1].spot), Some("b2"));
        assert_eq!(cell_of(&cell("r1", "name")), Some(("r1", "name")));
        assert_eq!(cell_of(&block("b1")), None);
    }

    #[test]
    fn next_and_previous_wrap_around() {
        let mut find = PageFind {
            object: "o".into(),
            needle: "a".into(),
            ..PageFind::default()
        };
        find.index(texts(&[(TITLE, "a a a")]));
        assert_eq!(find.count_text(), "1 of 3");
        find.step(false);
        assert_eq!(find.count_text(), "3 of 3", "previous from the first wraps");
        find.step(true);
        assert_eq!(find.count_text(), "1 of 3", "next from the last wraps");
        find.step(true);
        assert_eq!(find.count_text(), "2 of 3");
    }

    #[test]
    fn count_text_says_no_results_or_nothing() {
        let mut find = PageFind {
            object: "o".into(),
            ..PageFind::default()
        };
        find.index(texts(&[(TITLE, "abc")]));
        assert_eq!(find.count_text(), "", "an empty needle says nothing");
        find.needle = "zzz".into();
        find.index(texts(&[(TITLE, "abc")]));
        assert_eq!(find.count_text(), "No results");
        find.step(true);
        assert_eq!(find.current, 0);
    }

    #[test]
    fn the_current_match_survives_a_reindex() {
        let mut find = PageFind {
            object: "o".into(),
            needle: "x".into(),
            ..PageFind::default()
        };
        find.index(texts(&[(&block("a"), "x"), (&block("b"), "x")]));
        find.step(true);
        assert_eq!(find.current_hit().unwrap().spot, "block:b");
        // A block above gains a match: the current one is still block b's.
        assert!(find.index(texts(&[(&block("a"), "x x"), (&block("b"), "x")])));
        assert_eq!(find.current_hit().unwrap().spot, "block:b");
        assert_eq!(find.count_text(), "3 of 3");
        // Nothing changed: no reindex.
        assert!(!find.index(texts(&[(&block("a"), "x x"), (&block("b"), "x")])));
        // Its match goes: the index clamps.
        find.index(texts(&[(&block("a"), "x")]));
        assert_eq!(find.count_text(), "1 of 1");
    }
}
