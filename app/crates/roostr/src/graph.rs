//! A space as a graph: its types on an outer ring, each a cluster of its objects, the
//! properties they use on an inner one. Drag moves it, scrolling or pinching zooms it, a press
//! pins what is under it, a second one opens an object.

use std::cell::Cell;
use std::collections::HashMap;
use std::f32::consts::TAU;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::{button, input};
use nsh_core::canvas::{CanvasTextAlign, CanvasTextBaseline, LineCap};
use nsh_core::prelude::*;
use roostr_core::lite_ui;
use roostr_core::nav::{Route, navigate};
use roostr_core::relations::{current_space_id, space_relations};
use roostr_map::live::{Hub, Local};
use roostr_map::model::{GraphType, build_schema_graph};
use roostr_map::says::{format_value, label_or_key, pct, prop_label};
use roostr_map::select::{Built, DOT_R, Derived, Layers, Sel, View as Camera, prop_radius};

use crate::live::{act, computed, peek, read};
use crate::settings::quiet;
use crate::shell::is_phone;

const LEVELS: [&str; 3] = ["Types", "Schema", "Objects"];
/// Object names show at most this many at once.
const NAMES: usize = 400;
const ZOOM_MS: f64 = 600.0;
const FRAME: Duration = Duration::from_millis(16);
/// How often this computer is asked what it is doing.
const POLL: Duration = Duration::from_secs(2);
/// One pulse's trip from an agent to what it works on.
const PULSE_MS: f64 = 1400.0;
const NIGHT: u32 = 0x0c0e13;
const INK: u32 = 0xe7e9ee;
const DIM: u32 = 0x7d8496;

/// The graph, compared by which build it is.
#[derive(Clone)]
struct Map(Rc<Built>);

impl PartialEq for Map {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

#[derive(Clone, Copy)]
pub(crate) struct Page {
    map: Signal<Option<Map>>,
    pub says: Signal<String>,
    pub at: Signal<Camera>,
    pub size: Signal<(f64, f64)>,
    hover: Signal<Option<Sel>>,
    pin: Signal<Option<Sel>>,
    /// Counts the zooms; a newer one stops the one running.
    turn: Signal<u64>,
    /// The person has moved it: it no longer fits itself to the window.
    pub touched: Signal<bool>,
}

fn ink(hex: u32, alpha: f32) -> Hsla {
    Hsla::from(rgb(hex)).opacity(alpha)
}

fn of_type(t: &GraphType, alpha: f64) -> Hsla {
    let [r, g, b] = t.color.map(|c| (c * 255.0).round() as u32);
    ink(r << 16 | g << 8 | b, alpha as f32)
}

impl Page {
    pub(crate) fn new() -> Self {
        Self {
            map: signal(None),
            says: signal("Loading graph…".to_owned()),
            at: signal(Camera { s: 0.3, x: 0.0, y: 0.0 }),
            size: signal((0.0, 0.0)),
            hover: signal(None),
            pin: signal(None),
            turn: signal(0),
            touched: signal(false),
        }
    }

    fn wide(self) -> bool {
        self.size.with(|s| s.0) > 900.0
    }

    /// Where the middle of the graph sits: left of centre beside the panel.
    fn middle(self) -> (f64, f64) {
        let (w, h) = self.size.get();
        (if self.wide() { (w - 300.0) / 2.0 } else { w / 2.0 }, h / 2.0)
    }

    fn fitted(self) -> Camera {
        let (w, h) = self.size.get();
        let span = f64::min(if self.wide() { w - 360.0 } else { w * 0.95 }, h);
        let extent = self.map.with(|m| m.as_ref().map_or(1750.0, |m| m.0.g.extent));
        let (x, y) = self.middle();
        Camera { s: f64::max(0.02, span / (2.0 * extent)), x, y }
    }

    fn selected(self) -> Option<Sel> {
        self.pin.get().or_else(|| self.hover.get())
    }

    /// Takes the view from what was moving it.
    fn take(self) {
        self.touched.set(true);
        self.turn.update(|t| *t += 1);
    }

    fn zoom_about(self, factor: f64, x: f64, y: f64) {
        self.take();
        self.at.update(|v| {
            let s = (v.s * factor).clamp(0.02, 7.0);
            let f = s / v.s;
            *v = Camera { s, x: x - (x - v.x) * f, y: y - (y - v.y) * f };
        });
    }

