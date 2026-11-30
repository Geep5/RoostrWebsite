//! `/office`: the Roostr Office, an isometric building with one floor per role. Floor 1 is the
//! mailroom: a small diorama beside a checklist of four things to try with email in Roostr.
//! Ticking a step plays its part of the diorama once and leaves it at rest; with all four
//! ticked the room lights up. The ticks are this browser's, in the UI state
//! ([`MAILROOM_KEY`]).
//!
//! The diorama is drawn by a small isometric engine: [`Iso`] projects world points (x right
//! and down, y left and down, z up; one unit is a floor tile) to the page, [`iso_box`] turns a
//! box into the three faces the viewer sees, shaded top lightest, left mid and right darkest,
//! and [`depth_order`] sorts the boxes back to front. Static boxes paint into a few canvases;
//! the moving parts ([`Sprite`]s) are elements of their own, slotted into the depth order after
//! the box they rest on, and animate by Rune's offset, opacity and scale motion.

use roostr_core::State;
use roostr_core::nav::{self, Route, SitePage};
use roostr_ui::fonts::family;
use roostr_ui::{ScrollArea, Theme, motion};
use rune::{AnimExt, Color, Cursor, Cx, El, Shape, Spring, TextStyle, canvas, col, el, row, text};

use crate::landing::{cream, ink, inter, paper, red, spaced};
use crate::{OFFICE_SCROLL, scroll_root, track_scroll};

/// The office's root element: its size is the page's viewport.
const ROOT: &str = "site-office";

/// The UI state key of Floor 1's ticked steps: the ids of the ticked [`STEPS`].
pub(crate) const MAILROOM_KEY: &str = "office-mailroom";

/// One thing to try, and what it plays in the diorama.
pub(crate) struct Step {
    pub id: &'static str,
    pub title: &'static str,
    /// The "Do this" line.
    pub todo: &'static str,
}

/// Floor 1's checklist, in order. The diorama's parts follow these indices.
pub(crate) const STEPS: [Step; 4] = [
    Step {
        id: "inbox",
        title: "Bring your inbox in",
        todo: "Connect Gmail and make an Inbox page that checks every 5 minutes.",
    },
    Step {
        id: "sort",
        title: "Sort with an agent",
        todo: "Add an email agent to sort what matters.",
    },
    Step {
        id: "junk",
        title: "Junk to the bin",
        todo: "Let it score spam and bin the junk.",
    },
    Step {
        id: "draft",
        title: "Drafts, never sends",
        todo: "@Mail Bot draft a reply.",
    },
];

const INBOX: usize = 0;
const SORT: usize = 1;
const JUNK: usize = 2;
const DRAFT: usize = 3;

/// Which of [`STEPS`] are ticked.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
struct Ticks([bool; STEPS.len()]);

