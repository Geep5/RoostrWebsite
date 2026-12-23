//! What stands before the workspace: signing in to an account (its key is the account), and
//! pairing a browser with the Roostr on this computer.

use std::rc::Rc;

use nsh_base::{button, checkbox, input, theme};
use nsh_core::prelude::*;
use roostr_core::mode::{self, Mode};
use roostr_core::{State, api};
use roostr_nostr::Keys;

use crate::live::{act, read};

/// Whether the store has no account yet.
pub(crate) fn no_account(s: &State) -> bool {
    s.store.settings.as_ref().is_some_and(|s| !s.has_key)
}

/// Whether the account signed in to was made here just now: it has no spaces to wait for.
#[derive(Default)]
pub(crate) struct New(pub bool);

/// The app's own picture.
pub(crate) fn logo() -> &'static str {
    static LOGO: std::sync::LazyLock<String> = std::sync::LazyLock::new(|| {
        let bytes = base64::Engine::encode(&base64::prelude::BASE64_STANDARD, include_bytes!("../icons/logo.png"));
        format!("data:image/png;base64,{bytes}")
    });
    &LOGO
}

pub(crate) fn card(name: &'static str) -> View {
    view()
        .w_full()
        .max_w(px(420.0))
        .gap(px(12.0))
        .p(px(28.0))
        .child(text(name).self_center().text_size(px(26.0)).font_weight(FontWeight::BOLD))
}

pub(crate) fn framed(card: impl IntoElement) -> impl IntoElement {
    // The first tap on a button presses it, also while the keyboard shows.
    scroll().keyboard_taps(KeyboardTaps::Handled).flex_1().child(view().flex_1().min_h(px(520.0)).items_center().justify_center().p(px(16.0)).child(card))
}

pub(crate) fn note(line: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(line).text_size(px(13.0)).line_height(px(20.0)).text_center().text_color(|| theme().muted_foreground)
}

pub(crate) fn wrong(why: Signal<String>) -> impl IntoElement {
    when(move || why.with(|w| !w.is_empty()), move || {
        text(move || SharedString::from(why.get()))
            .text_size(px(13.0))
            .text_center()
            .text_color(|| theme().destructive)
    })
}

fn secret(value: Signal<String>, hint: &'static str, submit: Rc<dyn Fn()>) -> impl IntoElement {
    input()
        .value(move || value.get())
        .on_change(move |t: &str| value.set(t.to_owned()))
        .on_submit(move |_: &str| submit())
        .masked(true)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .placeholder(hint)
        .label(hint)
        .h(px(42.0))
        .px(px(12.0))
        .rounded(px(9.0))
        .bg(|| theme().muted)
        .text_size(px(14.0))
        .text_color(|| theme().foreground)
}

pub(crate) fn wide(name: impl IntoReactive<SharedString>, main: bool, ready: impl Fn() -> bool + Clone + 'static, press: Rc<dyn Fn()>) -> impl IntoElement {
    let shown = ready.clone();
    button()
        .h(px(42.0))
        .items_center()
        .justify_center()
        .rounded(px(9.0))
        .bg(move || if main { theme().primary } else { theme().muted })
        .opacity(move || if shown() { 1.0_f32 } else { 0.5 })
        .disabled(move || !ready())
        .on_press(move || press())
        .child(
            text(name)
                .text_size(px(14.0))
                .font_weight(FontWeight::SEMIBOLD)
                .text_color(move || if main { theme().primary_foreground } else { theme().foreground }),
        )
}

fn quiet(name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button()
        .self_center()
        .p(px(6.0))
        .on_press(press)
        .child(text(name).text_size(px(13.0)).text_color(|| theme().muted_foreground))
}

/// Signing in with an account's key, or making an account.
pub(crate) fn sign_in() -> impl IntoElement {
    let made = signal(None::<String>);
    let busy = signal(false);
    let why = signal(String::new());
    let enter = Rc::new(move |key: String| {
        let new = made.with_untracked(Option::is_some);
        if busy.get_untracked() || key.trim().is_empty() {
            return;
        }
        if Keys::parse(key.trim()).is_err() {
            return why.set("That is no private key: it starts with nsec1, or is 64 letters and digits.".to_owned());
        }
        busy.set(true);
        why.set(String::new());
        let asked = act(|s| api::settings::import_key(&key, s));
        spawn(async move {
            let result = asked.await;
            busy.set(false);
            match result {
                Ok(_) => {
                    act(|s| s.put(New(new)));
                    crate::boot::start_over();
                }
                Err(error) => why.set(error.to_string()),
            }
        });
    });
    framed(dynamic(move || {
        let enter = enter.clone();
        Some(match made.get() {
            Some(key) => keep(key, made, busy, why, enter).into_element(),
            None => untracked(|| ask(made, busy, why, enter)).into_element(),
        })
    }))
}

