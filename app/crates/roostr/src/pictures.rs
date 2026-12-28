//! Pictures and players in a page.

use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;

use nsh_base::rich_editor::view::EditorSession;
use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::nav::{Route, navigate};
use roostr_doc::embed::{self, Poster, Processor, fetch_poster};
use roostr_files::view_failure_text;
use roostr_page::insert;

use crate::motion::button;
use crate::blocks::Meta;
use crate::editor::change;
use crate::files::{data_url, save};
use crate::live::{act, computed, peek, read};
use crate::settings::quiet;

/// A picture is at least this much of the page's width, in percent.
const LEAST: f32 = 10.0;
/// A picture without a chosen width is at most this much of the window's height.
const TALLEST: f32 = 0.7;

/// The bytes of a file a page shows, as far as they have come.
#[derive(Clone, PartialEq)]
enum Got {
    Coming,
    Here { url: SharedString, bytes: Arc<Vec<u8>> },
    Failed(String),
}

/// The files shown so far, so going back to a page shows them at once.
#[derive(Clone, Default)]
struct Known(HashMap<String, Signal<Got>>);

fn key_of(meta: &Meta) -> String {
    let get = |k: &str| meta.get(k).map(String::as_str).unwrap_or("");
    format!("{}|{}", get("fileId"), get("hash"))
}

/// The bytes of the file a block shows; the first to ask fetches them.
fn known(meta: &Meta) -> Signal<Got> {
    let key = key_of(meta);
    if let Some(got) = global::<Known>().with_untracked(|k| k.0.get(&key).copied()) {
        return got;
    }
    // It outlives what is on screen.
    let got = Owner::detached().run(|| signal(Got::Coming));
    global::<Known>().update(|k| {
        k.0.insert(key, got);
    });
    fetch(meta, got);
    got
}

fn fetch(meta: &Meta, got: Signal<Got>) {
    got.set(Got::Coming);
    let said = meta.get("mime").cloned().unwrap_or_default();
    let asked = peek(|s| roostr_files::file_block_blob(meta, s));
    let come = async move {
        got.set(match asked.await {
            Ok((bytes, mime)) => {
                let mime = if said.is_empty() { mime } else { said };
                Got::Here { url: data_url(&mime, &bytes), bytes: Arc::new(bytes) }
            }
            Err(why) => Got::Failed(view_failure_text(&why)),
        });
    };
    Owner::detached().run(|| spawn(come));
}

/// The name of the file a block shows: its File's, which may have changed, else the block's.
pub(crate) fn name_of(meta: &Meta) -> String {
    let id = meta.get("fileId").map(String::as_str).unwrap_or("");
    let named = read(|s| s.store.summary(id).map(|o| o.name.clone()).filter(|n| !n.is_empty()));
    named.or_else(|| meta.get("name").cloned().filter(|n| !n.is_empty())).unwrap_or_else(|| "File".into())
}

/// Puts the picture of a block on the clipboard.
pub(crate) fn copy_picture(meta: &Meta, trouble: Signal<String>) {
    with_bytes(meta, trouble, |url, _| set_clipboard_image(url.to_string()));
}

/// Saves the file of a block where the person says.
pub(crate) fn download(meta: &Meta, trouble: Signal<String>) {
    let name = untracked(|| name_of(meta));
    with_bytes(meta, trouble, move |_, bytes| save(bytes, name, trouble));
}

/// Runs `then` with the file's bytes, once they are here.
fn with_bytes(meta: &Meta, trouble: Signal<String>, then: impl FnOnce(SharedString, Arc<Vec<u8>>) + 'static) {
    let got = known(meta);
    if let Got::Here { url, bytes } = got.get_untracked() {
        return then(url, bytes);
    }
    let asked = peek(|s| roostr_files::file_block_blob(meta, s));
    let mime = meta.get("mime").cloned().unwrap_or_default();
    let come = async move {
        match asked.await {
            Ok((bytes, _)) => then(data_url(&mime, &bytes), Arc::new(bytes)),
            Err(why) => {
                trouble.try_set(view_failure_text(&why));
            }
        }
    };
    Owner::detached().run(|| spawn(come));
}

/// How wide and how tall a picture of `natural` size shows in `column`: `percent` of it when
/// chosen, else its own size as far as there is room.
fn shown_size(natural: (f32, f32), column: f32, percent: Option<f32>, window: f32) -> (f32, f32) {
    let (w, h) = (natural.0.max(1.0), natural.1.max(1.0));
    if let Some(percent) = percent {
        let wide = column * percent.clamp(LEAST, 100.0) / 100.0;
        return (wide, wide * h / w);
    }
    let wide = w.min(column).min(window * TALLEST * w / h);
    (wide, wide * h / w)
}

