//! Whether two copies of an account hold the same objects: this device's and a computer's.

use std::collections::HashMap;

use roostr_core::types::ObjectSummary;

/// How this device's copy stands to another, in objects.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Compared {
    /// Held there, or newer there.
    pub behind: usize,
    /// Held only here, or newer here.
    pub ahead: usize,
}

pub fn compare(here: &[ObjectSummary], there: &[ObjectSummary]) -> Compared {
    let mut mine: HashMap<&str, i64> = here.iter().map(|o| (o.id.as_str(), o.updated_at)).collect();
    let mut out = Compared::default();
    for object in there {
        match mine.remove(object.id.as_str()) {
            None => out.behind += 1,
            Some(at) if at < object.updated_at => out.behind += 1,
            Some(at) if at > object.updated_at => out.ahead += 1,
            Some(_) => {}
        }
    }
    out.ahead += mine.len();
    out
}

impl Compared {
    /// What that means, `with` being the other copy's computer.
    pub fn said(self, with: &str) -> String {
        let count = |n: usize| format!("{n} object{}", if n == 1 { "" } else { "s" });
        match (self.behind, self.ahead) {
            (0, 0) => format!("The same as {with}."),
            (n, 0) => format!("This device is behind {with}: {} to come.", count(n)),
            (0, n) => format!("This device is ahead of {with}: {} to send.", count(n)),
            (b, a) => format!("{} still to come from {with}, and {} to send to it.", count(b), count(a)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn held(all: &[(&str, i64)]) -> Vec<ObjectSummary> {
        let one = |(id, at): &(&str, i64)| ObjectSummary { id: (*id).into(), updated_at: *at, ..Default::default() };
        all.iter().map(one).collect()
    }

    #[test]
    fn copies_are_the_same_behind_ahead_or_both() {
        let here = held(&[("a", 1), ("b", 5)]);
        assert_eq!(compare(&here, &here), Compared::default());
        assert_eq!(compare(&here, &held(&[("a", 2), ("b", 5), ("c", 1)])), Compared { behind: 2, ahead: 0 });
        assert_eq!(compare(&here, &held(&[("a", 1), ("b", 4)])), Compared { behind: 0, ahead: 1 });
        let both = compare(&here, &held(&[("a", 2)]));
        assert_eq!(both, Compared { behind: 1, ahead: 1 });
        assert_eq!(both.said("Studio"), "1 object still to come from Studio, and 1 object to send to it.");
    }
}
