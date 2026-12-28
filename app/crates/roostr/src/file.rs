//! A file's page: what it is, as much of it as can be shown, opening and saving it, and the
//! computers that keep a copy.

use std::sync::Arc;

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::create::{FileBytes, this_machine_id};
use roostr_core::nav::{Route, navigate};
use roostr_core::objects::object_icon;
use roostr_core::serving::{MachineRow, fetch_machines, machine_name};
use roostr_core::types::{Fields, field_str};
use roostr_files::preview::{Kind, TEXT_BYTES, drawable_image, kind_of, text_of};
use roostr_files::{human_size, view_failure_text};

use crate::motion::button;
use crate::files::{self, data_url};
use crate::head::head;
use crate::live::{act, computed, peek, read};
use crate::settings::{hint, line, quiet, says};
use crate::shell::icon;

/// What the object says of its file.
#[derive(Clone, Default, PartialEq)]
struct Facts {
    name: String,
    mime: String,
    hash: String,
    size: f64,
    /// Its bytes are on the account's file server, which every device reaches.
    stored: bool,
    error: String,
    /// The computers that keep a copy.
    on: Vec<String>,
}

impl Facts {
    fn of(fields: &Fields) -> Self {
        let on = fields.get("available_on").map(|v| v.items().iter().filter_map(|i| i.as_str().map(str::to_owned)).collect());
        let name = field_str(fields, "name");
        Self {
            name: if name.is_empty() { "file" } else { name }.to_owned(),
            mime: field_str(fields, "file_mime").to_owned(),
            hash: field_str(fields, "file_hash").to_lowercase(),
            size: fields.get("file_size").and_then(|v| v.as_number()).unwrap_or(0.0),
            stored: !field_str(fields, "blob_sha256").is_empty(),
            error: field_str(fields, "error").to_owned(),
            on: on.unwrap_or_default(),
        }
    }
}