/// A picture in a page: its own shape, its corner to make it smaller or bigger, its name under
/// it.
pub(crate) fn picture(session: EditorSession, pos: Rc<dyn Fn() -> Option<usize>>, meta: Memo<Meta>) -> impl IntoElement {
    let column = signal(640.0_f32);
    let natural = signal(None::<(f32, f32)>);
    let dragged = signal(None::<f32>);
    let over = signal(false);
    let saved = computed(move || meta.with(|m| m.get("width")?.parse::<f32>().ok()).filter(|w| *w > 0.0));
    let size = computed(move || {
        let natural = natural.get().unwrap_or((column.get(), column.get() * 0.6));
        shown_size(natural, column.get(), dragged.get().or(saved.get()), window().height.0)
    });
    let which = computed(move || meta.with(key_of));
    let edit = pos;
    let resize = move |percent: f32| {
        let Some(at) = edit() else { return };
        change(&session, |tr| {
            let Some(mut content) = insert::content_of(tr.doc(), at) else { return false };
            let Some(meta) = content.custom.as_mut().map(|c| c.meta.get_or_insert_default()) else { return false };
            meta.insert("width".into(), format!("{percent}"));
            insert::set_content(tr, at, &content)
        });
    };
    let resize = Rc::new(resize);
    let shown = dynamic(move || {
        which.get();
        let got = untracked(|| meta.with(known));
        let resize = resize.clone();
        Some(dynamic(move || match got.get() {
            Got::Coming => note("Loading…").into_element(),
            Got::Failed(why) => view()
                .flex_row()
                .flex_wrap()
                .items_center()
                .gap(px(10.0))
                .child(text(why).text_size(px(13.0)).text_color(|| theme().destructive))
                .child(quiet("Retry", move || meta.with_untracked(|m| fetch(m, got))))
                .into_element(),
            Got::Here { url, .. } => {
                let resize = resize.clone();
                let corner = view()
                    .absolute()
                    .right(px(-5.0))
                    .bottom(px(-5.0))
                    .size(px(16.0))
                    .rounded(px(8.0))
                    .border_2()
                    .border_color(|| theme().background)
                    .bg(|| theme().primary)
                    .label("Resize picture")
                    .opacity(move || if over.get() || dragged.with(Option::is_some) || crate::shell::touch() { 1.0_f32 } else { 0.0 })
                    .claim_touches(TouchClaim::on_start())
                    .keep_touches(true)
                    .on_responder_move({
                        let start = Rc::new(std::cell::Cell::new(None));
                        move |e: &ResponderEvent| {
                            let wide = start.get().filter(|_| dragged.with_untracked(Option::is_some));
                            let wide = wide.unwrap_or_else(|| size.get_untracked().0);
                            start.set(Some(wide));
                            let percent = (wide + e.gesture.delta.x.0) / column.get_untracked().max(1.0) * 100.0;
                            dragged.set(Some(percent.round().clamp(LEAST, 100.0)));
                        }
                    })
                    .on_responder_release(move |_: &ResponderEvent| {
                        if let Some(percent) = dragged.get_untracked() {
                            resize(percent);
                            dragged.set(None);
                        }
                    })
                    .on_responder_terminate(move |_: &ResponderEvent| dragged.set(None));
                view()
                    .self_start()
                    .on_mouse_enter(move |_: &MouseEvent| over.set(true))
                    .on_mouse_leave(move |_: &MouseEvent| over.set(false))
                    .w(move || px(size.get().0))
                    .h(move || px(size.get().1))
                    .child(
                        image(url)
                            .object_fit(ResizeMode::Contain)
                            .size_full()
                            .rounded(px(8.0))
                            .label(untracked(|| meta.with(name_of)))
                            .on_load(move |size: &Size<DevicePixels>| {
                                natural.set(Some((size.width.0 as f32, size.height.0 as f32)));
                            }),
                    )
                    .child(corner)
                    .into_element()
            }
        }))
    });
    view()
        .my(px(4.0))
        .gap(px(4.0))
        .on_layout(move |b: &Bounds<Points>| column.set(b.size.width.0))
        .child(shown)
        .child(
            button()
                .self_start()
                .on_press(move || {
                    let id = meta.with_untracked(|m| m.get("fileId").cloned().unwrap_or_default());
                    act(|s| navigate(Route::Object(id), s));
                })
                .child(
                    text(move || SharedString::from(meta.with(name_of)))
                        .number_of_lines(1)
                        .text_size(px(12.0))
                        .text_color(|| theme().muted_foreground),
                ),
        )
}