    /// Eases to scale `s` around the graph's point (x, y).
    fn fly(self, s: f64, x: f64, y: f64) {
        self.take();
        let turn = self.turn.get_untracked();
        let from = self.at.get_untracked();
        spawn(async move {
            let mut ms = 0.0;
            while ms < ZOOM_MS {
                timer(FRAME).await;
                if self.turn.get_untracked() != turn {
                    return;
                }
                ms += FRAME.as_millis() as f64;
                let k = (ms / ZOOM_MS).min(1.0);
                let e = if k < 0.5 { 4.0 * k * k * k } else { 1.0 - (-2.0 * k + 2.0).powi(3) / 2.0 };
                let (mx, my) = untracked(|| self.middle());
                let start = from.world(mx, my);
                let scale = (from.s.ln() + (s.ln() - from.s.ln()) * e).exp();
                let (wx, wy) = (start.0 + (x - start.0) * e, start.1 + (y - start.1) * e);
                self.at.set(Camera { s: scale, x: mx - wx * scale, y: my - wy * scale });
            }
        });
    }

    fn show(self, sel: Sel) {
        let Some(Map(b)) = self.map.get_untracked() else { return };
        match &sel {
            Sel::Obj(t, j) => {
                let o = b.object(*t, *j);
                self.fly(2.3, o.x, o.y);
            }
            Sel::Prop(key) => {
                if let Some(p) = b.prop_index(key).map(|i| &b.g.props[i]) {
                    self.fly(f64::max(0.8, self.at.get_untracked().s), p.x, p.y);
                }
            }
            Sel::Type(t) => self.fly(1.0, b.g.types[*t].x, b.g.types[*t].y),
        }
        self.pin.set(Some(sel));
    }

    fn level(self, l: usize) {
        let Some(Map(b)) = self.map.get_untracked() else { return };
        let fit = untracked(|| self.fitted());
        if l < 2 {
            return self.fly(if l == 0 { fit.s } else { f64::max(0.62, fit.s * 1.9) }, 0.0, 0.0);
        }
        let d = b.derive(untracked(|| self.selected()).as_ref());
        let biggest = b.g.types.iter().rev().max_by_key(|t| t.objects.len());
        if let Some(o) = d.sel_obj_ref(&b) {
            self.fly(2.3, o.x, o.y);
        } else if let Some(t) = d.sel_type.map(|t| &b.g.types[t]).or(biggest) {
            self.fly(2.3, t.x, t.y);
        }
    }

