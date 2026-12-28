//! A page's cover: the banner over its name, and the menu that sets it.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::cover::{self, Generation};
use roostr_core::nav::{Route, navigate};
use roostr_core::types::Object;
use roostr_files::PickedFile;
use roostr_rt::Task;

use crate::files::{self, Want, picture, upload};
use crate::live::{act, computed, peek, read};
use crate::props::popped;
use crate::settings::{field, hint, line, quiet, says};
use crate::shell::is_phone;

const TALL: f32 = 200.0;
const TALL_PHONE: f32 = 140.0;
/// The line under the banner saying why no cover was made.
const FAILED: f32 = 34.0;

/// The page whose cover menu was asked for from its ⋯ menu.
#[derive(Clone, Default, PartialEq)]
struct Asked(Option<String>);

pub(crate) fn ask(id: &str) {
    global::<Asked>().set(Asked(Some(id.to_owned())));
}

/// What the head shows of an object's cover.
#[derive(Clone, Default, PartialEq)]
struct Shown {
    file: Option<String>,
    y: f32,
    making: bool,
    failed: String,
    /// The login that lacks the key a cover needs.
    login: Option<String>,
}

impl Shown {
    fn of(object: &Object) -> Self {
        let run = cover::generation(&object.fields).filter(|g| !g.running());
        let failed = |g: &Generation| match () {
            _ if g.needs_key => cover::NEEDS_KEY.to_owned(),
            _ if g.error.is_empty() => "it didn't say why".to_owned(),
            _ => g.error.clone(),
        };
        Self {
            file: cover::cover_file(&object.fields),
            y: cover::cover_y(&object.fields),
            making: cover::generating(&object.fields),
            failed: run.as_ref().map(failed).unwrap_or_default(),
            login: run.filter(|g| g.needs_key && !g.credential.is_empty()).map(|g| g.credential),
        }
    }

    fn banner(&self) -> bool {
        self.file.is_some() || self.making
    }
}

fn shown(id: &str) -> Memo<Shown> {
    let id = id.to_owned();
    computed(move || {
        read(|s| s.store.object(&id).filter(|o| cover::can_have_cover(o)).map(|o| Shown::of(&o)).unwrap_or_default())
    })
}

fn tall() -> f32 {
    if is_phone() { TALL_PHONE } else { TALL }
}

/// The room the cover takes over the name.
pub(crate) fn room(id: &str) -> Memo<f32> {
    let shown = shown(id);
    computed(move || {
        let failed = if shown.with(|c| c.failed.is_empty()) { 0.0 } else { FAILED };
        failed + if shown.with(Shown::banner) { tall() } else { 0.0 }
    })
}

/// Runs `task` whether or not the page stays open, saying in `trouble` what went wrong.
pub(crate) fn run<T: 'static>(task: Task<anyhow::Result<T>>, trouble: Signal<String>) {
    Owner::detached().run(|| {
        spawn(async move {
            if let Err(why) = task.await {
                trouble.try_set(why.to_string());
            }
        })
    });
}

