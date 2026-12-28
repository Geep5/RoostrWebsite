//! A view's records as a graph: each a dot, the links between them lines. Drag moves it,
//! scrolling or pinching zooms it, a press opens what is under it (a finger's second).

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::SvgPaint;
use nsh_core::canvas::{CanvasTextAlign, CanvasTextBaseline};
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, ContextMenuEvent};
use roostr_core::api;
use roostr_core::objects::is_image_icon;
use roostr_map::net::Net;
use roostr_map::select::View as Camera;
use roostr_views::query::{DataViewKind, row_icon, row_name};
use serde_json::json;

use crate::cards::Cards;
use crate::graph::{Page, disc, short, surface};
use crate::live::{computed, peek};
use crate::shell::touch;
use crate::table::open;

/// At most this many records are stops of the keyboard and known to a screen reader.
const STOPS: usize = 200;
/// Names show from this scale on.
const NAMED: f64 = 0.55;

#[derive(Clone)]
struct Held(Rc<Net>);

impl PartialEq for Held {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

pub(crate) fn net(id: Rc<str>, kind: DataViewKind, with: Cards) -> impl IntoElement {
    let Cards { shown, menu, view: shape, .. } = with;
    let page = Page::new();
    let held = signal(Held(Rc::default()));
    let hover = signal(None::<usize>);
    load(with, page, held);
    // Fits the window until the person moves it.
    effect(move || {
        let (w, h) = page.size.get();
        let (extent, some) = held.with(|n| (n.0.extent(), !n.0.nodes.is_empty()));
        if w > 0.0 && some && !page.touched.get() {
            let s = (w.min(h) / (2.0 * extent + 60.0)).min(1.4);
            spawn(async move { page.at.set(Camera { s, x: w / 2.0, y: h / 2.0 }) });
        }
    });
    let under = move |x: f64, y: f64| {
        let v = page.at.get_untracked();
        let (x, y) = v.world(x, y);
        held.with_untracked(|n| {
            // As far around a small dot as a finger needs.
            let room = if touch() { 18.0 / v.s } else { 3.0 / v.s };
            let far = |i: usize| (n.0.nodes[i].x - x).hypot(n.0.nodes[i].y - y);
            let near = (0..n.0.nodes.len()).filter(|i| far(*i) <= n.0.nodes[*i].r + room);
            near.min_by(|a, b| far(*a).total_cmp(&far(*b)))
        })
    };
    let of = move |i: usize| held.with_untracked(|n| n.0.nodes.get(i).map(|n| n.id.clone()));
    let press = move |hit: Option<usize>, _: bool| {
        // A finger rests over nothing: its first press says what a record is called.
        if touch() && hover.get_untracked() != hit {
            return hover.set(hit);
        }
        if let Some(id) = hit.and_then(of) {
            open(id);
        }
    };
    let icons = computed(move || !shape.with(|v| v.hide_icon));
    let empty = computed(move || shown.with(|h| h.0.asked && h.0.loaded.rows.is_empty()));
    view()
        .flex_1()
        .min_h(px(0.0))
        .overflow_hidden()
        .on_layout(move |b: &Bounds<Points>| page.size.set((f64::from(b.size.width.0), f64::from(b.size.height.0))))
        .child(
            surface(page, under, hover, press)
                .label("Records and their links")
                .on_context_menu(move |e: &ContextMenuEvent| {
                    if let Some(id) = under(f64::from(e.position.x.0), f64::from(e.position.y.0)).and_then(of) {
                        menu.open(&id, e.page_position);
                    }
                })
                .child(drawn(page, held, hover, icons))
                .child(stops(page, held, hover)),
        )
        .child(when(move || page.says.with(|s| !s.is_empty()) && !empty.get(), move || {
            view().absolute().inset_0().items_center().justify_center().pointer_events(PointerEvents::None).child(
                text(move || SharedString::from(page.says.get())).text_size(px(13.0)).text_color(|| theme().muted_foreground),
            )
        }))
        .child(menu.shown(id, kind == DataViewKind::Collection))
}

/// Spreads the view's records out, again when they change; those that stay keep their places.
fn load(with: Cards, page: Page, held: Signal<Held>) {
    // The rows at hand have only the properties shown: links can be in any.
    let rows = computed(move || with.shown.with(|h| h.0.loaded.rows.iter().map(|r| (r.id.clone(), r.updated_at)).collect::<Vec<_>>()));
    let turn = signal(0u32);
    let owner = Owner::current();
    effect(move || {
        let ids: Vec<String> = rows.with(|r| r.iter().map(|r| r.0.clone()).collect());
        let now = turn.with_untracked(|t| t + 1);
        let build = async move {
            turn.set(now);
            if ids.is_empty() {
                held.set(Held(Rc::default()));
                return;
            }
            let filter = json!([{ "key": "id", "condition": "in", "value": ids }]);
            let rows = peek(|s| api::query_all(json!({ "filters": filter }), s)).await;
            if turn.get_untracked() != now {
                return;
            }
            let rows = match rows {
                Ok(rows) => rows,
                Err(why) => return page.says.set(format!("The graph can't be shown: {why}")),
            };
            let relations = with.shown.with_untracked(|h| h.0.relations.clone());
            let icons = peek(|s| rows.iter().map(|r| row_icon(s, r)).collect::<Vec<_>>());
            let before = held.with_untracked(|n| (*n.0).clone());
            let made = peek(|s| {
                s.rt.background(async move {
                    let icons: std::collections::HashMap<&str, String> = rows.iter().map(|r| r.id.as_str()).zip(icons).collect();
                    Net::new(&rows, &relations, |r| (row_name(r), icons[r.id.as_str()].clone()), &before)
                })
            });
            let made = made.await;
            if turn.get_untracked() == now {
                page.says.set(String::new());
                held.set(Held(Rc::new(made)));
            }
        };
        owner.run(|| spawn(build));
    });
}

/// The records where the keyboard can reach them, over the ones drawn.
fn stops(page: Page, held: Signal<Held>, hover: Signal<Option<usize>>) -> impl IntoElement {
    let few = computed(move || held.with(|n| (0..n.0.nodes.len().min(STOPS)).map(|i| (i, n.0.nodes[i].id.clone())).collect::<Vec<_>>()));
    view().absolute().inset_0().pointer_events(PointerEvents::None).child(each(move || few.get(), Clone::clone, move |stop, _| {
        let (i, id) = stop.get_untracked();
        let name = held.with_untracked(|n| n.0.nodes.get(i).map(|n| n.name.clone()).unwrap_or_default());
        let place = computed(move || {
            let (x, y, r) = held.with(|n| n.0.nodes.get(i).map_or((0.0, 0.0, 0.0), |n| (n.x, n.y, n.r)));
            let v = page.at.get();
            let (x, y) = v.project(x, y);
            (x as f32, y as f32, (r * v.s) as f32 + 3.0)
        });
        view()
            .absolute()
            .left(move || px(place.get().0 - place.get().2))
            .top(move || px(place.get().1 - place.get().2))
            .size(move || px(place.get().2 * 2.0))
            .rounded(px(99.0))
            .role(AccessibilityRole::Button)
            .label(name)
            .on_focus(move || hover.set(Some(i)))
            .on_blur(move || hover.set(None))
            .cursor_pointer()
            .on_press(move || open(id.clone()))
    }))
}

/// The links, those of the record pointed at, the dots and the names: each a drawing of its own,
/// for the theme's colours are a drawing's one colour.
fn drawn(page: Page, held: Signal<Held>, hover: Signal<Option<usize>>, icons: Memo<bool>) -> impl IntoElement {
    let layer = |paint: Box<dyn Fn(Painter) -> Painter>, color: fn() -> AdaptiveColor| {
        let on = move || {
            let v = page.at.get();
            let p = Painter::new().stroke_style_from_view(SvgPaint::CurrentColor).fill_style_from_view(SvgPaint::CurrentColor);
            paint(p.translate(v.x as f32, v.y as f32).scale(v.s as f32, v.s as f32))
        };
        canvas(on).absolute().inset_0().text_color(color).into_element()
    };
    let links = move |mine: bool| {
        move |p: Painter| {
            let (net, on) = (held.get().0, hover.get());
            let of = |i: usize| on == Some(i);
            let faint = if on.is_some() && !mine { 0.4 } else { 1.0 };
            let p = p.global_alpha(faint).line_width(if mine { 1.8 } else { 1.0 }).begin_path();
            let shown = net.links.iter().filter(|(a, b)| (of(*a) || of(*b)) == mine);
            let line = |p: Painter, &(a, b): &(usize, usize)| {
                let (a, b) = (&net.nodes[a], &net.nodes[b]);
                p.move_to(a.x as f32, a.y as f32).line_to(b.x as f32, b.y as f32)
            };
            shown.fold(p, line).stroke()
        }
    };
    // Those pointed at and linked to it stand out.
    let near = |net: &Net, on: Option<usize>, i: usize| {
        on.is_none_or(|on| on == i || net.links.binary_search(&(on.min(i), on.max(i))).is_ok())
    };
    let seen = move |x: f64, y: f64| {
        let (v, (w, h)) = (page.at.get(), page.size.get());
        let ((left, top), (right, bottom)) = (v.world(-80.0, -40.0), v.world(w + 80.0, h + 40.0));
        x >= left && x <= right && y >= top && y <= bottom
    };
    let dots = move |mut p: Painter| {
        let (net, on) = (held.get().0, hover.get());
        for (i, n) in net.nodes.iter().enumerate().filter(|(_, n)| seen(n.x, n.y)) {
            let [r, g, b] = n.color;
            let ink = Hsla::from(Rgba { r, g, b, a: if near(&net, on, i) { 1.0 } else { 0.25 } });
            p = disc(p.fill_color(ink).begin_path(), n.x, n.y, n.r).fill();
        }
        p
    };
    let names = move |p: Painter| {
        let (net, on, s) = (held.get().0, hover.get(), page.at.get().s);
        let mut p = p.text_baseline(CanvasTextBaseline::Middle).text_align(CanvasTextAlign::Center);
        // As big on screen at any scale.
        let size = 12.0 / s;
        for (i, n) in net.nodes.iter().enumerate().filter(|(_, n)| seen(n.x, n.y)) {
            let close = near(&net, on, i);
            p = p.global_alpha(if close { 1.0 } else { 0.3 });
            if icons.get() && !n.icon.is_empty() && !is_image_icon(&n.icon) && n.r * s > 5.0 {
                p = p.font(&format!("400 {:.1}px system-ui", n.r)).fill_text(&n.icon, n.x as f32, n.y as f32);
            }
            if s >= NAMED || (on.is_some() && close) {
                p = p.font(&format!("400 {size:.1}px system-ui")).fill_text(&short(&n.name), n.x as f32, (n.y + n.r + size) as f32);
            }
        }
        p
    };
    view()
        .absolute()
        .inset_0()
        .pointer_events(PointerEvents::None)
        .child(layer(Box::new(links(false)), || theme().muted_foreground.opacity(0.5)))
        .child(layer(Box::new(links(true)), || theme().primary))
        .child(layer(Box::new(dots), || theme().foreground))
        .child(layer(Box::new(names), || theme().foreground))
}