    /// What is under a point: a property, an object once dots are big enough to aim at, or a type.
    fn under(self, x: f64, y: f64) -> Option<Sel> {
        let Map(b) = self.map.get_untracked()?;
        let v = self.at.get_untracked();
        let (x, y) = v.world(x, y);
        let near = |ax: f64, ay: f64, r: f64| (ax - x).powi(2) + (ay - y).powi(2) <= r * r;
        if Layers::at(v.s).schema_labels >= 0.3
            && let Some(p) = b.g.props.iter().find(|p| near(p.x, p.y, prop_radius(p) + 8.0))
        {
            return Some(Sel::Prop(p.key.clone()));
        }
        let t = b.g.types.iter().find(|t| near(t.x, t.y, t.rad + 5.0))?;
        if v.s > 1.2 {
            let far = |o: &roostr_map::model::GraphObject| (o.x - x).powi(2) + (o.y - y).powi(2);
            let best = t.objects.iter().enumerate().min_by(|a, b| far(a.1).total_cmp(&far(b.1)));
            if let Some((j, o)) = best
                && near(o.x, o.y, DOT_R * 1.5)
            {
                return Some(Sel::Obj(t.index, j));
            }
        }
        Some(Sel::Type(t.index))
    }
}

pub(crate) fn graph(focus: Option<String>) -> impl IntoElement {
    let page = Page::new();
    load(page, focus);
    // Fits the window until the person takes over.
    effect(move || {
        if page.size.with(|s| s.0 > 0.0) && !page.touched.get() {
            let fitted = page.fitted();
            spawn(async move { page.at.set(fitted) });
        }
    });
    view()
        .flex_1()
        .overflow_hidden()
        .bg(rgb(NIGHT))
        .on_layout(move |b: &Bounds<Points>| page.size.set((f64::from(b.size.width.0), f64::from(b.size.height.0))))
        .child(stage(page))
        .child(when(move || page.says.with(|s| !s.is_empty()), move || {
            view().absolute().inset_0().items_center().justify_center().child(
                text(move || SharedString::from(page.says.get())).text_size(px(13.0)).text_color(rgb(DIM)),
            )
        }))
        .child(finder(page))
        .child(panel(page))
        .child(levels(page))
}

/// Builds the graph, again when another space opens or a light device has all of this one.
fn load(page: Page, focus: Option<String>) {
    let of = computed(|| {
        read(|s| {
            let space = current_space_id(s);
            let held = lite_ui::space_held(&space, s);
            (s.store.loaded && !space.is_empty()).then_some((space, held))
        })
    });
    let owner = Owner::current();
    effect(move || {
        let Some((space, _)) = of.get() else { return };
        let focus = focus.clone();
        let build = async move {
            page.says.set("Loading graph…".to_owned());
            let (rows, relations, types, counts, first) = peek(|s| {
                let relations: Vec<_> = space_relations(&s.store.relations, &space).into_iter().cloned().collect();
                let counts = match roostr_core::lite::status(s) {
                    Some(held) if !held.is_full(&space) => {
                        roostr_core::lite::lite(s).map(|l| l.type_counts(&space)).unwrap_or_default()
                    }
                    _ => HashMap::default(),
                };
                let first = s.store.channels.first().is_some_and(|c| c.id == space);
                (s.store.query_all(serde_json::json!({})), relations, s.store.types.clone(), counts, first)
            });
            let rows = match rows.await {
                Ok(rows) => rows,
                Err(why) => return page.says.set(format!("The graph can't be shown: {why}")),
            };
            let of = space.clone();
            let made = peek(|s| {
                s.rt.background(async move { build_schema_graph(rows, &of, first, &relations, &types, &counts) })
            });
            let built = Rc::new(Built::new(made.await));
            page.says.set(if built.g.types.is_empty() { "Nothing in this space yet.".to_owned() } else { String::new() });
            let at = focus.and_then(|id| built.obj_index.get(&id).copied());
            page.pin.set(None);
            page.hover.set(None);
            page.map.set(Some(Map(built)));
            if let Some((t, j)) = at {
                page.show(Sel::Obj(t, j));
            }
        };
        owner.run(|| spawn(build));
    });
}

fn stage(page: Page) -> impl IntoElement {
    let press = move |hit: Option<Sel>, again: bool| {
        if again
            && let (Some(Sel::Obj(t, j)), Some(Map(b))) = (&hit, page.map.get_untracked())
        {
            let id = b.object(*t, *j).id.clone();
            return act(|s| navigate(Route::Object(id), s));
        }
        page.pin.set(hit);
    };
    surface(page, move |x, y| page.under(x, y), page.hover, press).child(canvas(move || draw(page)).absolute().inset_0()).child(computer(page))
}

/// What a graph is moved and zoomed on. `under` says what is at a point: that goes in `hover`
/// under the pointer, and to `press`, with whether it is the second press on end.
pub(crate) fn surface<T: Clone + PartialEq + 'static>(
    page: Page,
    under: impl Fn(f64, f64) -> Option<T> + Copy + 'static,
    hover: Signal<Option<T>>,
    press: impl Fn(Option<T>, bool) + 'static,
) -> View {
    let from = Rc::new(Cell::new((0.0, 0.0)));
    let moved = Rc::new(Cell::new(false));
    let last = Rc::new(Cell::new(f64::MIN));
    let (began, carried) = (from.clone(), moved.clone());
    let fresh = moved.clone();
    view()
        .absolute()
        .inset_0()
        .claim_touches(TouchClaim::on_start())
        .on_responder_grant(move |_: &ResponderEvent| {
            let v = page.at.get_untracked();
            began.set((v.x, v.y));
            fresh.set(false);
        })
        .on_responder_move(move |e: &ResponderEvent| {
            let d = e.gesture.delta;
            if !carried.get() && d.x.0.hypot(d.y.0) < 4.0 {
                return;
            }
            carried.set(true);
            page.take();
            let (x, y) = from.get();
            page.at.update(|v| (v.x, v.y) = (x + f64::from(d.x.0), y + f64::from(d.y.0)));
        })
        .on_responder_release(move |e: &ResponderEvent| {
            if moved.get() {
                return;
            }
            let hit = under(f64::from(e.location.x.0), f64::from(e.location.y.0));
            press(hit, e.timestamp - last.replace(e.timestamp) < 400.0);
        })
        .on_mouse_move(move |e: &MouseEvent| {
            hover.set(under(f64::from(e.position.x.0), f64::from(e.position.y.0)));
        })
        .on_mouse_leave(move |_: &MouseEvent| hover.set(None))
        .on_wheel(move |e: &WheelEvent| {
            let dy = f64::from(e.delta.points(px(40.0)).y.0);
            let k = if e.modifiers.ctrl { 0.01 } else { 0.0016 };
            page.zoom_about((-dy * k).exp(), f64::from(e.position.x.0), f64::from(e.position.y.0));
        })
        .on_pinch(move |e: &PinchEvent| {
            page.zoom_about(1.0 + f64::from(e.delta.0), f64::from(e.position.x.0), f64::from(e.position.y.0));
        })
}

type P = Point<Points>;

fn at(x: f64, y: f64) -> P {
    point(px(x as f32), px(y as f32))
}

/// A curve from a point of the outer ring to the inner one, bent toward the middle.
fn bent(p: Painter, a: (f64, f64), b: (f64, f64), pull: f64) -> Painter {
    p.move_to(a.0 as f32, a.1 as f32).quadratic_curve_to(at((a.0 + b.0) * pull, (a.1 + b.1) * pull), at(b.0, b.1))
}