pub(crate) fn cover(id: String) -> impl IntoElement {
    let shown = shown(&id);
    let open = signal(false);
    let trouble = signal(String::new());
    // Where the picture is held while it is being moved.
    let moving = signal(None::<f32>);
    let of = id.clone();
    effect(move || {
        if global::<Asked>().with(|a| a.0.as_deref() == Some(of.as_str())) {
            spawn(async move {
                global::<Asked>().set(Asked(None));
                open.set(true);
            });
        }
    });
    let of = id.clone();
    let banner = when(move || shown.with(Shown::banner), move || banner(of.clone(), shown, open, moving, trouble));
    let of = id.clone();
    let can = {
        let id = id.clone();
        computed(move || read(|s| s.store.object(&id).is_some_and(|o| cover::can_have_cover(&o))))
    };
    let button = move || {
        if !can.get() || shown.with(|c| c.making || !c.failed.is_empty()) || moving.with(Option::is_some) {
            return None;
        }
        if shown.with(Shown::banner) {
            return Some(over("Cover").into_element());
        }
        // Offered while the mouse is over the head; a touch screen has it in the ⋯ menu.
        let offer = view()
            .h(px(26.0))
            .justify_center()
            .opacity(move || if open.get() { 1.0_f32 } else { 0.0 })
            .group_hover(|s| s.opacity(1.0))
            .child(text("Add a cover").text_size(px(12.5)).text_color(|| theme().muted_foreground));
        (!crate::shell::touch()).then(|| offer.into_element())
    };
    let menu = view()
        .absolute()
        .right(move || px(if shown.with(Shown::banner) { 14.0 } else { crate::shell::margin().0 }))
        .top(move || px(if shown.with(Shown::banner) { tall() - 40.0 } else { 2.0 }))
        .child(popped(open, dynamic(button), move || menu(of.clone(), shown, open, moving, trouble)));
    let of = id.clone();
    let failed = when(move || shown.with(|c| !c.failed.is_empty()), move || {
        let of = of.clone();
        let gone = move || {
            if let Some(object) = read(|s| s.store.object(&of)) {
                run(act(|s| cover::dismiss(&object, s)), trouble);
            }
        };
        line()
            .min_h(px(FAILED))
            .px(crate::shell::margin)
            .pt(px(6.0))
            .child(
                text(move || SharedString::from(format!("No cover was made: {}", shown.with(|c| c.failed.clone()))))
                    .text_size(px(12.5))
                    .flex_shrink(1.0)
                    .text_color(|| theme().destructive),
            )
            .child(dynamic(move || {
                let login = shown.with(|c| c.login.clone())?;
                Some(quiet("Open the OpenAI credential", move || act(|s| navigate(Route::Object(login.clone()), s))))
            }))
            .child(quiet("Dismiss", gone))
    });
    // Over the name below, which starts right under it.
    view().z_index(1).child(banner).child(failed).child(menu)
}

/// Words over a picture, readable on any.
fn over(label: &'static str) -> View {
    view()
        .px(px(10.0))
        .h(px(26.0))
        .justify_center()
        .rounded(px(6.0))
        .bg(white().opacity(0.88))
        .child(text(label).text_size(px(12.0)).font_weight(FontWeight::MEDIUM).text_color(black()))
}

fn banner(id: String, shown: Memo<Shown>, open: Signal<bool>, moving: Signal<Option<f32>>, trouble: Signal<String>) -> impl IntoElement {
    let wide = signal(0.0_f32);
    let size = signal(None::<(f32, f32)>);
    let file = computed(move || shown.with(|c| c.file.clone()));
    // How much of the picture the banner hides: what a drag can move through.
    let hidden = computed(move || {
        let (w, h) = size.get().unwrap_or((1.0, 0.0));
        (wide.get() * h / w.max(1.0) - tall()).max(0.0)
    });
    let y = move || moving.get().unwrap_or_else(|| shown.with(|c| c.y));
    let image_of = dynamic(move || {
        let picture = picture(&file.get()?);
        Some(dynamic(move || {
            Some(
                image(picture()?)
                    .object_fit(ResizeMode::Cover)
                    .on_load(move |s: &Size<DevicePixels>| size.set(Some((s.width.0 as f32, s.height.0 as f32))))
                    .label("Cover")
                    .w_full()
                    .h(move || px(tall() + hidden.get()))
                    .mt(move || px(-hidden.get() * y())),
            )
        }))
    });
    let from = signal(0.5_f32);
    let drag = move || {
        let of = id.clone();
        view()
            .absolute()
            .inset_0()
            .items_center()
            .justify_center()
            .claim_touches(TouchClaim::on_start())
            .keep_touches(true)
            .on_responder_grant(move |_: &ResponderEvent| from.set(moving.get_untracked().unwrap_or(0.5)))
            .on_responder_move(move |e: &ResponderEvent| {
                let hidden = hidden.get_untracked();
                if hidden > 0.0 {
                    moving.set(Some((from.get_untracked() - e.gesture.delta.y.0 / hidden).clamp(0.0, 1.0)));
                }
            })
            .child(over("Drag the picture to place it"))
            .child(
                line()
                    .absolute()
                    .right(px(14.0))
                    .bottom(px(12.0))
                    .child(quiet("Save position", move || {
                        if let Some(y) = moving.get_untracked() {
                            run(act(|s| cover::set_y(&of, y, s)), trouble);
                        }
                        moving.set(None);
                    }))
                    .child(quiet("Cancel", move || moving.set(None))),
            )
    };
    view()
        .h(px(tall()))
        .overflow_hidden()
        .bg(|| theme().muted)
        .on_layout(move |b: &Bounds<Points>| wide.set(b.size.width.0))
        .cursor_pointer()
        .on_press(move || {
            if moving.with_untracked(Option::is_none) && !shown.with_untracked(|c| c.making) {
                open.set(!open.get_untracked());
            }
        })
        .child(image_of)
        .child(when(move || shown.with(|c| c.making), || {
            view()
                .absolute()
                .inset_0()
                .items_center()
                .justify_center()
                .bg(black().opacity(0.25))
                .child(text("Painting…").text_size(px(13.0)).text_color(white()))
        }))
        .child(when(move || moving.with(Option::is_some), drag))
}

