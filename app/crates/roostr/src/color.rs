//! Choosing a color: a swatch that opens an area, a hue, a few ready colors and a field.

use std::rc::Rc;

use nsh_base::{ColorPickerEvent, ColorSpace, ColorChannel, color_area, color_picker, color_slider, input, theme};
use nsh_core::prelude::*;
use roostr_core::color::normalize_hex;

use crate::motion::button;
use crate::live::Typed;
use crate::props::{faint, plain, popped};
use crate::settings::{line, says};

/// Ready colors: the front page's own first.
const READY: [&str; 8] = ["#EDCF7F", "#EF4444", "#F97316", "#22C55E", "#14B8A6", "#3B82F6", "#8B5CF6", "#EC4899"];
const THUMB: &str = "size-4 rounded-full border-2 border-white shadow";

/// `#RGB` or `#RRGGBB` as a color.
pub(crate) fn of(hex: &str) -> Option<Hsla> {
    let hex = normalize_hex(hex)?;
    Some(rgb(u32::from_str_radix(&hex[1..], 16).ok()?).to_hsla())
}

/// A color as it is, `now`; a press opens what changes it. `none` is what it is called while
/// there is none and `usual` how it looks then (`""`: like nothing), and `save` gets `#RRGGBB`, or nothing to go back to that.
pub(crate) fn picker(now: Memo<String>, none: &'static str, usual: &'static str, save: impl Fn(String) + 'static) -> impl IntoElement {
    let shown = dynamic(move || {
        let hex = now.get();
        let round = view().size(px(16.0)).rounded(px(8.0)).border_1().border_color(|| theme().border);
        let round = match of(&hex).or_else(|| of(usual)) {
            Some(color) => round.bg(color),
            None => round,
        };
        let name = if hex.is_empty() { faint(none).into_element() } else { plain(hex).into_element() };
        Some(view().flex_row().items_center().gap(px(7.0)).child(round).child(name))
    });
    let save: Rc<dyn Fn(String)> = Rc::new(save);
    popped(signal(false), shown, move || choices(now, none, usual, save.clone()))
}

fn choices(now: Memo<String>, none: &'static str, usual: &'static str, save: Rc<dyn Fn(String)>) -> impl IntoElement {
    let wrong = signal(String::new());
    let typed = {
        let save = save.clone();
        Typed::new(now, move |raw| match normalize_hex(&raw) {
            Some(hex) => {
                wrong.try_set(String::new());
                save(hex);
                true
            }
            None => {
                wrong.try_set("Write a color like #EDCF7F.".to_owned());
                false
            }
        })
    };
    let (shown, left, done) = (typed.clone(), typed.clone(), typed.clone());
    let field = input()
        .value(move || shown.get().unwrap_or_else(|| now.get()))
        .on_change(move |t: &str| typed.set(t.to_owned()))
        .on_submit(move |_: &str| done.done())
        .on_blur(move || left.done())
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .placeholder("#RRGGBB")
        .label("Color")
        .w(px(110.0))
        .h(px(28.0))
        .px(px(8.0))
        .rounded(px(6.0))
        .bg(|| theme().muted)
        .text_size(px(13.0))
        .text_color(|| theme().popover_foreground);
    let ready: Vec<AnyElement> = READY
        .iter()
        .filter_map(|hex| {
            let save = save.clone();
            let round = button()
                .size(px(20.0))
                .rounded(px(10.0))
                .bg(of(hex)?)
                .border_2()
                .border_color(move || if now.with(|n| n == hex) { theme().foreground } else { theme().popover })
                .accessibility_label(*hex)
                .on_press(move || save((*hex).to_owned()));
            Some(round.into_element())
        })
        .collect();
    let (dragged, reset) = (save.clone(), save);
    view()
        .w(px(240.0))
        .p(px(8.0))
        .gap(px(10.0))
        .child(
            color_picker()
                .value(move || Some(now.with(|n| of(n)).or_else(|| of(usual)).unwrap_or(grey())))
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(_, hex) = e
                        && let Some(hex) = normalize_hex(hex)
                    {
                        dragged(hex);
                    }
                })
                .gap(px(8.0))
                .child(color_area().h(px(130.0)).panel_class("rounded-md").thumb_class(THUMB).fill_thumb(true).accessibility_label("Shade"))
                .child(
                    color_slider()
                        .color_space(ColorSpace::Hsb)
                        .channel(ColorChannel::Hue)
                        .h(px(20.0))
                        .justify_center()
                        .px(px(8.0))
                        .track_class("h-3 rounded-full")
                        .thumb_class(THUMB)
                        .fill_thumb(true)
                        .accessibility_label("Hue"),
                ),
        )
        .child(line().gap(px(6.0)).child(ready))
        .child(line().child(field).child(when(move || now.with(|n| !n.is_empty()), move || {
            let reset = reset.clone();
            button()
                .px(px(6.0))
                .on_press(move || reset(String::new()))
                .child(text(none).text_size(px(12.5)).text_color(|| theme().muted_foreground))
        })))
        .child(says(wrong, true))
}

/// What the area starts from while there is no color.
fn grey() -> Hsla {
    hsla(0.0, 0.0, 0.5, 1.0)
}

#[cfg(test)]
mod tests {
    #[test]
    fn every_ready_color_is_one() {
        assert!(super::READY.iter().all(|hex| super::of(hex).is_some()));
        assert!(super::of("red").is_none());
    }
}