/// How far the file has come.
#[derive(Clone, PartialEq)]
enum Got {
    Loading,
    /// There is nothing to load, and why.
    Nothing(&'static str),
    Failed(String),
    Here { bytes: Arc<Vec<u8>>, mime: String, picture: Option<SharedString>, words: Option<SharedString> },
}

pub(crate) fn page(id: String) -> impl IntoElement {
    let of = id.clone();
    let facts = computed(move || read(|s| s.store.object(&of).map(|o| Facts::of(&o.fields)).unwrap_or_default()));
    let got = signal(Got::Loading);
    let again = signal(0u32);
    load(id.clone(), facts, again, got);
    let machines = signal(Vec::<MachineRow>::new());
    let here = signal(String::new());
    spawn(async move {
        let (found, me) = peek(|s| (fetch_machines(s), this_machine_id(s)));
        machines.set(found.await.map(|(_, m)| m).unwrap_or_default());
        here.set(me.await);
    });
    // Whom a file this computer lacks is fetched from.
    let from = computed(move || {
        let on = facts.with(|f| f.on.clone());
        let me = here.get();
        if me.is_empty() || on.contains(&me) {
            return String::new();
        }
        machines.with(|m| on.iter().map(|id| machine_name(m, id)).collect::<Vec<_>>().join(" or "))
    });
    let trouble = signal(String::new());
    let broken = computed(move || got.with(|g| matches!(g, Got::Failed(_))) || facts.with(|f| !f.error.is_empty()));
    let titled = id.clone();
    let retry = move || {
        act(|s| s.store.reload_object(&id));
        again.update(|n| *n += 1);
    };
    scroll().keyboard_taps(KeyboardTaps::Handled).flex_1().child(
        view().pb(px(60.0)).child(head(titled, dismiss_keyboard)).child(
            view()
                .gap(px(16.0))
                .max_w(px(820.0))
                .px(crate::shell::margin)
                .child(about(facts, got))
                .child(when(move || facts.with(|f| !f.error.is_empty()), move || bad(move || facts.with(|f| f.error.clone()))))
                .child(dynamic(move || {
                    Some(match got.get() {
                        Got::Loading if from.with(String::is_empty) => hint("Loading…").into_element(),
                        Got::Loading => hint(format!("Fetching it from {}…", from.get())).into_element(),
                        Got::Nothing(why) => hint(why).into_element(),
                        Got::Failed(why) if facts.with(|f| f.error == why) => view().into_element(),
                        Got::Failed(why) => bad(move || why.clone()).into_element(),
                        Got::Here { picture: Some(picture), .. } => shown(picture).into_element(),
                        Got::Here { words: Some(words), .. } => read_here(words, facts).into_element(),
                        Got::Here { .. } => view().into_element(),
                    })
                }))
                .child(actions(facts, got, broken, retry, trouble))
                .child(says(trouble, true))
                .child(kept(facts, machines, here)),
        ),
    )
}

/// Loads the file, and again when its bytes change or `again` is asked for. A slower load
/// from before is dropped.
fn load(id: String, facts: Memo<Facts>, again: Signal<u32>, got: Signal<Got>) {
    let bytes = computed(move || facts.with(|f| (f.hash.clone(), f.stored)));
    effect(move || {
        again.get();
        let (hash, stored) = bytes.get();
        let id = id.clone();
        spawn(async move {
            if !stored && peek(|s| s.harness.is_none()) {
                return got.set(Got::Nothing("Start Roostr on this computer to see this file."));
            }
            if hash.is_empty() {
                return got.set(Got::Nothing("This file has nothing in it yet."));
            }
            got.set(Got::Loading);
            let Some((fields, FileBytes(fetch))) = peek(|s| Some((s.store.object(&id)?.fields.clone(), s.file_bytes.clone()?))) else {
                return;
            };
            let named = field_str(&fields, "file_mime").to_owned();
            got.set(match peek(|s| fetch(fields, s)).await {
                Ok((bytes, sent)) => {
                    // What the object says it is wins over what the transfer called it.
                    let mime = if named.is_empty() { sent } else { named };
                    Got::Here {
                        picture: drawable_image(&mime).then(|| data_url(&mime, &bytes)),
                        words: text_of(&mime, &bytes).map(Into::into),
                        bytes: Arc::new(bytes),
                        mime,
                    }
                }
                Err(why) => Got::Failed(view_failure_text(&why)),
            });
        });
    });
}

fn bad(line: impl Fn() -> String + 'static) -> impl IntoElement {
    text(move || SharedString::from(line())).text_size(px(13.0)).text_color(|| theme().destructive)
}

/// A fact's name, and beside it what it is.
fn fact(name: &'static str, value: impl IntoElement) -> View {
    view()
        .flex_row()
        .gap(px(12.0))
        .child(text(name).text_size(px(12.5)).line_height(px(19.0)).w(px(74.0)).text_color(|| theme().muted_foreground))
        .child(view().flex_1().child(value))
}

fn about(facts: Memo<Facts>, got: Signal<Got>) -> impl IntoElement {
    dynamic(move || {
        let f = facts.get();
        let mime = match got.get() {
            Got::Here { mime, .. } => mime,
            _ => f.mime,
        };
        let say = |line: String| text(line).text_size(px(12.5)).line_height(px(19.0)).selectable(true);
        Some(
            view()
                .gap(px(4.0))
                .child((f.size > 0.0).then(|| fact("Size", say(human_size(f.size)))))
                .child((!mime.is_empty()).then(|| fact("Type", say(mime))))
                .child((!f.hash.is_empty()).then(|| fact("Hash", say(f.hash).font_family("monospace")))),
        )
    })
}

/// A picture at its own size, or as large as fits.
fn shown(picture: SharedString) -> impl IntoElement {
    let room = signal(0.0_f32);
    let own = signal(None::<(f32, f32)>);
    let size = computed(move || {
        let (w, h) = own.get()?;
        let fits = (room.get() / w).min(window().height.0 * 0.7 / h).min(1.0);
        Some((w * fits, h * fits))
    });
    view().on_layout(move |b: &Bounds<Points>| room.set(b.size.width.0)).child(
        image(picture)
            .object_fit(ResizeMode::Contain)
            .on_load(move |s: &Size<DevicePixels>| own.set(Some((s.width.0.max(1) as f32, s.height.0.max(1) as f32))))
            .label("Picture")
            .rounded(px(10.0))
            .w(move || px(size.get().map_or(1.0, |s| s.0)))
            .h(move || px(size.get().map_or(1.0, |s| s.1))),
    )
}

/// The start of a text file.
fn read_here(words: SharedString, facts: Memo<Facts>) -> impl IntoElement {
    let more = facts.with_untracked(|f| f.size > TEXT_BYTES as f64);
    view()
        .gap(px(8.0))
        .child(
            scroll()
                .max_h(move || px(window().height.0 * 0.6))
                .rounded(px(10.0))
                .border_1()
                .border_color(|| theme().border)
                .child(text(words).p(px(12.0)).text_size(px(12.5)).line_height(px(18.75)).font_family("monospace").selectable(true)),
        )
        .child(more.then(|| hint(format!("This is the first {}. Save the file for the rest.", human_size(TEXT_BYTES as f64)))))
}

fn actions(facts: Memo<Facts>, got: Signal<Got>, broken: Memo<bool>, retry: impl Fn() + Clone + 'static, trouble: Signal<String>) -> impl IntoElement {
    let named = move || facts.with_untracked(|f| f.name.clone());
    line()
        .child(dynamic(move || {
            let Got::Here { bytes, mime, .. } = got.get() else { return None };
            let opens = if matches!(kind_of(&mime), Kind::Audio | Kind::Video) { "Play" } else { "Open" };
            let saved = bytes.clone();
            Some(
                line()
                    .child(quiet(opens, move || files::open(bytes.clone(), named(), trouble)))
                    .child(quiet(files::SAVE, move || files::save(saved.clone(), named(), trouble))),
            )
        }))
        .child(when(move || broken.get(), move || quiet("Try again", retry.clone())))
}

/// The computers that keep a copy.
fn kept(facts: Memo<Facts>, machines: Signal<Vec<MachineRow>>, here: Signal<String>) -> impl IntoElement {
    let rows = dynamic(move || {
        let (on, stored) = facts.with(|f| (f.on.clone(), f.stored));
        if on.is_empty() {
            let none = if stored { "No computer yet: it is on the file server." } else { "No computer yet." };
            return Some(hint(none).into_element());
        }
        let sign = peek(|s| object_icon(&s.store, "", "machine", ""));
        let rows: Vec<AnyElement> = on
            .into_iter()
            .map(|id| {
                let (name, page) = machines.with(|m| (machine_name(m, &id), m.iter().find(|m| m.machine_id == id).map(|m| m.id.clone())));
                let sign = sign.clone();
                button()
                    .self_start()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .disabled(page.is_none())
                    .on_press(move || {
                        if let Some(page) = page.clone() {
                            act(|s| navigate(Route::Object(page), s));
                        }
                    })
                    .child(icon(move || (sign.clone(), String::new()), 14.0))
                    .child(text(name).text_size(px(13.0)))
                    .child(here.with(|h| *h == id).then(|| hint("this computer")))
                    .into_element()
            })
            .collect();
        Some(view().gap(px(4.0)).child(rows).into_element())
    });
    fact("Kept on", rows)
}