pub(crate) fn disc(p: Painter, x: f64, y: f64, r: f64) -> Painter {
    p.move_to((x + r) as f32, y as f32).arc(x as f32, y as f32, r as f32, 0.0, TAU)
}

/// Words along the radius at angle `a`, turned so they never read upside down.
fn along(p: Painter, a: f64, dist: f64, out: bool, words: &str, color: Hsla) -> Painter {
    let flip = a.cos() < -0.0001;
    let turn = if flip { a + std::f64::consts::PI } else { a };
    p.save()
        .translate((a.cos() * dist) as f32, (a.sin() * dist) as f32)
        .rotate(turn as f32)
        .text_align(if out == flip { CanvasTextAlign::Right } else { CanvasTextAlign::Left })
        .fill_color(color)
        .fill_text(words, 0.0, 0.0)
        .restore()
}

fn titled(icon: &str, name: &str) -> String {
    if icon.is_empty() { name.to_owned() } else { format!("{icon} {name}") }
}

fn draw(page: Page) -> Painter {
    let p = Painter::new();
    let Some(Map(b)) = page.map.get() else { return p };
    let (v, (w, h)) = (page.at.get(), page.size.get());
    let d = b.derive(page.selected().as_ref());
    let g = &b.g;
    let layers = Layers::at(v.s);
    let (left, top) = v.world(0.0, 0.0);
    let (right, bottom) = v.world(w, h);
    let seen = |x: f64, y: f64, r: f64| x + r >= left && x - r <= right && y + r >= top && y - r <= bottom;
    let mut p = p
        .translate(v.x as f32, v.y as f32)
        .scale(v.s as f32, v.s as f32)
        .text_baseline(CanvasTextBaseline::Middle);

    if layers.far > 0.01 {
        p = p.global_alpha(layers.far as f32);
        p = disc(p.fill_color(ink(0xffffff, 0.02)).begin_path(), 0.0, 0.0, g.rp).fill();
        p = p.stroke_color(ink(0xffffff, 0.18)).line_width(3.0).line_dash(&[px(4.0), px(14.0)]);
        p = disc(p.begin_path(), 0.0, 0.0, g.rp).stroke().line_dash(&[]);
        p = p.text_align(CanvasTextAlign::Center);
        p = p.fill_color(ink(INK, 1.0)).font("500 96px system-ui").fill_text(&g.props.len().to_string(), 0.0, -50.0);
        p = p.fill_color(ink(DIM, 1.0)).font("400 34px system-ui").fill_text("shared properties", 0.0, 48.0);
        p = p.line_cap(LineCap::Round);
        for t in &g.types {
            let on = d.type_on(&b, t.index);
            let (from, to) = (g.rp + 16.0, g.rt - t.rad - 8.0);
            p = p
                .stroke_color(of_type(t, if on { 0.45 } else { 0.08 }))
                .line_width((2.0 + t.usage.len() as f64 * 2.2) as f32)
                .begin_path()
                .move_to((t.a.cos() * from) as f32, (t.a.sin() * from) as f32)
                .line_to((t.a.cos() * to) as f32, (t.a.sin() * to) as f32)
                .stroke();
            let words = format!("{}  {}", titled(&t.icon, &t.name), t.objects.len() as u64 + t.shadow);
            p = p.font("500 60px system-ui");
            p = along(p, t.a, g.rt + t.rad + 40.0, true, &words, ink(INK, if on { 1.0 } else { 0.25 }));
        }
        p = p.line_cap(LineCap::Butt).global_alpha(1.0);
    }

    if layers.schema > 0.01 {
        p = p.global_alpha(layers.schema as f32);
        // One line for a type and a property it uses, as thick as the share of it that does.
        if d.sel_obj.is_none() {
            for t in &g.types {
                for (key, share) in &t.usage {
                    let Some(i) = b.prop_index(key) else { continue };
                    let on = d.sel_type == Some(t.index) || d.sel_prop == Some(i);
                    let alpha = if on { 0.6 } else if d.any { 0.03 } else { 0.16 };
                    let q = &g.props[i];
                    p = p.stroke_color(of_type(t, alpha)).line_width((0.8 + share * 3.0) as f32).begin_path();
                    p = bent(p, (t.x, t.y), (q.x, q.y), 0.225).stroke();
                }
            }
        }
        // A property that takes only some types points at them.
        p = p.line_dash(&[px(2.0), px(7.0)]).line_width(1.4);
        for (i, q) in g.props.iter().enumerate() {
            let alpha = if d.sel_prop == Some(i) { 0.55 } else if d.any { 0.03 } else { 0.1 };
            for &t in &q.targets {
                let t = &g.types[t];
                let to = (t.x - t.a.cos() * t.rad, t.y - t.a.sin() * t.rad);
                p = bent(p.stroke_color(ink(INK, alpha)).begin_path(), (q.x, q.y), to, 0.15).stroke();
            }
        }
        p = p.line_dash(&[]).global_alpha(1.0);
    }

    for t in &g.types {
        if !seen(t.x, t.y, t.rad) {
            continue;
        }
        let chosen = d.sel_type == Some(t.index);
        let k = if d.type_on(&b, t.index) { 1.0 } else { 0.18 };
        p = disc(p.fill_color(of_type(t, k * if chosen { 0.14 } else { 0.06 })).begin_path(), t.x, t.y, t.rad).fill();
        p = p.stroke_color(of_type(t, k * if chosen { 0.7 } else { 0.22 })).line_width(if chosen { 2.5 } else { 1.5 });
        p = disc(p.begin_path(), t.x, t.y, t.rad).stroke();
        let dots = t.objects.iter().filter(|o| seen(o.x, o.y, DOT_R));
        p = dots.fold(p.fill_color(of_type(t, k)).begin_path(), |p, o| disc(p, o.x, o.y, DOT_R)).fill();
        // What a light device has not loaded, faint after the rest.
        let rest = t.objects.len()..t.objects.len() + t.shadow_dots();
        p = rest
            .fold(p.fill_color(of_type(t, k * 0.22)).begin_path(), |p, j| {
                let r = roostr_map::model::DOT_SPACING * (j as f64 + 0.5).sqrt();
                let a = j as f64 * 2.39996;
                disc(p, t.x + r * a.cos(), t.y + r * a.sin(), DOT_R)
            })
            .fill();
    }

    if let (Some(o), Some(t)) = (d.sel_obj_ref(&b), d.sel_type) {
        p = chosen(p, &b, &d, &g.types[t], o);
    }

    if layers.schema_labels > 0.01 {
        p = p.global_alpha(layers.schema_labels as f32).font("400 17px ui-monospace");
        for (i, q) in g.props.iter().enumerate() {
            let (on, idle, r) = (d.prop_on(&b, i), d.prop_idle(&b, i), prop_radius(q));
            let color = ink(if on && !idle { INK } else { 0x3a3f4a }, 1.0);
            p = disc(p.fill_color(color).begin_path(), q.x, q.y, r).fill();
            let words = titled(&q.icon, &q.name);
            let color = ink(if on && !idle { 0xdfe2ea } else { 0x5a606d }, 1.0);
            p = along(p, q.a, g.rp - r - 14.0, false, &words, color);
        }
        p = p.font("500 22px system-ui");
        for t in &g.types {
            let words = format!("{}  {}", titled(&t.icon, &t.name), t.objects.len() as u64 + t.shadow);
            let color = ink(INK, if d.type_on(&b, t.index) { 1.0 } else { 0.3 });
            p = along(p, t.a, g.rt + t.rad + 18.0, true, &words, color);
        }
        p = p.global_alpha(1.0);
    }

    if layers.obj > 0.01 {
        p = p.global_alpha(layers.obj as f32).font("400 4.2px system-ui").text_align(CanvasTextAlign::Left);
        p = p.fill_color(ink(0xc6cbd6, 1.0));
        let named = g.types.iter().flat_map(|t| &t.objects).filter(|o| o.x + 80.0 >= left && seen(o.x, o.y, 80.0));
        for o in named.take(NAMES) {
            p = p.fill_text(&short(&o.name), (o.x + 6.5) as f32, o.y as f32);
        }
    }
    p
}