impl Ticks {
    fn load(s: &State) -> Self {
        let ids: Vec<String> = s.ui.get(MAILROOM_KEY).unwrap_or_default();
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
            s.ui.remove(MAILROOM_KEY);
        } else {
            s.ui.set(MAILROOM_KEY, &ids);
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
/// tall enough for the mail chute.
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

/// The upright rectangle `x0..x1 × z0..z1` in the plane `y` (a face looking down +y).
fn on_y(x0: f32, z0: f32, x1: f32, z1: f32, y: f32) -> Vec<[f32; 3]> {
    vec![[x0, y, z0], [x1, y, z0], [x1, y, z1], [x0, y, z1]]
}

/// The upright rectangle `y0..y1 × z0..z1` in the plane `x` (a face looking down +x).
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
    decals: Vec<Decal>,
}

fn solid(id: &'static str, at: [f32; 3], size: [f32; 3], color: Color) -> Solid {
    Solid {
        id,
        at,
        size,
        tone: tone(color),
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

    /// The box's visible faces, outlined, then its decals.
    fn solid(mut self, iso: Iso, s: &Solid) -> Self {
        let edge = s.tone.right.mix(ink(), 0.55);
        for (face, color) in iso_box(iso, s.at, s.size, s.tone) {
            self = self.fill(face.clone(), color).ring(face, 1.0, edge);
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

// ---------------------------------------------------------------------------------------------
// The mailroom.

fn floor_color() -> Color {
    cream().mix(paper(), 0.55)
}
fn wall_color() -> Color {
    red().mix(cream(), 0.45)
}
fn cap_color() -> Color {
    red().mix(ink(), 0.35)
}
fn wood() -> Color {
    cream().mix(ink(), 0.2)
}
fn dark() -> Color {
    ink().mix(paper(), 0.18)
}
fn metal() -> Color {
    paper().mix(ink(), 0.14)
}

/// One pigeonhole's opening, `x` wide and `z` tall.
const CUBBY: [f32; 2] = [0.96, 0.85];

/// The pigeonholes' front face (`y`).
const HOLES_FRONT: f32 = 1.35;

/// The pigeonholes' openings, 3 × 3 on the front of the unit against the right-hand wall: the
/// `(x, z)` of each one's bottom left corner, row by row from the top.
fn cubbies() -> [[f32; 2]; 9] {
    std::array::from_fn(|i| {
        let (row, col) = (i / 3, i % 3);
        [3.72 + col as f32 * 1.2, 2.55 - row as f32 * 1.1]
    })
}

/// The mailroom's boxes, in any order ([`depth_order`] sorts them).
fn scene() -> Vec<Solid> {
    let grid = floor_color().mix(ink(), 0.12);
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
    let mut holes = solid(
        "pigeonholes",
        [3.6, 0.35, 0.0],
        [3.6, HOLES_FRONT - 0.35, 3.6],
        wood(),
    );
    for [x, z] in cubbies() {
        holes = holes.fill(on_y(x, z, x + CUBBY[0], z + CUBBY[1], HOLES_FRONT), dark());
    }
    vec![
        floor,
        solid("wall-a", [0.0, 0.0, 0.0], [10.0, 0.35, 4.2], wall_color()),
        solid("wall-b", [0.0, 0.35, 0.0], [0.35, 9.65, 4.2], wall_color()),
        solid("cap-a", [0.0, 0.0, 4.2], [10.0, 0.35, 0.16], cap_color()),
        solid("cap-b", [0.0, 0.35, 4.2], [0.35, 9.65, 0.16], cap_color()),
        holes,
        // The counter along the left partition: the Inbox tray under the chute, the Drafts
        // tray further along.
        solid("counter", [0.35, 3.0, 0.0], [2.75, 4.6, 2.2], wood()).line(
            on_x(3.2, 0.25, 7.4, 1.95, 3.1),
            1.0,
            wood().mix(ink(), 0.4),
        ),
        solid("inbox-tray", [0.6, 3.3, 2.2], [1.3, 1.1, 0.3], metal()),
        solid("drafts-tray", [0.6, 6.0, 2.2], [1.3, 1.1, 0.3], metal()),
        // The mail chute, down from the ceiling.
        solid("chute-mouth", [0.78, 3.38, 3.3], [0.94, 0.94, 0.22], red()),
        solid("chute", [0.85, 3.45, 3.52], [0.8, 0.8, 4.1], metal()),
        solid("chute-plate", [0.6, 3.2, 7.62], [1.3, 1.3, 0.12], ink()),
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

/// A letter lying flat at height `z` over `[x0, y0, x1, y1]`, with its flap.
fn letter(iso: Iso, [x0, y0, x1, y1]: [f32; 4], z: f32, color: Color, edge: Color) -> Pen {
    let (cx, cy) = ((x0 + x1) / 2.0, (y0 + y1) / 2.0);
    let outline = iso.poly(&flat(x0, y0, x1, y1, z));
    Pen::default()
        .fill(outline.clone(), color)
        .ring(outline, 1.0, edge)
        .stroke(
            iso.poly(&[[x0, y0, z], [cx, cy, z], [x1, y0, z]]),
            1.0,
            edge,
        )
}

/// The moving and switchable parts for `ticks`.
fn props(iso: Iso, ticks: Ticks) -> Vec<Sprite> {
    let u = iso.u;
    let lit = ticks.all();
    let lights = |e: El, delay: f32| {
        e.opacity(if lit { 1.0 } else { 0.0 })
            .opacity_motion(LIGHTS.anim().delay(delay))
    };
    let mut out = Vec::new();

    // The lights: a warm pool on the floor, paper-bright partition tops and a wash of light
    // along the top of the walls.
    let glow = Pen::default()
        .fill(iso.poly(&flat(0.6, 0.6, 9.6, 9.6, 0.0)), paper().alpha(0.6))
        .fill(
            ellipse(iso.p([5.6, 5.6, 0.0]), u * 3.4, u * 1.7),
            paper().alpha(0.85),
        );
    out.push(sprite(&["floor"], lights(glow.el("office-lit-floor"), 0.2)));
    let bright = |at, size| Solid {
        tone: tone(paper()),
        ..solid("", at, size, paper())
    };
    let caps = Pen::default()
        .fill(
            iso.poly(&on_y(0.35, 3.75, 10.0, 4.2, 0.35)),
            paper().alpha(0.55),
        )
        .fill(
            iso.poly(&on_x(0.35, 3.75, 10.0, 4.2, 0.35)),
            paper().alpha(0.45),
        )
        .solid(iso, &bright([0.0, 0.0, 4.2], [10.0, 0.35, 0.16]))
        .solid(iso, &bright([0.0, 0.35, 4.2], [0.35, 9.65, 0.16]));
    out.push(sprite(
        &["cap-a", "cap-b"],
        lights(caps.el("office-lit-caps"), 0.35),
    ));

    // The trays' names, on the counter's front.
    for (key, name, y) in [
        ("office-label-inbox", "INBOX", 3.85),
        ("office-label-drafts", "DRAFTS", 6.55),
    ] {
        let name = text(name)
            .font(inter(u * 0.34, 800.).lh(u * 0.42))
            .color(ink());
        out.push(sprite(
            &[],
            label_at(key, iso.p([3.1, y, 1.35]), [u * 2.4, u * 0.6], name),
        ));
    }

    // 1. Letters drop down the chute into the Inbox tray. The chute paints over them, so they
    // fall out of its mouth.
    for (i, [jx, jy]) in [[0.0, 0.0], [0.05, -0.05], [-0.04, 0.04]]
        .into_iter()
        .enumerate()
    {
        let (x0, y0, z) = (0.97 + jx, 3.57 + jy, 2.52 + i as f32 * 0.07);
        let mut card = letter(iso, [x0, y0, x0 + 0.58, y0 + 0.56], z, paper(), ink());
        if i == 2 {
            card = card.fill(circle(iso.p([x0 + 0.46, y0 + 0.44, z]), u * 0.07), red());
        }
        out.push(sprite(
            &["inbox-tray"],
            arrive(
                card.el(format!("office-inbox-letter-{i}")),
                ticks.on(INBOX),
                iso.d([0.0, 0.0, 1.4]),
                LAND,
                i as f32 * 0.25,
            ),
        ));
    }

    // 2. Letters fly from the Inbox tray into a few pigeonholes. Nothing stands in front of
    // the pigeonholes, so the letters paint over everything and fly over the room.
    let tray = iso.p([1.25, 3.85, 2.6]);
    let holes = cubbies();
    for (n, hole) in [0, 2, 4, 5, 7].into_iter().enumerate() {
        let [x, z] = holes[hole];
        let y = HOLES_FRONT + 0.01;
        let front = iso.poly(&on_y(x + 0.16, z + 0.06, x + 0.8, z + 0.46, y));
        let flap = iso.poly(&[
            [x + 0.16, y, z + 0.46],
            [x + 0.48, y, z + 0.26],
            [x + 0.8, y, z + 0.46],
        ]);
        let sorted = Pen::default()
            .fill(front.clone(), paper())
            .ring(front, 1.0, ink())
            .stroke(flap, 1.0, ink());
        let at = iso.p([x + 0.48, y, z + 0.26]);
        out.push(sprite(
            &[],
            arrive(
                sorted.el(format!("office-sorted-{n}")),
                ticks.on(SORT),
                [tray[0] - at[0], tray[1] - at[1]],
                GLIDE,
                n as f32 * 0.15,
            ),
        ));
    }

    // 3. The junk letter slides off the counter into the bin, between its back and front walls.
    let z = 2.205;
    let junk = letter(
        iso,
        [1.95, 4.7, 2.75, 5.15],
        z,
        red().mix(paper(), 0.55),
        red(),
    );
    let ([bx, by], scale) = if ticks.on(JUNK) {
        // Lying just under the bin's rim.
        (iso.d([4.0 - 2.35, 8.3 - 4.925, 1.0 - z]), 0.6)
    } else {
        ([0.0; 2], 1.0)
    };
    out.push(sprite(
        &["bin-back-x", "bin-back-y"],
        junk.el("office-junk")
            .offset(bx, by)
            .offset_motion(GLIDE.delay(0.1))
            .scale(scale)
            .scale_motion(GLIDE.delay(0.1)),
    ));

    // 4. An envelope lands in the Drafts tray and is stamped DRAFT.
    let (x0, y0, x1, y1, z) = (0.8, 6.2, 1.7, 6.9, 2.52);
    let drafted = ticks.on(DRAFT);
    let envelope = letter(iso, [x0, y0, x1, y1], z, paper(), ink());
    out.push(sprite(
        &["drafts-tray"],
        arrive(
            envelope.el("office-envelope"),
            drafted,
            [0.0, -u * 0.9],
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
    let middle = iso.p([(x0 + x1) / 2.0, (y0 + y1) / 2.0, z]);
    out.push(sprite(
        &["drafts-tray"],
        appear(
            label_at("office-draft-stamp", middle, [u * 2.2, u * 0.8], stamp),
            drafted,
            0.45,
        )
        .rotate(-0.22)
        .scale(if drafted { 1.0 } else { 1.8 })
        .scale_motion(Spring::new(0.35, 0.3).delay(0.45)),
    ));
    out
}

/// The mailroom `width` points wide: the boxes back to front in a few canvases, with the parts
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
                debug_assert!(at.is_some(), "no box {id} in the mailroom");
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
    let room = el()
        .key("office-room")
        .role("img")
        .label(if ticks.all() {
            "The mailroom, all lit up"
        } else {
            "The mailroom"
        })
        .size(w, h)
        .children(children);
    if reduced {
        // Reduced motion: every part lands at its end state at once.
        room.instant_changes()
    } else {
        room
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
            text("Mailroom done")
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
            text("Floor 1 · Mailroom — Roostr brings your email in, sorts it, bins the junk and drafts replies for you to send.")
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
        // Every box the room's parts rest on exists, the walls go first, and the letters land
        // in the trays before the chute paints over them.
        let solids = scene();
        let order = ids(&solids);
        assert_eq!(order[..3], ["floor", "wall-a", "wall-b"]);
        let at = |id: &str| order.iter().position(|o| *o == id).expect(id);
        assert!(at("inbox-tray") < at("chute") && at("counter") < at("inbox-tray"));
        for sprite in props(iso, Ticks::default()) {
            for id in sprite.after {
                assert!(order.contains(id), "{id}");
            }
        }
    }

    #[test]
    fn the_pigeonholes_are_three_by_three_inside_the_unit() {
        let unit = scene()
            .into_iter()
            .find(|s| s.id == "pigeonholes")
            .expect("the pigeonholes");
        let [x1, y1, z1] = unit.max();
        assert_eq!(y1, HOLES_FRONT);
        let openings = cubbies();
        for (i, [x, z]) in openings.iter().enumerate() {
            assert!(*x > unit.at[0] && x + CUBBY[0] < x1, "cubby {i} across");
            assert!(*z > unit.at[2] && z + CUBBY[1] < z1, "cubby {i} up");
            for [ox, oz] in &openings[i + 1..] {
                let apart = x + CUBBY[0] <= *ox
                    || ox + CUBBY[0] <= *x
                    || z + CUBBY[1] <= *oz
                    || oz + CUBBY[1] <= *z;
                assert!(apart, "cubby {i} overlaps another");
            }
        }
    }
}