fn note(line: &'static str) -> impl IntoElement {
    text(line).text_size(px(13.0)).text_color(|| theme().muted_foreground)
}

/// The stills and titles of players seen so far; none while one is asked for.
#[derive(Clone, Default)]
struct Posters(BTreeMap<String, Signal<Option<Poster>>>);

fn poster(processor: Processor, url: &str) -> Signal<Option<Poster>> {
    if let Some(poster) = global::<Posters>().with_untracked(|p| p.0.get(url).copied()) {
        return poster;
    }
    let poster = Owner::detached().run(|| signal(None));
    global::<Posters>().update(|p| {
        p.0.insert(url.to_owned(), poster);
    });
    let asked = url.to_owned();
    let asked = peek(|s| s.rt.background(async move { fetch_poster(processor, &asked).await }));
    Owner::detached().run(|| spawn(async move { poster.set(Some(asked.await)) }));
    poster
}

/// A video or a song: its still and its title. A press plays it where it lives.
pub(crate) fn player(processor: Processor, url: String) -> impl IntoElement {
    let poster = poster(processor, &url);
    // A video's still is known from its address, before its title comes.
    let first = (processor == Processor::Youtube).then(|| {
        let id = embed::youtube_path(&url);
        format!("https://i.ytimg.com/vi/{}/hqdefault.jpg", id.split('?').next().unwrap_or_default())
    });
    let still = computed(move || first.clone().or_else(|| poster.with(|p| p.as_ref()?.thumb.clone())));
    let of = url.clone();
    let title = move || {
        let title = poster.with(|p| p.as_ref().and_then(|p| p.title.clone()));
        SharedString::from(title.unwrap_or_else(|| of.clone()))
    };
    let label = title.clone();
    let song = processor == Processor::Spotify;
    let art = move |wide: f32, tall: f32| {
        view().w(px(wide)).h(px(tall)).bg(|| theme().muted).child(dynamic(move || {
            Some(image(still.get()?).object_fit(ResizeMode::Cover).size_full().into_element())
        }))
    };
    let sign = |size: f32| {
        view()
            .size(px(size))
            .rounded(px(size / 2.0))
            .items_center()
            .justify_center()
            .bg(|| AdaptiveColor::from(black().opacity(0.6)))
            .child(text("▶").text_size(px(size * 0.4)).text_color(|| AdaptiveColor::from(white())))
    };
    let words = |title: Text| {
        view()
            .flex_1()
            .min_w(px(0.0))
            .gap(px(2.0))
            .child(title.number_of_lines(2).text_size(px(13.5)).font_weight(FontWeight::MEDIUM))
            .child(text(processor.label()).text_size(px(12.0)).text_color(|| theme().muted_foreground))
    };
    let card = button()
        .self_start()
        .my(px(4.0))
        .max_w(px(400.0))
        .rounded(px(10.0))
        .overflow_hidden()
        .bg(|| theme().muted)
        .accessibility_label(move || Some(SharedString::from(format!("Play {}", label()))))
        .on_press(move || {
            let _ = open_url(url.clone());
        });
    match song {
        true => card
            .flex_row()
            .items_center()
            .gap(px(14.0))
            .pr(px(14.0))
            .w(px(400.0))
            .child(art(96.0, 96.0))
            .child(words(text(title)))
            .child(sign(32.0)),
        false => card
            .child(art(400.0, 225.0))
            .child(view().absolute().top(px(0.0)).w(px(400.0)).h(px(225.0)).items_center().justify_center().child(sign(54.0)))
            .child(view().flex_row().px(px(12.0)).py(px(9.0)).child(words(text(title)))),
    }
}

#[cfg(test)]
mod tests {
    use super::shown_size;

    #[test]
    fn a_picture_keeps_its_shape() {
        // Small: as it is. Wide: as wide as the page. Tall: no taller than most of the window.
        assert_eq!(shown_size((200.0, 100.0), 800.0, None, 1000.0), (200.0, 100.0));
        assert_eq!(shown_size((1600.0, 800.0), 800.0, None, 1000.0), (800.0, 400.0));
        assert_eq!(shown_size((1000.0, 2000.0), 800.0, None, 1000.0), (350.0, 700.0));
        // A chosen width is that much of the page, bigger than the picture or not.
        assert_eq!(shown_size((200.0, 100.0), 800.0, Some(50.0), 1000.0), (400.0, 200.0));
        assert_eq!(shown_size((200.0, 100.0), 800.0, Some(2.0), 1000.0), (80.0, 40.0));
    }
}