/// A name cut to the room beside its dot; the panel has all of it.
pub(crate) fn short(name: &str) -> String {
    const ROOM: usize = 18;
    if name.chars().count() <= ROOM {
        return name.to_owned();
    }
    let cut: String = name.chars().take(ROOM).collect();
    format!("{}…", cut.trim_end())
}

/// The chosen object: its properties, what it points at, and (dashed) what points at it.
fn chosen(mut p: Painter, b: &Built, d: &Derived, t: &GraphType, o: &roostr_map::model::GraphObject) -> Painter {
    p = p.stroke_color(of_type(t, 0.6)).line_width(1.4).begin_path();
    for q in o.held.iter().filter_map(|key| b.prop_index(key)).map(|i| &b.g.props[i]) {
        p = bent(p, (o.x, o.y), (q.x, q.y), 0.225);
    }
    p = p.stroke().line_width(1.6);
    for (ends, dashed) in [(&d.out, false), (&d.inc, true)] {
        p = if dashed { p.line_dash(&[px(5.0), px(4.0)]) } else { p };
        for &(at, j) in ends {
            let end = b.object(at, j);
            let color = if dashed { &b.g.types[at] } else { t };
            p = bent(p.stroke_color(of_type(color, 0.85)).begin_path(), (o.x, o.y), (end.x, end.y), 0.35).stroke();
        }
    }
    p = p.line_dash(&[]).stroke_color(ink(0xffffff, 1.0)).line_width(1.2);
    for &(at, j) in d.out.iter().chain(&d.inc) {
        let end = b.object(at, j);
        p = disc(p.fill_color(of_type(&b.g.types[at], 1.0)).begin_path(), end.x, end.y, 6.0).fill().stroke();
    }
    disc(p.fill_color(of_type(t, 1.0)).begin_path(), o.x, o.y, 6.5).fill().stroke()
}

