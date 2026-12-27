//! Some records and the links between them, spread out so that what is linked is near.

use std::collections::{HashMap, HashSet};

use roostr_core::{QueryRow, RelationDef};

use crate::model::{oklch, outgoing_ids};

/// How long a link is where nothing pulls.
const LINK: f64 = 100.;
/// Records nearer than this push each other away.
const NEAR: f64 = 150.;

#[derive(Clone, Debug, PartialEq)]
pub struct Node {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// sRGB, one for each type.
    pub color: [f32; 3],
    pub x: f64,
    pub y: f64,
    pub r: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Net {
    pub nodes: Vec<Node>,
    /// Each link once, by the places of its ends in `nodes`.
    pub links: Vec<(usize, usize)>,
}

impl Net {
    /// `rows` with their names and icons (`says`), those that were in `before` still where they
    /// were.
    pub fn new(rows: &[QueryRow], relations: &[RelationDef], says: impl Fn(&QueryRow) -> (String, String), before: &Net) -> Self {
        let keys: HashSet<&str> = relations.iter().filter(|r| r.format == "object").map(|r| r.key.as_str()).collect();
        let at: HashMap<&str, usize> = rows.iter().enumerate().map(|(i, r)| (r.id.as_str(), i)).collect();
        let mut links: Vec<(usize, usize)> = Vec::new();
        for (i, row) in rows.iter().enumerate() {
            let ends = outgoing_ids(&row.fields, &keys).into_iter().filter_map(|id| at.get(id.as_str()).copied());
            links.extend(ends.filter(|j| *j != i).map(|j| (i.min(j), i.max(j))));
        }
        links.sort_unstable();
        links.dedup();
        let mut count = vec![0u32; rows.len()];
        for &(a, b) in &links {
            count[a] += 1;
            count[b] += 1;
        }
        let mut types: Vec<&str> = rows.iter().map(|r| r.type_key.as_str()).collect();
        types.sort_unstable();
        types.dedup();
        let known: HashMap<&str, &Node> = before.nodes.iter().map(|n| (n.id.as_str(), n)).collect();
        let nodes = rows.iter().enumerate().map(|(i, row)| {
            let (name, icon) = says(row);
            let kind = types.binary_search(&row.type_key.as_str()).unwrap_or(0);
            let hue = (kind as f64 / types.len() as f64 * 330. + 250.) % 360.;
            let (r, a) = (55. * (i as f64 + 0.5).sqrt(), i as f64 * 2.39996);
            let (x, y) = known.get(row.id.as_str()).map_or((r * a.cos(), r * a.sin()), |n| (n.x, n.y));
            Node { id: row.id.clone(), name, icon, color: oklch(0.68, 0.14, hue), x, y, r: 9. + f64::from(count[i]).sqrt().min(5.) * 2. }
        });
        let mut net = Net { nodes: nodes.collect(), links };
        let new = net.nodes.iter().any(|n| !known.contains_key(n.id.as_str())) || net.links != before.links;
        if new {
            net.spread();
        }
        net
    }

    /// Links pull, records near each other push, and all of it stays round the middle.
    fn spread(&mut self) {
        let turns = if self.nodes.len() > 1000 { 100 } else { 300 };
        let mut push = vec![(0., 0.); self.nodes.len()];
        for turn in 0..turns {
            push.fill((0., 0.));
            // Only what is in the squares around one is near it.
            let square = |n: &Node| ((n.x / NEAR).floor() as i64, (n.y / NEAR).floor() as i64);
            let mut squares: HashMap<(i64, i64), Vec<usize>> = HashMap::new();
            for (i, n) in self.nodes.iter().enumerate() {
                squares.entry(square(n)).or_default().push(i);
            }
            for (i, n) in self.nodes.iter().enumerate() {
                let (sx, sy) = square(n);
                for near in (-1..=1).flat_map(|dx| (-1..=1).map(move |dy| (sx + dx, sy + dy))) {
                    for &j in squares.get(&near).map(Vec::as_slice).unwrap_or_default() {
                        let (dx, dy) = (n.x - self.nodes[j].x, n.y - self.nodes[j].y);
                        let far = dx.hypot(dy);
                        if i != j && far < NEAR {
                            // Two in one place part to different sides.
                            let (ux, uy) = if far > 0.01 { (dx / far, dy / far) } else { ((i as f64).cos(), (i as f64).sin()) };
                            let by = (NEAR - far) * 0.25;
                            push[i].0 += ux * by;
                            push[i].1 += uy * by;
                        }
                    }
                }
                push[i].0 -= n.x * 0.01;
                push[i].1 -= n.y * 0.01;
            }
            for &(a, b) in &self.links {
                let (dx, dy) = (self.nodes[b].x - self.nodes[a].x, self.nodes[b].y - self.nodes[a].y);
                let far = dx.hypot(dy).max(0.01);
                let by = (far - LINK) * 0.08;
                let (px, py) = (dx / far * by, dy / far * by);
                push[a].0 += px;
                push[a].1 += py;
                push[b].0 -= px;
                push[b].1 -= py;
            }
            // Smaller steps toward the end, so it comes to rest.
            let most = 30. * (1. - f64::from(turn) / f64::from(turns)) + 0.5;
            for (n, (x, y)) in self.nodes.iter_mut().zip(&push) {
                let k = (most / x.hypot(*y).max(0.01)).min(1.);
                n.x += x * k;
                n.y += y * k;
            }
        }
    }

    /// How far from the middle the farthest record is.
    pub fn extent(&self) -> f64 {
        self.nodes.iter().map(|n| n.x.hypot(n.y) + n.r).fold(120., f64::max)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::{Fields, Value};

    #[test]
    fn what_is_linked_is_near_and_nothing_overlaps() {
        let rel = RelationDef { key: "about".into(), format: "object".into(), ..Default::default() };
        let row = |i: usize, to: &str| QueryRow {
            id: format!("r{i}"),
            fields: Fields::from([("about".to_owned(), Value::link(to, "about"))]),
            ..QueryRow::default()
        };
        // Two that link each other, one that links what isn't here, and more without links.
        let mut rows = vec![row(0, "r39"), row(1, "gone")];
        rows.extend((2..40).map(|i| QueryRow { id: format!("r{i}"), ..QueryRow::default() }));
        rows[39] = row(39, "r0");
        let says = |r: &QueryRow| (r.id.clone(), String::new());
        let net = Net::new(&rows, std::slice::from_ref(&rel), says, &Net::default());
        assert_eq!(net.links, [(0, 39)]);
        let far = |a: usize, b: usize| (net.nodes[a].x - net.nodes[b].x).hypot(net.nodes[a].y - net.nodes[b].y);
        let mean = (1..39).map(|i| far(0, i)).sum::<f64>() / 38.;
        assert!(far(0, 39) < mean, "{} of {mean}", far(0, 39));
        for a in 0..40 {
            assert!((0..a).all(|b| far(a, b) > net.nodes[a].r + net.nodes[b].r), "{a} is on another");
        }
        // The same again stands still.
        assert_eq!(Net::new(&rows, &[rel], says, &net), net);
    }
}
