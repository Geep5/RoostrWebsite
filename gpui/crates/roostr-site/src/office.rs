//! `/office`: the Roostr Office, an isometric building with one floor per role. Floor 1 is the
//! founder's cubicle: a small diorama beside a checklist of seven things to try in Roostr.
//! Ticking a step plays its part of the diorama once and leaves it at rest; with all seven
//! ticked the cubicle lights up. The ticks are this browser's, in the UI state
//! ([`FOUNDER_KEY`]).
//!
//! The diorama is drawn by a small isometric engine: [`Iso`] projects world points (x right
//! and down, y left and down, z up; one unit is a floor tile) to the page, [`iso_box`] turns a
//! box into the three faces the viewer sees, shaded top lightest, left mid and right darkest,
//! and [`depth_order`] sorts the boxes back to front. Static boxes paint into a few canvases;
//! the moving parts ([`Sprite`]s) are elements of their own, slotted into the depth order after
//! the box they rest on, and animate by Rune's offset, opacity, scale and rotation motion.

use roostr_core::State;
use roostr_core::nav::{self, Route, SitePage};
use roostr_ui::fonts::family;
use roostr_ui::{ScrollArea, Theme, motion};
use rune::{
    AnimExt, Color, Cursor, Cx, El, Shape, Spring, SpringPair, TextStyle, Transition, canvas, col,
    el, row, text,
};

use crate::landing::{cream, ink, inter, paper, red, spaced};
use crate::{OFFICE_SCROLL, scroll_root, track_scroll};

/// The office's root element: its size is the page's viewport.
const ROOT: &str = "site-office";

/// The UI state key of Floor 1's ticked steps: the ids of the ticked [`STEPS`].
pub(crate) const FOUNDER_KEY: &str = "office-founder";

/// One thing to try, and what it plays in the diorama.
pub(crate) struct Step {
    pub id: &'static str,
    pub title: &'static str,
    /// The "Do this" line.
    pub todo: &'static str,
}

/// Floor 1's checklist, in order. The diorama's parts follow these indices.
pub(crate) const STEPS: [Step; 7] = [
    Step {
        id: "inbox",
        title: "Bring your inbox in",
        todo: "Connect Gmail and make an Inbox page that checks every 5 minutes.",
    },
    Step {
        id: "triage",
        title: "Triage with an agent",
        todo: "Add an email agent to score spam and tag what matters.",
    },
    Step {
        id: "draft",
        title: "Drafts, never sends",
        todo: "@Mail Bot draft a reply to the investor.",
    },
    Step {
        id: "texts",
        title: "Your texts too",
        todo: "Turn on Messages import.",
    },
    Step {
        id: "finder",
        title: "Ask the Finder",
        todo: "🧭 “find the lease email” opens it.",
    },
    Step {
        id: "tickets",
        title: "Your team's tickets",
        todo: "Add a Shortcut credential; stories arrive as objects.",
    },
    Step {
        id: "screenshot",
        title: "Show, don't type",
        todo: "Paste a screenshot into chat: “what does this error mean?”",
    },
];

const INBOX: usize = 0;
const TRIAGE: usize = 1;
const DRAFT: usize = 2;
const TEXTS: usize = 3;
const FINDER: usize = 4;
const TICKETS: usize = 5;
const SCREENSHOT: usize = 6;

/// Which of [`STEPS`] are ticked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Ticks([bool; STEPS.len()]);

impl Ticks {
    fn load(s: &State) -> Self {
        let ids: Vec<String> = s.ui.get(FOUNDER_KEY).unwrap_or_default();
        let mut ticks = Ticks::default();
        for (on, step) in ticks.0.iter_mut().zip(&STEPS) {
            *on = ids.iter().any(|id| id == step.id);
        }
        ticks
    }

    fn save(self, s: &mut State) {
        let ids: Vec<&str> = STEPS
            .iter()
            .zip(self.0)
            .filter(|(_, on)| *on)
            .map(|(step, _)| step.id)
            .collect();
        if ids.is_empty() {
            s.ui.remove(FOUNDER_KEY);
        } else {
            s.ui.set(FOUNDER_KEY, &ids);
        }
    }

    fn on(self, ix: usize) -> bool {
        self.0[ix]
    }

    fn count(self) -> usize {
        self.0.iter().filter(|on| **on).count()
    }

    fn all(self) -> bool {
        self.0.iter().all(|on| *on)
    }
}

fn toggle(s: &mut State, ix: usize) {
    let mut ticks = Ticks::load(s);
    ticks.0[ix] = !ticks.0[ix];
    ticks.save(s);
}

// ---------------------------------------------------------------------------------------------
// The isometric engine.

/// The diorama's size in world units: 20 wide for the 10 × 10 floor plus a unit each side, and
/// tall enough for the mail tube.
const SCENE: [f32; 2] = [22.0, 17.0];

/// Classic 2:1 isometric projection: a world unit along x runs `u` right and `u / 2` down,
/// along y `u` left and `u / 2` down, and along z `u` up.
#[derive(Clone, Copy, Debug)]
struct Iso {
    u: f32,
    origin: [f32; 2],
}

impl Iso {
    /// The projection that fits the scene in `width` points.
    fn fit(width: f32) -> Self {
        let u = width / SCENE[0];
        Iso {
            u,
            origin: [11.0 * u, 6.2 * u],
        }
    }

    fn size(self) -> [f32; 2] {
        [SCENE[0] * self.u, SCENE[1] * self.u]
    }

    /// Where the world point `(x, y, z)` lands on the page.
    fn p(self, [x, y, z]: [f32; 3]) -> [f32; 2] {
        let [ox, oy] = self.origin;
        [ox + (x - y) * self.u, oy + ((x + y) * 0.5 - z) * self.u]
    }

    /// How far a world move `(dx, dy, dz)` moves on the page.
    fn d(self, [dx, dy, dz]: [f32; 3]) -> [f32; 2] {
        [(dx - dy) * self.u, ((dx + dy) * 0.5 - dz) * self.u]
    }

    fn poly(self, points: &[[f32; 3]]) -> Vec<[f32; 2]> {
        points.iter().map(|p| self.p(*p)).collect()
    }
}

/// A box's three visible shades.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Tone {
    top: Color,
    left: Color,
    right: Color,
}

/// `c` lit from above: the top lightest, the left face `c`, the right face darkest.
fn tone(c: Color) -> Tone {
    Tone {
        top: c.mix(paper(), 0.35),
        left: c,
        right: c.mix(ink(), 0.25),
    }
}

/// The three faces of the box at `(x, y, z)` sized `w × d × h` that the viewer sees, in paint
/// order: its left (+y) face, its right (+x) face and its top, each with its shade.
fn iso_box(
    iso: Iso,
    [x, y, z]: [f32; 3],
    [w, d, h]: [f32; 3],
    tone: Tone,
) -> [(Vec<[f32; 2]>, Color); 3] {
    let (x1, y1, z1) = (x + w, y + d, z + h);
    [
        (
            iso.poly(&[[x, y1, z], [x1, y1, z], [x1, y1, z1], [x, y1, z1]]),
            tone.left,
        ),
        (
            iso.poly(&[[x1, y, z], [x1, y1, z], [x1, y1, z1], [x1, y, z1]]),
            tone.right,
        ),
        (
            iso.poly(&[[x, y, z1], [x1, y, z1], [x1, y1, z1], [x, y1, z1]]),
            tone.top,
        ),
    ]
}