/// This computer, live: lines to its agents, and a pulse from each one working to what it is on.
fn computer(page: Page) -> impl IntoElement {
    let local = signal(None::<Local>);
    let phase = signal(0.0_f64);
    spawn(async move {
        while let Some(harness) = peek(|s| s.harness.clone()) {
            let backend = peek(|s| s.store.backend());
            let asked = peek(|s| {
                s.rt.background(async move {
                    let id = harness.get_json("/machine").await.ok();
                    let turns = harness.get_json("/agent/status").await.ok();
                    let engine = match backend.engine_status() {
                        Some(status) => status.await.ok().and_then(|m| Local::engine_from(&m)),
                        None => None,
                    };
                    Local {
                        machine_id: id.and_then(|j| Some(j.get("id")?.as_str()?.to_owned())).unwrap_or_default(),
                        turns: turns.map(|j| Local::turns_from(&j)),
                        engine,
                    }
                })
            });
            local.set(Some(asked.await));
            timer(POLL).await;
        }
    });
    let hub = move |phase: f64| Hub::build(&page.map.get()?.0, local.get().as_ref()?, phase);
    let busy = computed(move || hub(0.0).is_some_and(|h| h.agents.iter().any(|a| a.1)));
    effect(move || {
        if busy.get() {
            spawn(async move {
                loop {
                    timer(FRAME).await;
                    phase.update(|p| *p = (*p + FRAME.as_millis() as f64 / PULSE_MS) % 1.0);
                }
            });
        }
    });
    let drawn = move || {
        let mut p = Painter::new();
        let Some(h) = hub(phase.get()) else { return p };
        let v = page.at.get();
        let green = |a: f32| ink(0x4ade80, a);
        let on = |(x, y): (f64, f64)| v.project(x, y);
        let (x, y) = on(h.at);
        let r = (DOT_R * v.s).max(5.0) + 6.0;
        for &(agent, works) in &h.agents {
            let (ax, ay) = on(agent);
            p = p.stroke_color(if works { green(0.75) } else { ink(0xffffff, 0.16) }).line_width(1.5).begin_path();
            p = p.move_to(x as f32, y as f32).line_to(ax as f32, ay as f32).stroke();
            if works {
                p = disc(p.stroke_color(green(1.0)).line_width(2.0).begin_path(), ax, ay, r - 2.0).stroke();
            }
        }
        for &(from, to) in &h.pulses {
            let ((ax, ay), (bx, by)) = (on(from), on(to));
            p = p.stroke_color(green(0.35)).line_width(1.5).begin_path();
            p = p.move_to(ax as f32, ay as f32).line_to(bx as f32, by as f32).stroke();
            p = disc(p.fill_color(green(1.0)).begin_path(), ax + (bx - ax) * h.phase, ay + (by - ay) * h.phase, 4.0).fill();
        }
        let color = if h.answering { green(1.0) } else { ink(0x8a90a0, 1.0) };
        disc(p.stroke_color(color).line_width(2.5).begin_path(), x, y, r).stroke()
    };
    let card = move || {
        let h = hub(0.0)?;
        let (x, y) = page.at.with(|v| v.project(h.at.0, h.at.1));
        let words = |line: String, color: u32| text(line).text_size(px(12.0)).line_height(px(17.0)).text_color(rgb(color));
        let [engine, harness] = h.lines;
        Some(
            view()
                .absolute()
                .left(px(x as f32 + 24.0))
                .top(px(y as f32 - 34.0))
                .px(px(10.0))
                .py(px(8.0))
                .rounded(px(8.0))
                .bg(ink(NIGHT, 0.88))
                .child(words(h.name, 0xffffff))
                .child(words(engine, 0xc6cbd6))
                .child(words(harness, if h.answering { 0x4ade80 } else { 0x8a90a0 })),
        )
    };
    // Its presses are the graph's.
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .child(canvas(drawn).absolute().inset_0())
        .child(dynamic(card))
}

fn glass() -> View {
    view().absolute().bg(ink(0x14171f, 0.92)).border_1().border_color(ink(0xffffff, 0.08)).rounded(px(12.0))
}