/// An account with no space yet.
pub(crate) fn first_space() -> impl IntoElement {
    framed(card("Make your first space").child(note("A space holds pages, tasks, people and agents. Work and home are good ones to start with.")).child(new_space(|| ())))
}

/// Names a space and makes it, then opens it.
pub(crate) fn new_space(made: impl Fn() + 'static) -> impl IntoElement {
    let name = signal(String::new());
    let busy = signal(false);
    let why = signal(String::new());
    let made = Rc::new(made);
    let make: Rc<dyn Fn()> = Rc::new(move || {
        let named = name.with_untracked(|n| n.trim().to_owned());
        if named.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        why.set(String::new());
        let (asked, made) = (act(|s| api::space::create(&named, None, s)), made.clone());
        spawn(async move {
            let result = asked.await;
            busy.set(false);
            match result {
                Ok(id) => {
                    act(|s| {
                        s.store.refresh_all();
                        s.nav.use_space(&id, &mut s.ui);
                    });
                    made();
                }
                Err(error) => why.set(error.to_string()),
            }
        });
    });
    let submit = make.clone();
    view()
        .gap(px(8.0))
        .child(
            input()
                .value(move || name.get())
                .on_change(move |t: &str| name.set(t.to_owned()))
                .on_submit(move |_: &str| submit())
                .auto_focus(true)
                .placeholder("Space name")
                .label("Space name")
                .h(px(40.0))
                .px(px(12.0))
                .rounded(px(9.0))
                .bg(|| theme().muted)
                .text_size(px(14.0))
                .text_color(|| theme().foreground),
        )
        .child(wide("Create space", true, move || !busy.get() && name.with(|n| !n.trim().is_empty()), make))
        .child(wrong(why))
}

type Enter = Rc<dyn Fn(String)>;

fn ask(made: Signal<Option<String>>, busy: Signal<bool>, why: Signal<String>, enter: Enter) -> impl IntoElement {
    let key = signal(String::new());
    let go: Rc<dyn Fn()> = Rc::new(move || enter(key.get_untracked()));
    let own = read(mode::current) == Mode::Replica;
    card("Roostr")
        .child(image(logo()).self_center().size(px(64.0)).rounded(px(15.0)))
        .child(note(
            "Sign in with your private key. Your notes sync end-to-end encrypted: the key stays on this device, and only it can open them.",
        ))
        .child(secret(key, "nsec1…", go.clone()))
        .child(wide("Open my spaces", true, move || !busy.get() && key.with(|k| !k.trim().is_empty()), go))
        .child(wide("Create a new account", false, move || !busy.get(), Rc::new(move || {
            why.set(String::new());
            made.set(Some(Keys::generate().nsec()));
        })))
        .child(wrong(why))
        .child(note("On another device: Settings → Reveal private key."))
        .child(if own && !cfg!(target_os = "ios") {
            quiet("Use the Roostr on this computer instead", || {
                // True when it started again in the other mode: this one ends.
                if mode::switch(Mode::Daemon) {
                    std::process::exit(0);
                }
            })
            .into_element()
        } else if own {
            view().into_element()
        } else {
            quiet("Try again", || act(|s| s.store.reconnect())).into_element()
        })
}