/// The horizontal rectangle `x0..x1 × y0..y1` at height `z`.
fn flat(x0: f32, y0: f32, x1: f32, y1: f32, z: f32) -> Vec<[f32; 3]> {
    vec![[x0, y0, z], [x1, y0, z], [x1, y1, z], [x0, y1, z]]
}

/// The upright rectangle `x0..x1 × z0..z1` in the plane `y` (a face of a wall along x).
fn on_y(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> Vec<[f32; 3]> {
    vec![[x0, y, z0], [x1, y, z0], [x1, y, z1], [x0, y, z1]]
}

/// The upright rectangle `y0..y1 × z0..z1` in the plane `x` (a face of a wall along y).
fn on_x(y0: f32, z0: f32, y1: f32, z1: f32, x: f32) -> Vec<[f32; 3]> {
    vec![[x, y0, z0], [x, y1, z0], [x, y1, z1], [x, y0, z1]]
}

/// Something painted on a box's face, right after the box.
enum Decal {
    Fill(Vec<[f32; 3]>, Color),
    Line(Vec<[f32; 3]>, f32, Color),
}

/// One box of the scene.
struct Solid {
    id: &'static str,
    at: [f32; 3],
    size: [f32; 3],
    tone: Tone,
    /// Outline the faces (not for glass).
    outline: bool,
    decals: Vec<Decal>,
}

fn solid(id: &'static str, at: [f32; 3], size: [f32; 3], color: Color) -> Solid {
    Solid {
        id,
        at,
        size,
        tone: tone(color),
        outline: true,
        decals: Vec::new(),
    }
}

impl Solid {
    fn fill(mut self, points: Vec<[f32; 3]>, color: Color) -> Self {
        self.decals.push(Decal::Fill(points, color));
        self
    }

    fn line(mut self, points: Vec<[f32; 3]>, width: f32, color: Color) -> Self {
        self.decals.push(Decal::Line(points, width, color));
        self
    }

    fn glass(mut self) -> Self {
        self.outline = false;
        self
    }

    fn max(&self) -> [f32; 3] {
        [
            self.at[0] + self.size[0],
            self.at[1] + self.size[1],
            self.at[2] + self.size[2],
        ]
    }

    /// The page rectangle the box covers: `[left, top, right, bottom]`.
    fn bounds(&self, iso: Iso) -> [f32; 4] {
        let ([x0, y0, z0], [x1, y1, z1]) = (self.at, self.max());
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for x in [x0, x1] {
            for y in [y0, y1] {
                for z in [z0, z1] {
                    let [px, py] = iso.p([x, y, z]);
                    b = [b[0].min(px), b[1].min(py), b[2].max(px), b[3].max(py)];
                }
            }
        }
        b
    }
}

/// Whether `a` is wholly behind `b` along some axis: past its back on x, y (further from the
/// viewer) or below it on z.
fn behind(a: &Solid, b: &Solid) -> bool {
    const EPS: f32 = 1e-4;
    let (amax, bmin) = (a.max(), b.at);
    (0..3).any(|k| amax[k] <= bmin[k] + EPS)
}

/// The scene's boxes back to front. A box paints after every box it covers on the page and is
/// in front of; among boxes free to go, the one nearest the back corner goes first.
fn depth_order(solids: &[Solid], iso: Iso) -> Vec<usize> {
    let n = solids.len();
    let bounds: Vec<[f32; 4]> = solids.iter().map(|s| s.bounds(iso)).collect();
    let overlap = |a: usize, b: usize| {
        let (p, q) = (bounds[a], bounds[b]);
        p[0] < q[2] && q[0] < p[2] && p[1] < q[3] && q[1] < p[3]
    };
    let mut before = vec![0usize; n];
    let mut after: Vec<Vec<usize>> = vec![Vec::new(); n];
    for a in 0..n {
        for b in 0..n {
            if a != b
                && behind(&solids[a], &solids[b])
                && !behind(&solids[b], &solids[a])
                && overlap(a, b)
            {
                after[a].push(b);
                before[b] += 1;
            }
        }
    }
    let depth = |i: usize| {
        let (lo, hi) = (solids[i].at, solids[i].max());
        (lo[0] + hi[0] + lo[1] + hi[1] + lo[2] + hi[2]) / 2.0
    };
    let mut done = vec![false; n];
    let mut order = Vec::with_capacity(n);
    while order.len() < n {
        let free = (0..n).filter(|&i| !done[i]);
        // A cycle (it takes boxes that interpenetrate) breaks at the backmost box.
        let next = free
            .clone()
            .filter(|&i| before[i] == 0)
            .min_by(|&a, &b| depth(a).total_cmp(&depth(b)))
            .or_else(|| free.min_by(|&a, &b| depth(a).total_cmp(&depth(b))))
            .expect("a box left to paint");
        done[next] = true;
        order.push(next);
        for &b in &after[next] {
            before[b] = before[b].saturating_sub(1);
        }
    }
    order
}

/// Fills and strokes in diorama points, kept so a part can become an element over just its
/// own bounds.
#[derive(Default)]
struct Pen(Vec<Mark>);

enum Mark {
    Fill(Vec<[f32; 2]>, Color),
    Stroke(Vec<[f32; 2]>, bool, f32, Color),
}

impl Pen {
    fn fill(mut self, points: Vec<[f32; 2]>, color: Color) -> Self {
        self.0.push(Mark::Fill(points, color));
        self
    }

    fn stroke(mut self, points: Vec<[f32; 2]>, width: f32, color: Color) -> Self {
        self.0.push(Mark::Stroke(points, false, width, color));
        self
    }

    fn ring(mut self, points: Vec<[f32; 2]>, width: f32, color: Color) -> Self {
        self.0.push(Mark::Stroke(points, true, width, color));
        self
    }

    /// The box's visible faces, outlined unless it is glass, then its decals.
    fn solid(mut self, iso: Iso, s: &Solid) -> Self {
        let edge = s.tone.right.mix(ink(), 0.55);
        for (face, color) in iso_box(iso, s.at, s.size, s.tone) {
            if s.outline {
                self = self.fill(face.clone(), color).ring(face, 1.0, edge);
            } else {
                self = self.fill(face, color);
            }
        }
        for decal in &s.decals {
            self = match decal {
                Decal::Fill(points, color) => self.fill(iso.poly(points), *color),
                Decal::Line(points, width, color) => self.stroke(iso.poly(points), *width, *color),
            };
        }
        self
    }

    /// `[left, top, width, height]` of everything drawn, strokes included.
    fn bounds(&self) -> [f32; 4] {
        let mut b = [f32::MAX, f32::MAX, f32::MIN, f32::MIN];
        for mark in &self.0 {
            let (points, pad) = match mark {
                Mark::Fill(points, _) => (points, 1.0),
                Mark::Stroke(points, _, width, _) => (points, width / 2.0 + 1.0),
            };
            for [x, y] in points {
                b = [
                    b[0].min(x - pad),
                    b[1].min(y - pad),
                    b[2].max(x + pad),
                    b[3].max(y + pad),
                ];
            }
        }
        [b[0], b[1], (b[2] - b[0]).max(0.0), (b[3] - b[1]).max(0.0)]
    }

    /// The marks as a shape whose origin is the diorama point `o`.
    fn shape_from(&self, [ox, oy]: [f32; 2]) -> Shape {
        let shift = |points: &[[f32; 2]]| {
            points
                .iter()
                .map(|[x, y]| [x - ox, y - oy])
                .collect::<Vec<_>>()
        };
        self.0.iter().fold(Shape::new(), |shape, mark| match mark {
            Mark::Fill(points, color) => shape.fill(shift(points), *color),
            Mark::Stroke(points, closed, width, color) => {
                shape.stroke_with(shift(points), *closed, *width, rune::LineCap::Round, *color)
            }
        })
    }

    /// The marks as an element over `rect` (`[left, top, width, height]` in the diorama).
    fn el_in(&self, key: impl Into<String>, [x, y, w, h]: [f32; 4]) -> El {
        canvas(self.shape_from([x, y]))
            .key(key)
            .absolute(x, y)
            .size(w, h)
    }

    /// The marks as an element over just their bounds.
    fn el(&self, key: impl Into<String>) -> El {
        self.el_in(key, self.bounds())
    }
}

/// A moving or switchable part, painted after the boxes named in `after` (all of them; none:
/// over everything).
struct Sprite {
    after: &'static [&'static str],
    el: El,
}