fn small(line: impl IntoReactive<SharedString>, color: u32) -> Text {
    text(line).text_size(px(12.5)).text_color(rgb(color))
}

#[derive(Clone, PartialEq)]
struct Found {
    name: String,
    sub: String,
    sel: Sel,
}

/// Objects and properties by name.
fn finder(page: Page) -> impl IntoElement {
    let query = signal(String::new());
    let found = computed(move || {
        let q = query.with(|q| q.trim().to_lowercase());
        let Some(Map(b)) = page.map.get().filter(|_| !q.is_empty()) else { return Vec::new() };
        let has = |name: &str| name.to_lowercase().contains(&q);
        let props = b.g.props.iter().filter(|p| has(&p.name)).map(|p| Found {
            name: titled(&p.icon, &p.name),
            sub: "Property".to_owned(),
            sel: Sel::Prop(p.key.clone()),
        });
        let objects = b.g.types.iter().flat_map(|t| {
            t.objects.iter().enumerate().filter(|(_, o)| has(&o.name)).map(|(j, o)| Found {
                name: o.name.clone(),
                sub: t.name.clone(),
                sel: Sel::Obj(t.index, j),
            })
        });
        let mut found: Vec<Found> = props.chain(objects).collect();
        found.sort_by_key(|f| {
            !f.name.to_lowercase().trim_start_matches(|c: char| !c.is_alphabetic()).starts_with(&q)
        });
        found.truncate(12);
        found
    });
    let go = move |f: Found| {
        query.set(String::new());
        page.show(f.sel);
    };
    glass()
        .top(px(14.0))
        .left(px(14.0))
        .w(px(250.0))
        .p(px(5.0))
        .child(
            input()
                .value(move || query.get())
                .on_change(move |t: &str| query.set(t.to_owned()))
                .on_submit(move |_: &str| {
                    if let Some(f) = found.with_untracked(|f| f.first().cloned()) {
                        go(f);
                    }
                })
                .label("Find in the graph")
                .placeholder("Find an object or property")
                .h(px(26.0))
                .px(px(7.0))
                .text_size(px(13.0))
                .text_color(rgb(INK)),
        )
        .child(each(found, |f| f.sel.clone(), move |f, _| {
            button()
                .flex_row()
                .gap(px(8.0))
                .px(px(7.0))
                .py(px(5.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(rgb(0x262b36)))
                .on_press(move || go(f.get_untracked()))
                .child(small(move || SharedString::from(f.with(|f| f.name.clone())), 0xd6dae3).number_of_lines(1).flex_1())
                .child(small(move || SharedString::from(f.with(|f| f.sub.clone())), DIM))
        }))
}

fn levels(page: Page) -> impl IntoElement {
    let now = computed(move || {
        let s = page.at.with(|v| v.s);
        if s < 0.44 { 0 } else if s < 1.65 { 1 } else { 2 }
    });
    let names = LEVELS.iter().enumerate().map(|(i, name)| {
        button()
            .px(px(12.0))
            .py(px(6.0))
            .rounded(px(8.0))
            .bg(move || if now.get() == i { ink(0xffffff, 0.12) } else { ink(0xffffff, 0.0) })
            .on_press(move || page.level(i))
            .child(small(*name, INK))
            .into_element()
    });
    view().absolute().bottom(px(16.0)).left(px(0.0)).right(px(0.0)).items_center().pointer_events(PointerEvents::BoxNone).child(
        glass().relative().flex_row().items_center().p(px(4.0)).child(names.collect::<Vec<_>>()).child(
            small(move || SharedString::from(format!("{}%", (page.at.with(|v| v.s) * 100.0).round())), DIM)
                .w(px(48.0))
                .text_center(),
        ),
    )
}

/// What is selected, else the space's totals.
fn panel(page: Page) -> impl IntoElement {
    let body = dynamic(move || {
        let Map(b) = page.map.get()?;
        let d = b.derive(page.selected().as_ref());
        Some(read(|s| about(s, &b, &d)))
    });
    let inside = scroll().max_h(move || px((page.size.with(|s| s.1) * if page.wide() { 0.8 } else { 0.34 }) as f32));
    let glass = glass();
    let glass = if is_phone() {
        glass.left(px(14.0)).right(px(14.0)).top(px(62.0))
    } else {
        glass.right(px(14.0)).top(px(14.0)).w(px(290.0))
    };
    glass.child(inside.child(view().p(px(16.0)).gap(px(10.0)).child(body)))
}

fn heading(line: String) -> impl IntoElement {
    text(line).text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD).text_color(rgb(INK))
}