/// A new account's key, shown until it is kept somewhere.
fn keep(key: String, made: Signal<Option<String>>, busy: Signal<bool>, why: Signal<String>, enter: Enter) -> impl IntoElement {
    let kept = signal(false);
    let copied = signal(false);
    let (copy, open) = (key.clone(), key.clone());
    card("Your new account")
        .child(note(
            "This key is your account. Save it somewhere safe, like a password manager: it is the only way in on another device, and nobody can reset it.",
        ))
        .child(
            view().p(px(12.0)).rounded(px(9.0)).bg(|| theme().muted).child(
                text(key).selectable(true).text_size(px(13.0)).line_height(px(20.0)).text_center(),
            ),
        )
        .child(wide(
            move || SharedString::from(if copied.get() { "Copied" } else { "Copy key" }),
            false,
            || true,
            Rc::new(move || {
                let _ = set_clipboard_text(copy.clone());
                copied.set(true);
            }),
        ))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(
                    checkbox()
                        .checked(move || kept.get())
                        .on_change(move |on: &bool| kept.set(*on))
                        .accessibility_label("I saved my key")
                        .size(px(17.0))
                        .items_center()
                        .justify_center()
                        .rounded(px(4.0))
                        .border_1()
                        .border_color(|| theme().muted_foreground)
                        .child(when(move || kept.get(), || text("✓").text_size(px(11.0)))),
                )
                .child(text("I saved my key").text_size(px(14.0))),
        )
        .child(wide("Open my spaces", true, move || !busy.get() && kept.get(), Rc::new(move || enter(open.clone()))))
        .child(wrong(why))
        .child(quiet("Back", move || made.set(None)))
}

/// Pairing this browser with the Roostr on this computer: by the one-use code it shows, or by
/// the account's key, which signs a challenge and stays here.
#[cfg(target_family = "wasm")]
pub(crate) fn pair() -> impl IntoElement {
    use roostr_core::web as transport;

    let code = signal(String::new());
    let key = signal(String::new());
    let shown = signal(None::<String>);
    let busy = signal(false);
    let why = signal(String::new());
    spawn(async move { shown.set(transport::daemon_code().await) });
    // Pairing tells the page, which starts again with it (`boot::web`).
    let done = move |result: anyhow::Result<transport::PairedSession>| {
        busy.set(false);
        if let Err(error) = result {
            why.set(error.to_string());
        }
    };
    let by_code = move |code: String| {
        if !busy.get_untracked() {
            busy.set(true);
            why.set(String::new());
            spawn(async move { done(transport::pair(&code).await) });
        }
    };
    let by_key = move |keys: Keys| {
        if !busy.get_untracked() {
            busy.set(true);
            why.set(String::new());
            spawn(async move { done(transport::pair_with_owner_key(&keys).await) });
        }
    };
    let typed_code: Rc<dyn Fn()> = Rc::new(move || by_code(code.get_untracked()));
    let typed_key: Rc<dyn Fn()> = Rc::new(move || match transport::parse_key(&key.get_untracked()) {
        Ok(keys) => by_key(keys),
        Err(error) => why.set(error.to_string()),
    });
    let saved = transport::saved_key().is_some();
    let lapsed = read(|s| s.get::<crate::boot::Lapsed>().is_some());
    framed(
        card("Pair this browser")
            .child(lapsed.then(|| note("The pairing ended or was removed. Pair again to go on.").into_element()))
            .child(note("Lets this page use the Roostr on this computer for 24 hours. A code works once, for five minutes."))
            .child(dynamic(move || {
                let code = shown.get()?;
                let copied = code.clone();
                Some(
                    view()
                        .gap(px(10.0))
                        .child(
                            view()
                                .flex_row()
                                .items_center()
                                .justify_center()
                                .gap(px(10.0))
                                .child(text(code.clone()).selectable(true).text_size(px(15.0)))
                                .child(crate::settings::copied("Copy", move || copied.clone())),
                        )
                        .child(wide("Pair", true, move || !busy.get(), Rc::new(move || by_code(code.clone())))),
                )
            }))
            .child(secret(code, "Code from the Roostr terminal", typed_code.clone()))
            .child(wide("Pair with the code", false, move || !busy.get() && code.with(|c| !c.trim().is_empty()), typed_code))
            .child(note("or with the account's private key, which stays in this browser"))
            .child(if saved {
                wide("Pair with the saved key", false, move || !busy.get(), Rc::new(move || {
                    if let Some(keys) = transport::saved_key() {
                        by_key(keys);
                    }
                }))
                .into_element()
            } else {
                view().into_element()
            })
            .child(secret(key, "nsec1…", typed_key.clone()))
            .child(wide("Pair with this key", false, move || !busy.get() && key.with(|k| !k.trim().is_empty()), typed_key))
            .child(wrong(why))
            .child(note("No Roostr on this computer? This browser can keep its own copy, with your key."))
            .child(quiet("Use Roostr in this browser", || crate::settings::live_in(Mode::Replica))),
    )
}

/// Only a browser is paired.
#[cfg(not(target_family = "wasm"))]
pub(crate) fn pair() -> impl IntoElement {
    view()
}