fn sprite(after: &'static [&'static str], el: El) -> Sprite {
    Sprite { after, el }
}

/// A polygon around the circle at `c` of radius `r`.
fn circle([cx, cy]: [f32; 2], r: f32) -> Vec<[f32; 2]> {
    ellipse([cx, cy], r, r)
}

fn ellipse([cx, cy]: [f32; 2], rx: f32, ry: f32) -> Vec<[f32; 2]> {
    arc([cx, cy], rx, ry, 0.0, std::f32::consts::TAU, 32)
}

/// `n + 1` points along the ellipse at `c` from angle `a0` to `a1` (radians, clockwise from
/// the right on the page).
fn arc([cx, cy]: [f32; 2], rx: f32, ry: f32, a0: f32, a1: f32, n: usize) -> Vec<[f32; 2]> {
    (0..=n)
        .map(|i| {
            let a = a0 + (a1 - a0) * i as f32 / n as f32;
            [cx + rx * a.cos(), cy + ry * a.sin()]
        })
        .collect()
}

/// A rounded rectangle on the page.
fn round_rect([x, y]: [f32; 2], [w, h]: [f32; 2], r: f32) -> Vec<[f32; 2]> {
    use std::f32::consts::{FRAC_PI_2, PI};
    let r = r.min(w / 2.0).min(h / 2.0);
    let mut points = Vec::new();
    for (c, a) in [
        ([x + w - r, y + r], -FRAC_PI_2),
        ([x + w - r, y + h - r], 0.0),
        ([x + r, y + h - r], FRAC_PI_2),
        ([x + r, y + r], PI),
    ] {
        points.extend(arc(c, r, r, a, a + FRAC_PI_2, 6));
    }
    points
}

// ---------------------------------------------------------------------------------------------
// The cubicle.

fn floor_color() -> Color {
    cream().mix(paper(), 0.55)
}
fn wall_color() -> Color {
    red().mix(cream(), 0.45)
}
fn cap_color() -> Color {
    red().mix(ink(), 0.35)
}
fn desk_color() -> Color {
    cream().mix(ink(), 0.2)
}
fn dark() -> Color {
    ink().mix(paper(), 0.18)
}
fn metal() -> Color {
    paper().mix(ink(), 0.14)
}
fn cork() -> Color {
    cream().mix(red(), 0.18).mix(ink(), 0.22)
}