fn share(name: String, u: f64, color: Hsla) -> AnyElement {
    view()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .child(small(name, 0xd6dae3).number_of_lines(1).w(px(110.0)))
        .child(
            view().flex_1().h(px(4.0)).rounded(px(2.0)).bg(ink(0xffffff, 0.08)).child(
                view().h_full().rounded(px(2.0)).bg(color).w(relative(u as f32)),
            ),
        )
        .child(small(pct(u), DIM).w(px(36.0)).text_right())
        .into_element()
}

fn about(s: &roostr_core::State, b: &Built, d: &Derived) -> AnyElement {
    let g = &b.g;
    let space = current_space_id(s);
    let relations: HashMap<&str, _> =
        space_relations(&s.store.relations, &space).into_iter().map(|r| (r.key.as_str(), r)).collect();
    let every = g.props.len() + g.idle.len();
    let body = view().gap(px(8.0));
    let missing = |n: u64| {
        (n > 0).then(|| {
            let space = space.clone();
            view()
                .gap(px(6.0))
                .child(small(lite_ui::shadow_label(n), DIM))
                .child(quiet(lite_ui::LOAD_SPACE, move || act(|s| lite_ui::load_space(&space, s))))
        })
    };
    if let (Some(t), Some(o)) = (d.sel_type.map(|t| &g.types[t]), d.sel_obj_ref(b)) {
        let names: HashMap<&str, &str> = s.store.summaries.iter().map(|o| (o.id.as_str(), o.name.as_str())).collect();
        let field = |key: String, value: String| {
            view()
                .flex_row()
                .gap(px(8.0))
                .child(small(key, DIM).w(px(92.0)).number_of_lines(1))
                .child(small(value, 0xdde1e9).flex_1().number_of_lines(6))
                .into_element()
        };
        let mut rows: Vec<AnyElement> = o
            .held
            .iter()
            .map(|key| {
                let rel = relations.get(key.as_str()).copied();
                let value = o.fields.get(key).map(|v| format_value(rel, v, &names)).unwrap_or_default();
                // Keys and cookies stay on their own page.
                let value = if roostr_props::rows::is_secret_field(key) { "••••".to_owned() } else { value };
                field(label_or_key(rel, key), value)
            })
            .collect();
        for (label, ends) in [("Links to", &d.out), ("Linked from", &d.inc)] {
            if !ends.is_empty() {
                let ends: Vec<&str> = ends.iter().map(|&(t, j)| b.object(t, j).name.as_str()).collect();
                rows.push(field(label.to_owned(), ends.join(", ")));
            }
        }
        let id = o.id.clone();
        return body
            .child(small(titled(&t.icon, &t.name), DIM))
            .child(heading(o.name.clone()))
            .child(rows)
            .child(quiet("Open", move || act(|s| navigate(Route::Object(id.clone()), s))))
            .into_element();
    }
    let named = |key: &str| label_or_key(relations.get(key).copied(), key);
    if let Some(t) = d.sel_type.map(|t| &g.types[t]) {
        let mut usage = t.usage.clone();
        usage.sort_by(|a, b| b.1.total_cmp(&a.1));
        let unused = g.props.iter().filter(|p| !t.uses(&p.key)).map(|p| named(&p.key)).chain(g.idle.iter().map(prop_label));
        let unused: Vec<String> = unused.collect();
        return body
            .child(heading(titled(&t.icon, &t.name)))
            .child(small(format!("{} objects · {} of {every} properties in use", t.objects.len(), usage.len()), DIM))
            .child(missing(t.shadow))
            .child(usage.iter().map(|(key, u)| share(named(key), *u, of_type(t, 1.0))).collect::<Vec<_>>())
            .child(small("Not used", DIM).pt(px(4.0)))
            .child(small(unused.join(", "), 0x6f7686))
            .into_element();
    }
    if let Some(p) = d.sel_prop.map(|i| &g.props[i]) {
        let weight = |t: usize| g.types[t].usage_of(&p.key).unwrap_or(0.0) * g.types[t].objects.len() as f64;
        let mut users = p.users.clone();
        users.sort_by(|a, b| weight(*b).total_cmp(&weight(*a)));
        let users = users.iter().map(|&t| {
            let t = &g.types[t];
            share(titled(&t.icon, &t.name), t.usage_of(&p.key).unwrap_or(0.0), of_type(t, 1.0))
        });
        return body
            .child(heading(titled(&p.icon, &p.name)))
            .child(small(format!("{} · used by {} of {} types", p.format, p.users.len(), g.types.len()), DIM))
            .child(users.collect::<Vec<_>>())
            .into_element();
    }
    body.child(heading(format!("{} objects", g.object_count)))
        .child(small(format!("{} types, {} properties in use", g.types.len(), g.props.len()), DIM))
        .child(missing(g.shadow_count))
        .child(small("Press something to pin it, twice on an object to open it. Scroll or pinch to zoom.", DIM))
        .into_element()
}