fn menu(id: String, shown: Memo<Shown>, open: Signal<bool>, moving: Signal<Option<f32>>, trouble: Signal<String>) -> impl IntoElement {
    let id: Rc<str> = id.into();
    let adding = signal(false);
    let prompt = signal(String::new());
    trouble.set(String::new());
    let of = id.clone();
    // Makes a picture the cover, whether or not the page stays open.
    let add = move |file: PickedFile| {
        let of = of.clone();
        async move {
            if !file.mime.starts_with("image/") {
                trouble.try_set(format!("{} isn't a picture. Choose a PNG, JPEG, GIF or WebP.", file.name));
                return;
            }
            let Some(object) = peek(|s| s.store.object(&of)) else { return };
            adding.try_set(true);
            let made = upload(file.name, file.mime, file.bytes, cover::space_of(&object)).await;
            let set = match made {
                Ok(file) => act(|s| cover::set_cover(&of, &file, s)).await.map_err(|e| e.to_string()),
                Err(why) => Err(why),
            };
            adding.try_set(false);
            match set {
                Ok(()) => open.try_set(false),
                Err(why) => trouble.try_set(why),
            };
        }
    };
    let paste = add.clone();
    let pick = move || {
        let add = add.clone();
        Owner::detached().run(|| {
            spawn(async move {
                if let Some(file) = files::choose(Want::Picture).await.into_iter().next() {
                    add(file).await;
                }
            })
        });
    };
    let paste = move || {
        let add = paste.clone();
        Owner::detached().run(|| {
            spawn(async move {
                match files::copied().await {
                    Some(file) => add(file).await,
                    None => {
                        trouble.try_set("No picture was copied. Copy one first.".to_owned());
                    }
                }
            })
        });
    };
    let of = id.clone();
    let make = Rc::new(move |words: String| {
        let Some(object) = peek(|s| s.store.object(&of)) else { return };
        open.set(false);
        run(act(|s| cover::request(&object, &words, s)), trouble);
    });
    let typed = make.clone();
    let of = id.clone();
    view()
        .w(px(330.0))
        .p(px(12.0))
        .gap(px(9.0))
        .child(
            line()
                .child(quiet(move || SharedString::from(if adding.get() { "Adding…" } else { "Choose a picture" }), pick).disabled(move || adding.get()))
                .child(quiet("Paste a picture", paste).disabled(move || adding.get())),
        )
        .child(hint("Or have OpenAI paint one. Leave it empty to have the idea chosen from the page."))
        .child(field(prompt, "What it should show", move |words| typed(words)))
        .child(quiet("Paint a cover", move || make(prompt.get_untracked())))
        .child(when(move || shown.with(|c| c.file.is_some()), move || {
            let of = of.clone();
            line()
                .child(quiet("Reposition", move || {
                    moving.set(Some(shown.with_untracked(|c| c.y)));
                    open.set(false);
                }))
                .child(quiet("Remove", move || {
                    open.set(false);
                    run(act(|s| cover::remove(&of, s)), trouble);
                }))
        }))
        .child(says(trouble, true))
}