/// The cubicle's boxes, in any order ([`depth_order`] sorts them).
fn scene() -> Vec<Solid> {
    let grid = floor_color().mix(ink(), 0.12);
    let lane = paper().mix(ink(), 0.3);
    let mut floor = solid(
        "floor",
        [0.0, 0.0, -0.45],
        [10.0, 10.0, 0.45],
        floor_color(),
    );
    for i in 1..5 {
        let at = i as f32 * 2.0;
        floor = floor
            .line(vec![[at, 0.0, 0.0], [at, 10.0, 0.0]], 1.0, grid)
            .line(vec![[0.0, at, 0.0], [10.0, at, 0.0]], 1.0, grid);
    }
    let mut wall_a = solid("wall-a", [0.0, 0.0, 0.0], [10.0, 0.35, 4.2], wall_color())
        // The story wall: a board of three lanes, to do, doing and done.
        .fill(on_y(3.2, 2.0, 9.2, 3.9, 0.35), paper())
        .line(on_y(3.2, 2.0, 9.2, 3.9, 0.35), 1.2, ink())
        .line(vec![[5.2, 0.35, 2.1], [5.2, 0.35, 3.8]], 1.0, lane)
        .line(vec![[7.2, 0.35, 2.1], [7.2, 0.35, 3.8]], 1.0, lane);
    for x in [3.4, 5.4, 7.4] {
        wall_a = wall_a.fill(on_y(x, 3.62, x + 0.9, 3.74, 0.35), ink());
    }
    let wall_b = solid("wall-b", [0.0, 0.35, 0.0], [0.35, 9.65, 4.2], wall_color())
        // The corkboard, with two notes already pinned.
        .fill(on_x(7.85, 2.45, 9.75, 3.95, 0.35), cork())
        .line(on_x(7.85, 2.45, 9.75, 3.95, 0.35), 1.2, ink())
        .fill(on_x(8.0, 3.35, 8.4, 3.75, 0.35), paper())
        .fill(on_x(8.0, 2.6, 8.35, 2.95, 0.35), red().mix(paper(), 0.35));
    let drawer = desk_color().mix(ink(), 0.4);
    vec![
        floor,
        wall_a,
        wall_b,
        solid("cap-a", [0.0, 0.0, 4.2], [10.0, 0.35, 0.16], cap_color()),
        solid("cap-b", [0.0, 0.35, 4.2], [0.35, 9.65, 0.16], cap_color()),
        // The phone booth in the back corner: glass on the two open sides.
        solid("booth-floor", [0.35, 0.35, 0.0], [2.25, 2.25, 0.12], dark()),
        solid(
            "booth-stool",
            [0.9, 0.9, 0.12],
            [0.6, 0.6, 1.1],
            desk_color(),
        ),
        solid("booth-phone", [0.35, 1.2, 2.4], [0.14, 0.5, 0.75], ink()),
        solid("booth-post-x", [2.42, 0.35, 0.12], [0.18, 0.18, 5.3], red()),
        solid("booth-post-y", [0.35, 2.42, 0.12], [0.18, 0.18, 5.3], red()),
        solid("booth-post", [2.42, 2.42, 0.12], [0.18, 0.18, 5.3], red()),
        Solid {
            tone: Tone {
                top: paper().alpha(0.5),
                left: paper().alpha(0.42),
                right: paper().alpha(0.3),
            },
            ..solid(
                "booth-glass-y",
                [0.53, 2.5, 0.12],
                [1.89, 0.06, 5.3],
                paper(),
            )
        }
        .glass(),
        Solid {
            tone: Tone {
                top: paper().alpha(0.5),
                left: paper().alpha(0.42),
                right: paper().alpha(0.3),
            },
            ..solid(
                "booth-glass-x",
                [2.5, 0.53, 0.12],
                [0.06, 1.89, 5.3],
                paper(),
            )
        }
        .glass(),
        solid(
            "booth-roof",
            [0.3, 0.3, 5.42],
            [2.35, 2.35, 0.3],
            cap_color(),
        ),
        // The desk along the left partition.
        solid(
            "desk-drawers",
            [0.45, 3.1, 0.0],
            [2.3, 1.3, 1.95],
            desk_color(),
        )
        .line(on_x(3.25, 1.0, 4.25, 1.0, 2.75), 1.0, drawer)
        .fill(on_x(3.65, 1.4, 3.85, 1.5, 2.75), drawer)
        .fill(on_x(3.65, 0.45, 3.85, 0.55, 2.75), drawer),
        solid("desk-leg", [2.8, 7.2, 0.0], [0.2, 0.2, 1.95], desk_color()),
        solid(
            "desk-leg-back",
            [0.45, 7.2, 0.0],
            [0.2, 0.2, 1.95],
            desk_color(),
        ),
        solid(
            "desk-top",
            [0.35, 3.0, 1.95],
            [2.75, 4.6, 0.25],
            desk_color(),
        ),
        // The inbox tray under the mail tube, which comes down from the ceiling.
        solid("tray", [0.6, 3.3, 2.2], [1.3, 1.1, 0.3], metal()),
        solid("tube-mouth", [0.78, 3.38, 3.3], [0.94, 0.94, 0.22], red()),
        solid("tube", [0.85, 3.45, 3.52], [0.8, 0.8, 4.1], metal()),
        solid("tube-plate", [0.6, 3.2, 7.62], [1.3, 1.3, 0.12], ink()),
        solid("monitor-stand", [0.7, 5.1, 2.2], [0.3, 0.4, 0.6], ink()),
        solid("monitor", [0.8, 4.4, 2.8], [0.18, 1.8, 1.25], dark())
            .fill(on_x(4.55, 2.92, 6.05, 3.95, 0.98), ink().mix(paper(), 0.3))
            .line(
                vec![[0.98, 4.75, 3.7], [0.98, 5.6, 3.7]],
                1.5,
                paper().alpha(0.6),
            )
            .line(
                vec![[0.98, 4.75, 3.45], [0.98, 5.8, 3.45]],
                1.5,
                paper().alpha(0.6),
            )
            .line(
                vec![[0.98, 4.75, 3.2], [0.98, 5.35, 3.2]],
                1.5,
                paper().alpha(0.6),
            ),
        solid("dial-base", [2.0, 6.45, 2.2], [0.7, 0.45, 0.22], ink()),
        solid("lamp-base", [0.55, 6.7, 2.2], [0.6, 0.6, 0.1], ink()),
        solid("lamp-pole", [0.78, 6.93, 2.3], [0.14, 0.14, 1.2], ink()),
        solid("lamp-head", [0.6, 6.75, 3.5], [0.7, 0.55, 0.3], red()),
        solid("chair-base", [3.65, 4.65, 0.0], [1.3, 1.3, 0.15], ink()),
        solid("chair-pole", [4.2, 5.2, 0.15], [0.2, 0.2, 0.95], ink()),
        solid("chair-seat", [3.5, 4.5, 1.1], [1.6, 1.6, 0.3], red()),
        solid("chair-back", [4.85, 4.55, 1.4], [0.25, 1.5, 1.7], red()),
        // The filing cabinet, its tray on top.
        solid(
            "cabinet",
            [0.35, 7.9, 0.0],
            [1.6, 1.7, 2.0],
            cream().mix(ink(), 0.42),
        )
        .line(on_x(8.05, 0.15, 9.45, 0.9, 1.95), 1.0, ink())
        .line(on_x(8.05, 1.05, 9.45, 1.85, 1.95), 1.0, ink())
        .fill(on_x(8.55, 0.62, 8.95, 0.72, 1.95), ink())
        .fill(on_x(8.55, 1.52, 8.95, 1.62, 1.95), ink()),
        solid("filing-tray", [0.5, 8.1, 2.0], [1.3, 1.3, 0.22], metal())
            .fill(flat(0.65, 8.25, 1.6, 9.2, 2.225), paper()),
        // The bin: open at the top.
        solid("bin-floor", [3.6, 7.9, 0.0], [0.8, 0.8, 0.05], dark()),
        solid("bin-back-x", [3.6, 7.9, 0.05], [0.08, 0.8, 1.05], dark()),
        solid("bin-back-y", [3.68, 7.9, 0.05], [0.72, 0.08, 1.05], dark()),
        solid(
            "bin-front-y",
            [3.68, 8.62, 0.05],
            [0.64, 0.08, 1.05],
            dark(),
        ),
        solid(
            "bin-front-x",
            [4.32, 7.98, 0.05],
            [0.08, 0.72, 1.05],
            dark(),
        ),
    ]
}

/// Slow, calm settling for things that travel.
const GLIDE: Spring = Spring::new(0.7, 0.12);
/// A landing with a little bounce.
const LAND: Spring = Spring::new(0.55, 0.3);
/// A quick fade in or out.
const FADE: motion::Tween = motion::Tween::ease(220);
/// The lights coming on.
const LIGHTS: motion::Tween = motion::Tween::ease(700);

/// `e` resting in place when `on`, else `from` away and invisible; it travels on `spring` and
/// fades, both after `delay` seconds.
fn arrive(e: El, on: bool, from: [f32; 2], spring: Spring, delay: f32) -> El {
    let ([x, y], opacity) = if on { ([0.0; 2], 1.0) } else { (from, 0.0) };
    e.offset(x, y)
        .offset_motion(spring.delay(delay))
        .opacity(opacity)
        .opacity_motion(FADE.anim().delay(delay))
}

/// `e` faded in when `on`, after `delay` seconds.
fn appear(e: El, on: bool, delay: f32) -> El {
    e.opacity(if on { 1.0 } else { 0.0 })
        .opacity_motion(FADE.anim().delay(delay))
}

/// A line of text centred on the diorama point `c`, in a `w × h` box.
fn label_at(key: &str, [cx, cy]: [f32; 2], [w, h]: [f32; 2], child: El) -> El {
    row()
        .key(key)
        .absolute(cx - w / 2.0, cy - h / 2.0)
        .size(w, h)
        .center()
        .child(child)
}

/// The moving and switchable parts for `ticks`.
fn props(iso: Iso, ticks: Ticks) -> Vec<Sprite> {
    let u = iso.u;
    let lit = ticks.all();
    let mut out = Vec::new();

    // The lights: a warm floor, paper-bright partition tops, the screen and the desk lamp.
    let glow = Pen::default()
        .fill(iso.poly(&flat(0.6, 0.6, 9.6, 9.6, 0.0)), paper().alpha(0.6))
        .fill(
            iso.poly(&flat(1.6, 2.6, 7.4, 8.4, 0.0)),
            paper().alpha(0.85),
        );
    out.push(sprite(
        &["floor"],
        glow.el("office-lit-floor")
            .opacity(if lit { 1.0 } else { 0.0 })
            .opacity_motion(LIGHTS.anim().delay(0.2)),
    ));
    let lit_cap = tone(paper());
    let caps = Pen::default()
        .solid(
            iso,
            &Solid {
                tone: lit_cap,
                ..solid("", [0.0, 0.0, 4.2], [10.0, 0.35, 0.16], paper())
            },
        )
        .solid(
            iso,
            &Solid {
                tone: lit_cap,
                ..solid("", [0.0, 0.35, 4.2], [0.35, 9.65, 0.16], paper())
            },
        );
    out.push(sprite(
        &["cap-a", "cap-b"],
        caps.el("office-lit-caps")
            .opacity(if lit { 1.0 } else { 0.0 })
            .opacity_motion(LIGHTS.anim().delay(0.35)),
    ));
    let screen = Pen::default()
        .fill(iso.poly(&on_x(4.55, 2.92, 6.05, 3.95, 0.985)), paper())
        .stroke(
            iso.poly(&[[0.985, 4.75, 3.7], [0.985, 5.6, 3.7]]),
            1.5,
            red(),
        )
        .stroke(
            iso.poly(&[[0.985, 4.75, 3.45], [0.985, 5.8, 3.45]]),
            1.5,
            ink(),
        )
        .stroke(
            iso.poly(&[[0.985, 4.75, 3.2], [0.985, 5.35, 3.2]]),
            1.5,
            ink(),
        );
    out.push(sprite(
        &["monitor"],
        screen
            .el("office-lit-screen")
            .opacity(if lit { 1.0 } else { 0.0 })
            .opacity_motion(LIGHTS.anim().delay(0.5)),
    ));
    let lamp = Pen::default()
        .fill(
            iso.poly(&[
                [1.3, 6.8, 3.5],
                [1.3, 7.25, 3.5],
                [2.6, 7.5, 2.205],
                [2.95, 6.55, 2.205],
                [2.3, 5.95, 2.205],
            ]),
            paper().alpha(0.5),
        )
        .fill(iso.poly(&on_x(6.8, 3.52, 7.25, 3.78, 1.305)), paper());
    out.push(sprite(
        &["lamp-head"],
        lamp.el("office-lit-lamp")
            .opacity(if lit { 1.0 } else { 0.0 })
            .opacity_motion(LIGHTS.anim().delay(0.1)),
    ));

    // 1. Email cards drop down the tube into the tray. The tube paints over them, so they fall
    // out of its mouth.
    for (i, [jx, jy]) in [[0.0, 0.0], [0.05, -0.05], [-0.04, 0.04]]
        .into_iter()
        .enumerate()
    {
        let (x0, y0, z) = (0.97 + jx, 3.57 + jy, 2.52 + i as f32 * 0.07);
        let (x1, y1) = (x0 + 0.58, y0 + 0.56);
        let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
        let mut card = Pen::default()
            .fill(iso.poly(&flat(x0, y0, x1, y1, z)), paper())
            .ring(iso.poly(&flat(x0, y0, x1, y1, z)), 1.0, ink())
            .stroke(
                iso.poly(&[[x0, y0, z], [cx, cy, z], [x0, y1, z]]),
                1.0,
                ink(),
            );
        if i == 2 {
            card = card.fill(circle(iso.p([x1 - 0.12, y1 - 0.12, z]), u * 0.07), red());
        }
        out.push(sprite(
            &["tray"],
            arrive(
                card.el(format!("office-inbox-card-{i}")),
                ticks.on(INBOX),
                iso.d([0.0, 0.0, 1.4]),
                LAND,
                i as f32 * 0.25,
            ),
        ));
    }

    // 2. The spam dial swings to "spam" and one card slides off the desk into the bin.
    let c = iso.p([2.35, 6.67, 2.44]);
    let r = u * 0.62;
    let face = Pen::default()
        .fill(
            arc(c, r, r, std::f32::consts::PI, std::f32::consts::TAU, 24),
            paper(),
        )
        .stroke(arc(c, r * 0.78, r * 0.78, 3.3, 4.2, 8), u * 0.1, cream())
        .stroke(
            arc(c, r * 0.78, r * 0.78, 4.3, 5.1, 8),
            u * 0.1,
            red().mix(cream(), 0.5),
        )
        .stroke(arc(c, r * 0.78, r * 0.78, 5.2, 6.1, 8), u * 0.1, red())
        .ring(
            arc(c, r, r, std::f32::consts::PI, std::f32::consts::TAU, 24),
            1.5,
            ink(),
        );
    out.push(sprite(&["dial-base"], face.el("office-dial")));
    let needle = Pen::default()
        .stroke(vec![c, [c[0], c[1] - r * 0.82]], 2.2, ink())
        .fill(circle(c, u * 0.09), red());
    out.push(sprite(
        &["dial-base"],
        needle
            .el_in("office-dial-needle", [c[0] - r, c[1] - r, r * 2.0, r * 2.0])
            .rotate(if ticks.on(TRIAGE) { 1.1 } else { -1.1 })
            .rotate_motion(Spring::new(0.9, 0.4).delay(0.05))
            .motion_intent(rune::MotionIntent::OVERSHOOT),
    ));
    let (x0, y0, x1, y1, z) = (2.05, 3.35, 2.85, 3.8, 2.225);
    let spam = Pen::default()
        .fill(iso.poly(&flat(x0, y0, x1, y1, z)), red().mix(paper(), 0.55))
        .ring(iso.poly(&flat(x0, y0, x1, y1, z)), 1.0, red())
        .stroke(iso.poly(&[[2.2, 3.5, z], [2.65, 3.5, z]]), 1.2, red())
        .stroke(iso.poly(&[[2.2, 3.65, z], [2.5, 3.65, z]]), 1.2, red());
    // Into the bin, lying just under its rim.
    let to_bin = iso.d([4.0 - 2.45, 8.3 - 3.575, 1.0 - z]);
    let binned = ticks.on(TRIAGE);
    let ([bx, by], scale) = if binned {
        (to_bin, 0.6)
    } else {
        ([0.0; 2], 1.0)
    };
    out.push(sprite(
        &["bin-back-x", "bin-back-y"],
        spam.el("office-spam-card")
            .offset(bx, by)
            .offset_motion(GLIDE.delay(0.5))
            .scale(scale)
            .scale_motion(GLIDE.delay(0.5)),
    ));

    // 3. An envelope lands in front of the screen and is stamped DRAFT.
    let (x0, y0, x1, y1, z) = (1.35, 4.75, 2.45, 5.55, 2.225);
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let envelope = Pen::default()
        .fill(iso.poly(&flat(x0, y0, x1, y1, z)), paper())
        .ring(iso.poly(&flat(x0, y0, x1, y1, z)), 1.2, ink())
        .stroke(
            iso.poly(&[[x0, y0, z], [cx, cy, z], [x1, y0, z]]),
            1.0,
            ink(),
        );
    let drafted = ticks.on(DRAFT);
    out.push(sprite(
        &["desk-top", "monitor", "monitor-stand"],
        arrive(
            envelope.el("office-envelope"),
            drafted,
            [0.0, -u * 0.8],
            LAND,
            0.0,
        ),
    ));
    let stamp = text("DRAFT")
        .font(inter(u * 0.36, 800.).lh(u * 0.42))
        .color(red())
        .px(u * 0.12)
        .border(1.5, red())
        .radius(3.0)
        .fill(paper().alpha(0.85));
    out.push(sprite(
        &["desk-top", "monitor", "monitor-stand"],
        appear(
            label_at(
                "office-draft-stamp",
                iso.p([cx, cy, z]),
                [u * 2.2, u * 0.8],
                stamp,
            ),
            drafted,
            0.45,
        )
        .rotate(-0.22)
        .scale(if drafted { 1.0 } else { 1.8 })
        .scale_motion(Spring::new(0.35, 0.3).delay(0.45)),
    ));

    // 4. Text bubbles float into the phone booth.
    for (i, (at, fill, line)) in [
        ([1.9, 2.56, 4.45], paper(), ink()),
        ([2.2, 2.56, 3.6], red(), paper()),
        ([1.8, 2.56, 2.75], paper(), ink()),
    ]
    .into_iter()
    .enumerate()
    {
        let [cx, cy] = iso.p(at);
        let (w, h) = (u * 1.05, u * 0.62);
        let (x, y) = (cx - w / 2.0, cy - h / 2.0);
        let mut body = round_rect([x, y], [w, h], u * 0.22);
        // The tail, at the bottom left.
        let tail = [
            [x + w * 0.22, y + h],
            [x + w * 0.12, y + h + u * 0.22],
            [x + w * 0.4, y + h],
        ];
        let at_bottom = body
            .iter()
            .position(|p| p[1] >= y + h - 0.01 && p[0] <= x + w * 0.5)
            .unwrap_or(0);
        body.splice(at_bottom..at_bottom, tail);
        let bubble = Pen::default()
            .fill(body.clone(), fill)
            .ring(body, 1.2, ink())
            .stroke(
                vec![[x + w * 0.2, y + h * 0.38], [x + w * 0.8, y + h * 0.38]],
                1.4,
                line,
            )
            .stroke(
                vec![[x + w * 0.2, y + h * 0.64], [x + w * 0.6, y + h * 0.64]],
                1.4,
                line,
            );
        out.push(sprite(
            &[],
            arrive(
                bubble.el(format!("office-bubble-{i}")),
                ticks.on(TEXTS),
                [u * 2.6, u * 3.2],
                Spring::new(0.8, 0.2),
                i as f32 * 0.18,
            ),
        ));
    }

    // 5. The Finder's compass spins and a dotted path runs to the filing tray, where the lease
    // turns up.
    let found = ticks.on(FINDER);
    let foot = iso.p([7.6, 6.6, 0.0]);
    let c = iso.p([7.6, 6.6, 1.35]);
    let stand = Pen::default()
        .fill(ellipse(foot, u * 0.55, u * 0.27), ink().alpha(0.18))
        .stroke(vec![foot, c], 2.0, ink());
    out.push(sprite(&[], stand.el("office-compass-stand")));
    let r = u * 0.62;
    let mut rose = Pen::default()
        .fill(circle(c, r), paper())
        .ring(circle(c, r), 2.0, ink());
    for k in 0..4 {
        let a = k as f32 * std::f32::consts::FRAC_PI_2;
        let (dx, dy) = (a.cos(), a.sin());
        rose = rose.stroke(
            vec![
                [c[0] + dx * r * 0.72, c[1] + dy * r * 0.72],
                [c[0] + dx * r * 0.88, c[1] + dy * r * 0.88],
            ],
            1.5,
            ink(),
        );
    }
    let w = r * 0.22;
    let rose = rose
        .fill(
            vec![[c[0] - w, c[1]], [c[0], c[1] - r * 0.66], [c[0] + w, c[1]]],
            red(),
        )
        .fill(
            vec![[c[0] - w, c[1]], [c[0], c[1] + r * 0.66], [c[0] + w, c[1]]],
            ink(),
        );
    out.push(sprite(
        &[],
        rose.el_in(
            "office-compass",
            [c[0] - r - 2.0, c[1] - r - 2.0, r * 2.0 + 4.0, r * 2.0 + 4.0],
        )
        .rotate(if found {
            4.0 * std::f32::consts::PI
        } else {
            0.0
        })
        .rotate_motion(motion::Tween::bezier(1600, [0.22, 1.0, 0.36, 1.0]).anim()),
    ));
    if found {
        let route = [
            [7.6, 6.6, 0.0],
            [7.6, 9.0, 0.0],
            [1.97, 9.0, 0.0],
            [1.97, 9.0, 2.0],
            [1.97, 9.0, 2.24],
            [1.3, 8.85, 2.24],
        ];
        let mut path = Pen::default();
        for dash in dashes(&route, 0.3, 0.22) {
            path = path.stroke(iso.poly(&dash), 2.4, red());
        }
        let end = iso.p([1.3, 8.85, 2.24]);
        let path = path.fill(circle(end, u * 0.14), red());
        out.push(sprite(
            &[],
            path.el("office-finder-path")
                .transition(Transition::draw().springs(SpringPair::new(
                    Spring::new(1.3, 0.0),
                    Spring::new(0.3, 0.0),
                )))
                .enter_delay(0.6),
        ));
    }
    let lease = Pen::default()
        .fill(iso.poly(&on_x(8.45, 2.25, 9.15, 3.05, 1.15)), paper())
        .ring(iso.poly(&on_x(8.45, 2.25, 9.15, 3.05, 1.15)), 1.2, ink())
        .stroke(
            iso.poly(&[[1.15, 8.6, 2.85], [1.15, 9.0, 2.85]]),
            1.2,
            ink(),
        )
        .stroke(
            iso.poly(&[[1.15, 8.6, 2.65], [1.15, 8.9, 2.65]]),
            1.2,
            ink(),
        )
        .fill(circle(iso.p([1.15, 8.8, 2.42]), u * 0.1), red());
    out.push(sprite(
        &["filing-tray"],
        arrive(lease.el("office-lease"), found, [0.0, u * 0.6], LAND, 1.5),
    ));

    // 6. Story cards slide along the story wall to the rocket.
    let shipped = ticks.on(TICKETS);
    let lane = iso.d([4.0, 0.0, 0.0]);
    for (i, (z, fill)) in [
        (3.15, cream()),
        (2.7, red().mix(paper(), 0.45)),
        (2.25, cream()),
    ]
    .into_iter()
    .enumerate()
    {
        let quad = on_y(3.45, z, 4.95, z + 0.35, 0.36);
        let card = Pen::default()
            .fill(iso.poly(&quad), fill)
            .ring(iso.poly(&quad), 1.0, ink())
            .stroke(
                iso.poly(&[[3.6, 0.36, z + 0.18], [4.5, 0.36, z + 0.18]]),
                1.2,
                ink(),
            );
        let [x, y] = if shipped { lane } else { [0.0; 2] };
        out.push(sprite(
            &["wall-a"],
            card.el(format!("office-story-{i}"))
                .offset(x, y)
                .offset_motion(GLIDE.delay(i as f32 * 0.15)),
        ));
    }
    let rocket = text("🚀").font(TextStyle::new(u * 0.8, 400.).lh(u));
    out.push(sprite(
        &["wall-a"],
        label_at(
            "office-rocket",
            iso.p([9.6, 0.36, 3.3]),
            [u * 1.2, u * 1.2],
            rocket,
        )
        .opacity(if shipped { 1.0 } else { 0.35 })
        .opacity_motion(FADE.anim().delay(0.6))
        .scale(if shipped { 1.25 } else { 1.0 })
        .scale_motion(Spring::new(0.5, 0.45).delay(0.6))
        .motion_intent(rune::MotionIntent::OVERSHOOT),
    ));

    // 7. A screenshot of an error pins onto the corkboard.
    let pinned = ticks.on(SCREENSHOT);
    let frame = on_x(8.5, 2.62, 9.45, 3.62, 0.36);
    let window = on_x(8.6, 2.72, 9.35, 3.42, 0.36);
    let photo = Pen::default()
        .fill(iso.poly(&frame), paper())
        .ring(iso.poly(&frame), 1.0, ink())
        .fill(iso.poly(&window), ink().mix(paper(), 0.2))
        .fill(iso.poly(&on_x(8.6, 3.28, 9.35, 3.42, 0.36)), red())
        .stroke(
            iso.poly(&[[0.36, 8.8, 3.12], [0.36, 9.15, 2.92]]),
            1.6,
            red(),
        )
        .stroke(
            iso.poly(&[[0.36, 8.8, 2.92], [0.36, 9.15, 3.12]]),
            1.6,
            red(),
        )
        .stroke(
            iso.poly(&[[0.36, 8.72, 2.8], [0.36, 9.25, 2.8]]),
            1.2,
            paper().alpha(0.7),
        );
    out.push(sprite(
        &["wall-b"],
        arrive(photo.el("office-photo"), pinned, [0.0, -u * 0.5], LAND, 0.0)
            .scale(if pinned { 1.0 } else { 1.3 })
            .scale_motion(LAND),
    ));
    let head = iso.p([0.36, 8.97, 3.6]);
    let pin = Pen::default().fill(circle(head, u * 0.13), red()).fill(
        circle([head[0] - u * 0.04, head[1] - u * 0.04], u * 0.04),
        paper(),
    );
    out.push(sprite(
        &["wall-b"],
        appear(pin.el("office-pin"), pinned, 0.4)
            .scale(if pinned { 1.0 } else { 1.8 })
            .scale_motion(Spring::new(0.35, 0.3).delay(0.4)),
    ));
    out
}

/// The polyline through `points` cut into dashes `dash` long with `gap` between, in world units.
fn dashes(points: &[[f32; 3]], dash: f32, gap: f32) -> Vec<Vec<[f32; 3]>> {
    let lerp = |a: [f32; 3], b: [f32; 3], t: f32| {
        [
            a[0] + (b[0] - a[0]) * t,
            a[1] + (b[1] - a[1]) * t,
            a[2] + (b[2] - a[2]) * t,
        ]
    };
    let mut out = Vec::new();
    let mut current: Vec<[f32; 3]> = Vec::new();
    // How far into the current dash (positive) or gap (negative) the walk is.
    let mut drawing = true;
    let mut left = dash;
    for w in points.windows(2) {
        let (a, b) = (w[0], w[1]);
        let len = ((b[0] - a[0]).powi(2) + (b[1] - a[1]).powi(2) + (b[2] - a[2]).powi(2)).sqrt();
        let mut at = 0.0;
        while at < len {
            let step = left.min(len - at);
            let (p, q) = (lerp(a, b, at / len), lerp(a, b, (at + step) / len));
            if drawing {
                if current.is_empty() {
                    current.push(p);
                }
                current.push(q);
            }
            at += step;
            left -= step;
            if left <= 1e-5 {
                if drawing {
                    out.push(std::mem::take(&mut current));
                }
                drawing = !drawing;
                left = if drawing { dash } else { gap };
            }
        }
    }
    if current.len() >= 2 {
        out.push(current);
    }
    out
}

/// The cubicle `width` points wide: the boxes back to front in a few canvases, with the parts
/// slotted in after the boxes they rest on.
fn diorama(width: f32, ticks: Ticks, reduced: bool) -> El {
    let iso = Iso::fit(width);
    let [w, h] = iso.size();
    let solids = scene();
    let order = depth_order(&solids, iso);
    // slots[k]: the parts painted after the first k boxes of `order`.
    let mut slots: Vec<Vec<El>> = (0..=order.len()).map(|_| Vec::new()).collect();
    for sprite in props(iso, ticks) {
        let at = sprite
            .after
            .iter()
            .map(|id| {
                let at = order.iter().position(|&i| solids[i].id == *id);
                debug_assert!(at.is_some(), "no box {id} in the cubicle");
                at.map_or(order.len(), |at| at + 1)
            })
            .max()
            .unwrap_or(order.len());
        slots[at].push(sprite.el);
    }
    let mut children = Vec::new();
    let mut pen = Pen::default();
    let mut layer = 0;
    for (k, &i) in order.iter().enumerate() {
        pen = pen.solid(iso, &solids[i]);
        let parts = std::mem::take(&mut slots[k + 1]);
        if !parts.is_empty() || k + 1 == order.len() {
            children.push(pen.el_in(format!("office-layer-{layer}"), [0.0, 0.0, w, h]));
            pen = Pen::default();
            layer += 1;
            children.extend(parts);
        }
    }
    let cubicle = el()
        .key("office-cubicle")
        .role("img")
        .label(if ticks.all() {
            "Mia's cubicle, all lit up"
        } else {
            "Mia's cubicle"
        })
        .size(w, h)
        .children(children);
    if reduced {
        // Reduced motion: every part lands at its end state at once.
        cubicle.instant_changes()
    } else {
        cubicle
    }
}

// ---------------------------------------------------------------------------------------------
// The page.

/// The checklist row for step `ix`: a button that ticks or unticks it.
fn step_row(ix: usize, on: bool) -> El {
    let step = &STEPS[ix];
    let mut boxed = row()
        .size(24., 24.)
        .mt(2.)
        .center()
        .radius(7.)
        .border(2., ink())
        .fill(if on { red() } else { paper() })
        .motion(motion::CONTROL.spring());
    if on {
        boxed = boxed.child(
            canvas(Shape::new().stroke(vec![[2., 7.5], [5.5, 11.], [12., 3.5]], 2.5, paper()))
                .size(14., 14.),
        );
    }
    let copy = col()
        .grow(1.)
        .min_w(0.)
        .gap(2.)
        .child(
            text(format!("{}. {}", ix + 1, step.title))
                .font(inter(16., 700.).lh(22.))
                .color(ink()),
        )
        .child(
            text(format!("Do this: {}", step.todo))
                .font(inter(14., 450.).lh(20.))
                .color(ink())
                .opacity(0.8)
                .wrap(),
        );
    let state = if on { "done" } else { "not done" };
    motion::pressable(row())
        .key(format!("office-step-{}", step.id))
        .role("button")
        .label(format!("{}, {state}", step.title))
        .checked(on)
        .w_full()
        .items_start()
        .gap(14.)
        .px(16.)
        .py(12.)
        .radius(14.)
        .border(2., if on { ink() } else { cream().mix(ink(), 0.35) })
        .fill(if on {
            paper()
        } else {
            cream().mix(paper(), 0.3)
        })
        .hover(paper().mix(cream(), 0.2))
        .motion(motion::CONTROL.spring())
        .cursor(Cursor::Pointer)
        .on_press(move |s: &mut State| toggle(s, ix))
        .child(boxed)
        .child(copy)
}

fn checklist(ticks: Ticks) -> El {
    let done = ticks.count();
    let bar = row().w_full().gap(4.).children((0..STEPS.len()).map(|i| {
        el().h(8.)
            .grow(1.)
            .radius(4.)
            .fill(if i < done { red() } else { ink().alpha(0.15) })
            .motion(motion::CONTROL.spring())
    }));
    let mut progress = col()
        .w_full()
        .gap(8.)
        .mb(6.)
        .child(
            text(format!("{done} of {} done", STEPS.len()))
                .key("office-progress")
                .font(inter(15., 650.))
                .color(ink()),
        )
        .child(bar);
    if ticks.all() {
        progress = progress.child(
            text("Floor 1 done")
                .key("office-floor-done")
                .font(inter(20., 800.).lh(28.))
                .color(red()),
        );
    }
    col()
        .w_full()
        .gap(10.)
        .child(progress)
        .children((0..STEPS.len()).map(|ix| step_row(ix, ticks.on(ix))))
}

fn header(narrow: bool) -> El {
    let wordmark = spaced(family::ARCHIVO_BLACK, 26., -0.5)
        .line_height(26. * 1.55)
        .run("roostr", Some(ink()))
        .run(".", Some(red()))
        .build(Theme::dark())
        .key("office-home")
        .cursor(Cursor::Pointer)
        .on_press(|s: &mut State| nav::navigate(Route::Site(SitePage::Landing), s));
    let size = if narrow { 34. } else { 52. };
    col()
        .w_full()
        .gap(10.)
        .pt(if narrow { 12. } else { 20. })
        .pb(if narrow { 16. } else { 28. })
        .child(row().mb(if narrow { 12. } else { 20. }).child(wordmark))
        .child(
            text("The Roostr Office")
                .font(
                    TextStyle::new(size, 400.)
                        .family(family::ARCHIVO_BLACK)
                        .lh(size * 1.05),
                )
                .color(ink())
                .wrap(),
        )
        .child(
            text("Floor 1 · Founder — Mia runs a 6-person startup. Roostr reads her inbox, drafts replies and keeps the team's work in one place.")
                .font(inter(if narrow { 15. } else { 17. }, 500.))
                .color(ink())
                .opacity(0.85)
                .wrap()
                .max_w(640.),
        )
}

/// The office page, filling its parent.
pub(crate) fn view(s: &State, cx: &mut Cx<State>) -> El {
    let [w, _] = cx.layout_size(ROOT).unwrap_or([1280., 800.]);
    let narrow = w < 980.;
    let pad_x = if w <= 600. { 20. } else { 32. };
    let inner = w.min(1200.) - 2. * pad_x;
    let ticks = Ticks::load(s);
    let reduced = cx.is_reduced_motion();
    let floor = if narrow {
        col()
            .w_full()
            .gap(20.)
            .child(
                row()
                    .w_full()
                    .justify_center()
                    .child(diorama(inner.min(620.), ticks, reduced)),
            )
            .child(checklist(ticks))
    } else {
        let gap = 40.;
        let art = ((inner - gap) * 0.56).min(700.);
        row()
            .w_full()
            .items_start()
            .gap(gap)
            .child(diorama(art, ticks, reduced))
            .child(col().w(inner - gap - art).child(checklist(ticks)))
    };
    let content = row().w_full().justify_center().child(
        col()
            .w_full()
            .max_w(1200.)
            .px(pad_x)
            .pb(64.)
            .child(header(narrow))
            .child(floor),
    );
    let viewport = track_scroll(
        s,
        ScrollArea::vertical(OFFICE_SCROLL, content).grow().w_full(),
    )
    .build(Theme::dark());
    scroll_root(
        col()
            .key(ROOT)
            .w_full()
            .h_full()
            .fill(cream())
            .clip_rounded(0.)
            .child(viewport),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_point_projects_two_to_one() {
        let iso = Iso {
            u: 10.,
            origin: [0., 0.],
        };
        assert_eq!(iso.p([1., 0., 0.]), [10., 5.]);
        assert_eq!(iso.p([0., 1., 0.]), [-10., 5.]);
        assert_eq!(iso.p([0., 0., 1.]), [0., -10.]);
        assert_eq!(iso.d([2., 2., 1.]), [0., 10.]);
    }

    #[test]
    fn a_box_shows_three_faces_shaded_top_lightest() {
        let iso = Iso {
            u: 10.,
            origin: [0., 0.],
        };
        let t = tone(red());
        let [left, right, top] = iso_box(iso, [0., 0., 0.], [1., 1., 1.], t);
        assert_eq!(top.0, vec![[0., -10.], [10., -5.], [0., 0.], [-10., -5.]]);
        assert_eq!(left.0, vec![[-10., 5.], [0., 10.], [0., 0.], [-10., -5.]]);
        assert_eq!(right.0, vec![[10., 5.], [0., 10.], [0., 0.], [10., -5.]]);
        let light = |c: Color| c.r + c.g + c.b;
        assert!(light(top.1) > light(left.1) && light(left.1) > light(right.1));
    }

    #[test]
    fn boxes_paint_back_to_front() {
        let iso = Iso::fit(220.);
        let front = solid("front", [2., 2., 0.], [1., 1., 1.], red());
        let back = solid("back", [1., 1., 0.], [1., 1., 1.], red());
        let above = solid("above", [1., 1., 1.], [1., 1., 1.], red());
        let ids = |solids: &[Solid]| {
            depth_order(solids, iso)
                .into_iter()
                .map(|i| solids[i].id)
                .collect::<Vec<_>>()
        };
        assert_eq!(ids(&[front, above, back]), ["back", "above", "front"]);
        // Every box the scene's parts rest on exists, and the walls go first.
        let solids = scene();
        let order = ids(&solids);
        assert_eq!(order[..3], ["floor", "wall-a", "wall-b"]);
        for sprite in props(iso, Ticks::default()) {
            for id in sprite.after {
                assert!(order.contains(id), "{id}");
            }
        }
    }

    #[test]
    fn dashes_cut_a_line() {
        let d = dashes(&[[0., 0., 0.], [1., 0., 0.]], 0.3, 0.2);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0], vec![[0., 0., 0.], [0.3, 0., 0.]]);
        assert!((d[1][0][0] - 0.5).abs() < 1e-5 && (d[1][1][0] - 0.8).abs() < 1e-5);
    }
}
