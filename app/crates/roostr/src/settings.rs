//! Settings: the account, this device, and the keys agents run on.

use std::rc::Rc;
use std::time::Duration;

use futures::StreamExt as _;
use nsh_base::{ColorPickerEvent, button, color_area, color_picker, color_slider, dialog, input, theme};
use nsh_core::picker::FilePickRequest;
use nsh_core::prelude::*;
use roostr_account::compare::compare;
use roostr_account::export::{ExportFormat, export_all};
use roostr_account::local::{self, AgentAuth, PlanStatus, with_status};
use roostr_account::openai::{self, Check};
use roostr_account::profile::image_to_avatar;
use roostr_core::serving::{MachineRow, fetch_machines, machine_name};
use roostr_core::devices::{self, DeviceRecord};
use roostr_core::daemon_api::DaemonApi;
use roostr_core::lite::VaultEstimate;
use roostr_core::mode::{self, Mode};
use roostr_core::sync_status::{progress_text, sync_progress};
use roostr_core::types::SyncPhase;
use roostr_core::{Backend as _, State, api, io, lite_ui, profile};
use roostr_replica::remote::{FIND_TIMEOUT, Remote};
use serde_json::{Value as Json, json};

use crate::fonts::{self, FONTS};
use crate::live::{Typed, act, peek, read};
use crate::props::{Pick, picks, popped};
use crate::shell::is_phone;

/// Follow a Claude sign-in this often until it finishes.
const PLAN_POLL: Duration = Duration::from_secs(2);

/// Relays offered by name: ours on by default, public ones off.
const KNOWN_RELAYS: [(&str, &str); 4] = [
    ("wss://roostr-relay.fly.dev", "Roostr's own"),
    ("wss://relay.damus.io", "Damus, public"),
    ("wss://nos.lol", "nos.lol, public"),
    ("wss://relay.nostr.band", "nostr.band, public, often read-only"),
];

#[derive(Clone, Copy, Default, PartialEq)]
struct Open(bool);

pub(crate) fn open() {
    global::<Open>().set(Open(true));
}

fn close() {
    global::<Open>().set(Open(false));
}

/// The colors this device shows, as kept with its settings.
pub(crate) fn apply_theme() {
    let kept = peek(|s| s.ui.theme_name().to_owned());
    match kept.as_str() {
        "light" => set_color_scheme(Appearance::Light),
        "system" => set_color_scheme(Appearance::System),
        _ => set_color_scheme(Appearance::Dark),
    }
}

/// Settings over the window, while they are open.
pub(crate) fn settings() -> impl IntoElement {
    when(|| global::<Open>().get().0, || dynamic(|| Some(panel(is_phone()))))
}

const SECTIONS: [&str; 10] = [
    "Profile",
    "Appearance",
    "Account",
    "This device",
    "Relays",
    "Claude plan",
    "OpenAI",
    "Kimi",
    "Dictionary",
    "Export",
];

/// The words the person added to the spelling, on this device.
const WORDS: &str = "spell-ignore";

fn panel(phone: bool) -> impl IntoElement {
    let shown = signal(0usize);
    let names: Vec<AnyElement> = SECTIONS
        .iter()
        .enumerate()
        .map(|(i, name)| {
            button()
                .px(px(10.0))
                .py(px(7.0))
                .rounded(px(7.0))
                .bg(move || if shown.get() == i { theme().accent } else { theme().background })
                .hover(|s| s.bg(|| theme().accent))
                .accessibility_state(move || AccessibilityState { selected: shown.get() == i, ..Default::default() })
                .on_press(move || shown.set(i))
                .child(text(*name).text_size(px(13.0)))
                .into_element()
        })
        .collect();
    let body = dynamic(move || {
        let at = shown.get();
        Some(untracked(|| match at {
            0 => profile_section().into_element(),
            1 => appearance().into_element(),
            2 => account().into_element(),
            3 => device().into_element(),
            4 => relays().into_element(),
            5 => plan().into_element(),
            6 => openai_key().into_element(),
            7 => kimi().into_element(),
            8 => dictionary().into_element(),
            _ => export().into_element(),
        }))
    });
    let built = text(format!("Built {}", crate::BUILT)).selectable(true).text_size(px(11.0)).mt(px(18.0));
    let page = scroll().flex_1().child(
        view()
            .gap(px(12.0))
            .px(px(20.0))
            .pb(px(28.0))
            .child(body)
            .child(built.text_color(|| theme().muted_foreground)),
    );
    let inside = match phone {
        true => view()
            .flex_1()
            .min_h(px(0.0))
            .child(scroll().horizontal().h(px(42.0)).flex_grow(0.0).child(view().flex_row().gap(px(2.0)).px(px(12.0)).child(names)))
            .child(page),
        false => view()
            .flex_1()
            .min_h(px(0.0))
            .flex_row()
            .child(view().w(px(170.0)).px(px(12.0)).gap(px(2.0)).child(names))
            .child(page),
    };
    dialog()
        .presentation(if phone { ModalPresentation::PageSheet } else { ModalPresentation::FullScreen })
        .label("Settings")
        .on_cancel(close)
        .flex_1()
        .items_center()
        .justify_center()
        // A press beside the card closes it.
        .child(
            view()
                .absolute()
                .inset(px(0.0))
                .bg(move || if phone { theme().background } else { black().opacity(0.45).into() })
                .on_press(close),
        )
        .child(
            view()
                .test_id("settings")
                .w(if phone { relative(1.0) } else { px(860.0).into() })
                .h(if phone { relative(1.0) } else { px(620.0).into() })
                .max_w(relative(1.0))
                .max_h(relative(1.0))
                .rounded(px(14.0))
                .overflow_hidden()
                .bg(|| theme().background)
                .child(
                    view()
                        .flex_row()
                        .items_center()
                        .px(px(20.0))
                        .pt(px(16.0))
                        .pb(px(10.0))
                        .child(text("Settings").text_size(px(18.0)).font_weight(FontWeight::BOLD).flex_1())
                        .child(quiet("Done", close)),
                )
                .child(inside),
        )
}

pub(crate) fn hint(line: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(line).text_size(px(12.5)).line_height(px(19.0)).text_color(|| theme().muted_foreground)
}

/// A line that shows only while it says something; `bad` in the error color.
pub(crate) fn says(line: Signal<String>, bad: bool) -> impl IntoElement {
    when(move || line.with(|l| !l.is_empty()), move || {
        text(move || SharedString::from(line.get()))
            .text_size(px(12.5))
            .text_color(move || if bad { theme().destructive } else { theme().muted_foreground })
    })
}

pub(crate) fn heading(name: &'static str) -> impl IntoElement {
    text(name).text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD).mt(px(6.0))
}

pub(crate) fn quiet(name: impl IntoReactive<SharedString>, press: impl Fn() + 'static) -> nsh_base::ButtonElement {
    button()
        .self_start()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(|| theme().muted)
        .hover(|s| s.bg(|| theme().accent))
        .on_press(press)
        .child(text(name).text_size(px(13.0)))
}

/// A button that does its thing on the second press: the first asks.
pub(crate) fn sure(name: &'static str, ask: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    let armed = signal(false);
    button()
        .self_start()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(move || if armed.get() { theme().destructive } else { theme().muted })
        .on_press(move || {
            if armed.get_untracked() {
                armed.set(false);
                press();
            } else {
                armed.set(true);
            }
        })
        .child(
            text(move || SharedString::from(if armed.get() { ask } else { name }))
                .text_size(px(13.0))
                .text_color(move || if armed.get() { AdaptiveColor::from(white()) } else { theme().foreground }),
        )
}

pub(crate) fn field(value: Signal<String>, label: &'static str, enter: impl Fn(String) + 'static) -> nsh_base::Input {
    boxed(label)
        .value(move || value.get())
        .on_change(move |t: &str| value.set(t.to_owned()))
        .on_submit(move |t: &str| enter(t.trim().to_owned()))
}

/// A field as settings draw it.
fn boxed(label: &'static str) -> nsh_base::Input {
    input()
        .label(label)
        .placeholder(label)
        .auto_correct(false)
        .auto_capitalize(AutoCapitalize::None)
        .h(px(34.0))
        .px(px(10.0))
        .rounded(px(8.0))
        .bg(|| theme().muted)
        .text_size(px(13.0))
        .text_color(|| theme().foreground)
}

pub(crate) fn line() -> View {
    view().flex_row().flex_wrap().items_center().gap(px(8.0))
}

/// Something to copy, its button saying it was.
pub(crate) fn copied(name: &'static str, value: impl Fn() -> String + 'static) -> impl IntoElement {
    let done = signal(false);
    quiet(move || SharedString::from(if done.get() { "Copied" } else { name }), move || {
        let _ = set_clipboard_text(value());
        done.set(true);
        spawn(async move {
            timer(Duration::from_millis(1500)).await;
            done.set(false);
        });
    })
}

fn profile_section() -> impl IntoElement {
    let state = signal(String::new());
    let stored = computed(|| read(|s| s.profile.name().to_owned()));
    let picture = computed(|| read(|s| s.profile.picture().to_owned()));
    let asked = act(profile::fetch);
    spawn(async move {
        if let Err(why) = asked.await {
            state.set(why.to_string());
        }
    });
    let save = move |patch: Json| {
        state.set("Saving…".to_owned());
        let saved = act(|s| profile::save(patch, s));
        spawn(async move {
            state.set(match saved.await {
                Ok(_) => "Saved".to_owned(),
                Err(why) => why.to_string(),
            });
        });
    };
    let choose = move || {
        let mut request = FilePickRequest::default();
        request.limit = 1;
        let picked = pick_files(request);
        spawn(async move {
            let Some(file) = picked.await.into_iter().next() else { return };
            match image_to_avatar(file.data.bytes()) {
                Ok(data) => save(profile::patch("picture", &data)),
                Err(why) => state.set(why.to_string()),
            }
        });
    };
    // Saved when the field is left, whatever way.
    let typed = Typed::new(stored, |name| {
        let name = name.trim().to_owned();
        let changed = peek(|s| s.profile.name() != name);
        if changed {
            act(|s| profile::save(profile::patch("name", &name), s).detach_and_log_err(&s.rt));
        }
        changed
    });
    let (now, left, done) = (typed.clone(), typed.clone(), typed.clone());
    let has_picture = move || picture.with(|p| !p.is_empty());
    view()
        .gap(px(12.0))
        .child(hint("Shown to the people and agents in your spaces."))
        .child(
            line()
                .gap(px(14.0))
                .child(dynamic(move || Some(face(picture.get(), 64.0))))
                .child(quiet("Choose a picture", choose))
                .child(when(has_picture, move || sure("Remove", "Remove your picture?", move || save(profile::patch("picture", "")))))
                .child(says(state, false)),
        )
        .child(
            boxed("Your name")
                .value(move || now.get().unwrap_or_else(|| stored.get()))
                .on_change(move |t: &str| typed.set(t.to_owned()))
                .on_blur(move || left.done())
                .on_submit(move |_: &str| done.done()),
        )
}

/// A person's picture, or a blank one.
pub(crate) fn face(picture: String, size: f32) -> AnyElement {
    match picture.is_empty() {
        true => view().size(px(size)).rounded(px(size / 2.0)).bg(|| theme().muted).into_element(),
        false => image(picture).object_fit(ResizeMode::Cover).size(px(size)).rounded(px(size / 2.0)).into_element(),
    }
}

pub(crate) fn hex(color: &str) -> Option<AdaptiveColor> {
    let hex = roostr_core::color::normalize_hex(color)?;
    Some(rgb(u32::from_str_radix(&hex[1..], 16).ok()?).into())
}

fn appearance() -> impl IntoElement {
    let kept = signal(peek(|s| s.ui.theme_name().to_owned()));
    let pick = move |name: &'static str, label: &'static str| {
        quiet(label, move || {
            act(|s| s.ui.set_theme_name(name));
            kept.set(name.to_owned());
            apply_theme();
        })
        .border_1()
        .border_color(move || {
            let on = kept.with(|k| k == name || (name == "dark" && !["light", "system"].contains(&k.as_str())));
            if on { theme().primary } else { theme().muted }
        })
    };
    let font = signal(fonts::kept().name);
    let choosing = signal(false);
    let shown = move || FONTS.iter().find(|f| f.name == font.get()).map(|f| f.label).unwrap_or_default();
    let sign = view()
        .px(px(12.0))
        .py(px(6.0))
        .rounded(px(7.0))
        .bg(|| theme().muted)
        .child(text(move || SharedString::from(format!("{} ▾", shown()))).text_size(px(13.0)));
    let all = move |q: &str| {
        let one = |f: &fonts::Font| Pick {
            id: f.name.to_owned(),
            icon: String::new(),
            name: f.label.to_owned(),
            color: None,
            chosen: font.get() == f.name,
        };
        FONTS.iter().filter(|f| f.label.to_lowercase().contains(q)).map(one).collect()
    };
    let choose = move |p: Pick| {
        choosing.set(false);
        fonts::pick(&p.id);
        font.set(fonts::kept().name);
    };
    view()
        .gap(px(12.0))
        .child(heading("Theme"))
        .child(line().child(pick("dark", "Dark")).child(pick("light", "Light")).child(pick("system", "Same as the device")))
        .child(heading("Font"))
        .child(popped(choosing, sign, move || picks(all, choose, None)))
        .child(heading("Your chat color"))
        .child(hint("Your bubbles in every chat, and the mark on what is open, on every device."))
        .child(chat_color())
}

/// The chat color: picked, or typed as a hex color.
fn chat_color() -> impl IntoElement {
    let stored = computed(|| read(|s| s.store.chat_color.clone()));
    // What is being picked, before it is kept.
    let picking = signal(None::<Hsla>);
    let open = signal(false);
    let state = signal(String::new());
    let save = move |raw: String| {
        let saved = act(|s| api::user_prefs::set_chat_color(&raw, s));
        spawn(async move {
            match saved.await {
                Ok(hex) => {
                    act(|s| s.store.chat_color = hex);
                    state.set(String::new());
                }
                Err(why) => state.set(why.to_string()),
            }
            picking.set(None);
        });
    };
    let draft = signal(stored.get_untracked());
    effect(move || {
        let now = stored.get();
        spawn(async move { draft.set(now) });
    });
    let color = move || match picking.get() {
        Some(color) => color.into(),
        None => stored.with(|c| hex(c)).unwrap_or(theme().primary),
    };
    let sign = view().size(px(30.0)).rounded(px(15.0)).bg(color).label("Pick a color");
    let picker = move || {
        let first = untracked(|| nsh_core::prelude::color(color()));
        view().p(px(10.0)).child(
            color_picker()
                .default_value(first)
                .on_change(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::Change(color, _) = e {
                        picking.set(Some(*color));
                    }
                })
                .on_change_end(move |e: &ColorPickerEvent| {
                    if let ColorPickerEvent::ChangeEnd(_, written) = e {
                        save(written.to_string());
                    }
                })
                .gap(px(10.0))
                .child(
                    color_area()
                        .accessibility_label("Shade")
                        .w(px(220.0))
                        .h(px(130.0))
                        .rounded(px(8.0))
                        .thumb_style(|s| s.size(px(14.0)).rounded(px(7.0)).border_2().border_color(white())),
                )
                .child(
                    color_slider()
                        .color_space(nsh_base::ColorSpace::Hsb)
                        .channel(nsh_base::ColorChannel::Hue)
                        .accessibility_label("Color")
                        .w(px(220.0))
                        .h(px(16.0))
                        .justify_center()
                        .track_style(|s| s.h(px(10.0)).rounded(px(5.0)))
                        .thumb_style(|s| s.size(px(14.0)).rounded(px(7.0)).border_2().border_color(white())),
                ),
        )
    };
    let usual = move || stored.with(|c| roostr_core::color::normalize_hex(c).as_deref() == Some(roostr_core::color::DEFAULT_CHAT_COLOR));
    line()
        .child(popped(open, sign, picker))
        .child(field(draft, "Color", save).w(px(130.0)))
        .child(quiet("Save", move || save(draft.get_untracked())))
        .child(when(move || !usual(), move || quiet("Reset", move || save(roostr_core::color::DEFAULT_CHAT_COLOR.to_owned()))))
        .child(says(state, true))
}

fn account() -> impl IntoElement {
    let npub = peek(|s| s.store.settings.as_ref().and_then(|s| s.npub.clone())).unwrap_or_default();
    let replica = peek(mode::current) == Mode::Replica;
    let remote = peek(|s| mode::remote(s).map(|r| r.host.clone()));
    let why = signal(String::new());
    let key = signal(String::new());
    let enter = Rc::new(move |typed: String| {
        if typed.is_empty() {
            return;
        }
        let asked = act(|s| api::settings::import_key(&typed, s));
        spawn(async move {
            match asked.await {
                Ok(_) => {
                    close();
                    act(|s| s.store.reconnect());
                }
                Err(error) => why.set(error.to_string()),
            }
        });
    });
    let typed = enter.clone();
    let shown = npub.clone();
    let away = remote.is_some();
    view()
        .gap(px(12.0))
        .child(hint("One key is your whole account: it signs and encrypts everything you sync. Whoever has the private half is you."))
        .child(heading("Public key"))
        .child(text(shown).selectable(true).text_size(px(12.5)))
        .child(copied("Copy", move || npub.clone()))
        .child(heading("Private key"))
        .child(match remote {
            Some(host) => hint(format!("Roostr runs on {host}, over your relay: this browser keeps only your key.")).into_element(),
            None if replica => reveal().into_element(),
            None => hint("To back it up, run ./glon-odin key-export in Roostr's folder on this computer. The app can't show it.").into_element(),
        })
        .child(if away {
            view().into_element()
        } else {
            view()
                .gap(px(8.0))
                .child(heading("Sign in with another key"))
                .child(hint("Replaces the account on this device. Its spaces come from the relays."))
                .child(
                    line()
                        .child(field(key, "nsec1…", move |t| typed(t)).masked(true).flex_1().min_w(px(200.0)))
                        .child(quiet("Sign in", move || enter(key.with_untracked(|k| k.trim().to_owned())))),
                )
                .into_element()
        })
        .child(says(why, true))
        .child(heading("Leave"))
        .child(leave(replica, away, why))
}

/// The private key of a device that holds the account itself.
fn reveal() -> impl IntoElement {
    let key = signal(None::<String>);
    let why = signal(String::new());
    let ask = move || {
        let Some(account) = peek(roostr_core::account::account) else { return };
        match account.export_key() {
            Ok((nsec, _)) => key.set(Some(nsec)),
            Err(error) => why.set(error.to_string()),
        }
    };
    view().gap(px(8.0)).child(dynamic(move || {
        Some(match key.get() {
            Some(nsec) => {
                let copy = nsec.clone();
                view()
                    .gap(px(8.0))
                    .child(text(nsec).selectable(true).text_size(px(12.5)))
                    .child(line().child(copied("Copy", move || copy.clone())).child(quiet("Hide", move || key.set(None))))
                    .into_element()
            }
            None => sure("Reveal private key", "Show it on screen?", ask).into_element(),
        })
    })).child(says(why, true))
}

fn leave(replica: bool, away: bool, why: Signal<String>) -> impl IntoElement {
    if replica {
        let out = move || {
            let Some(account) = peek(roostr_core::account::account) else { return };
            let gone = act(|s| s.rt.background(account.logout()));
            spawn(async move {
                match gone.await {
                    Ok(()) => {
                        close();
                        act(|s| s.store.reconnect());
                    }
                    Err(error) => why.set(error.to_string()),
                }
            });
        };
        return view()
            .gap(px(8.0))
            .child(hint("Removes this device's key and copy, once everything here has been sent. Your account stays on the relays."))
            .child(sure("Log out on this device", "Erase the copy here and sign out?", out))
            .into_element();
    }
    #[cfg(target_family = "wasm")]
    {
        let out = move || {
            if away {
                roostr_core::web::sign_out_browser();
            } else {
                roostr_core::web::unpair();
            }
        };
        let name = if away { "Log out of this browser" } else { "Unpair this browser" };
        view()
            .gap(px(8.0))
            .child(hint("This browser only: nothing on your computer changes."))
            .child(sure(name, "Yes, this browser", out))
            .into_element()
    }
    #[cfg(not(target_family = "wasm"))]
    {
        let _ = away;
        hint("This app shows the Roostr on this computer: there is nothing to sign out of here.").into_element()
    }
}

fn device() -> impl IntoElement {
    let found = signal(Vec::<DeviceRecord>::new());
    let why = signal(String::new());
    let load = move || {
        let asked = act(|s| devices::list(s));
        spawn(async move {
            match asked.await {
                Ok(all) => found.set(all),
                Err(error) => why.set(error.to_string()),
            }
        });
    };
    load();
    crate::table::follow_commits(load);
    let old = signal(false);
    let list = dynamic(move || {
        let me = read(|s| s.store.settings.as_ref().map(|s| s.device_id.clone()).unwrap_or_default());
        let now = chrono::Utc::now().timestamp_millis();
        let (shown, older) = devices::arrange(found.get(), &me, now);
        let count = older.len();
        let mut rows: Vec<AnyElement> = shown.into_iter().map(|r| one_device(r, &me, now, why).into_element()).collect();
        if count > 0 {
            rows.push(quiet(format!("{} older", count), move || old.set(!old.get_untracked())).into_element());
        }
        if old.get() {
            rows.extend(older.into_iter().map(|r| one_device(r, &me, now, why).into_element()));
        }
        Some(view().gap(px(6.0)).child(rows))
    });
    view()
        .gap(px(12.0))
        .child(text(move || SharedString::from(read(standing))).text_size(px(13.5)))
        .child(holding())
        .child(against())
        .child(heading("Your devices"))
        .child(list)
        .child(says(why, true))
        .child(hint("Removing one takes only its line here: it comes back the next time Roostr runs on it."))
        .child(where_it_lives())
}

/// What this device holds and how its sync stands.
fn standing(s: &State) -> String {
    let status = &s.store.status;
    let replica = roostr_core::lite::lite(s).is_some();
    let state = match status.phase {
        SyncPhase::Error => format!("Sync error: {}", status.detail.as_deref().unwrap_or("unknown")),
        _ => match sync_progress(status) {
            Some(progress) => progress_text(&progress),
            None if !replica => "This computer holds your whole account.".to_owned(),
            None if status.lite.is_some() => "Part of your account is here; the rest comes as you open it.".to_owned(),
            None if status.phase == SyncPhase::Idle => "Not connected to a relay.".to_owned(),
            None if status.bootstrapped => "Everything is here and up to date.".to_owned(),
            None => "Syncing…".to_owned(),
        },
    };
    match status.pending.filter(|n| *n > 0) {
        Some(n) => format!("{state} {n} change{} not sent yet.", if n == 1 { "" } else { "s" }),
        None => state,
    }
}

/// A device that can hold part or all of the account chooses which, told how much it holds and
/// what all of it would take.
fn holding() -> impl IntoElement {
    let why = signal(String::new());
    let small = computed(|| read(|s| roostr_core::lite::lite(s).map(|_| roostr_core::lite::status(s).is_some())));
    let size = signal(None::<VaultEstimate>);
    if let Some(copy) = peek(roostr_core::lite::lite) {
        let asked = act(|s| s.rt.background(async move { copy.estimate().await }));
        spawn(async move {
            match asked.await {
                Ok(estimate) => size.set(Some(estimate)),
                Err(error) => log::warn!("how much this device holds: {error:#}"),
            }
        });
    }
    let asking = signal(false);
    dynamic(move || {
        Some(match small.get()? {
            true => view()
                .gap(px(8.0))
                .child(hint(move || SharedString::from(size.with(|e| lite_ui::percent_text(e.as_ref())))))
                .child(when(move || asking.get(), move || {
                    let lines = move || size.with(|e| e.as_ref().map(lite_ui::estimate_lines)).unwrap_or_else(|| vec!["Finding out what it takes…".to_owned()]);
                    view()
                        .gap(px(4.0))
                        .p(px(12.0))
                        .rounded(px(9.0))
                        .border_1()
                        .border_color(|| theme().border)
                        .child(each(lines, Clone::clone, |line, _| hint(move || SharedString::from(line.get()))))
                        .child(
                            line()
                                .mt(px(6.0))
                                .child(quiet("Download everything", move || {
                                    asking.set(false);
                                    act(lite_ui::sync_fully);
                                }))
                                .child(quiet("Not now", move || asking.set(false))),
                        )
                })
                .otherwise(move || quiet("Keep everything on this device", move || asking.set(true))))
                .into_element(),
            false if cfg!(any(target_family = "wasm", target_os = "ios")) => view()
                .gap(px(8.0))
                .child(sure("Keep only what I open", "Drop the copy here and start light?", move || {
                    act(|s| {
                        lite_ui::switch_to_lite(s, move |result, _| {
                            if let Err(error) = result {
                                why.set(error);
                            }
                        })
                    });
                }))
                .child(says(why, true))
                .into_element(),
            false => view().into_element(),
        })
    })
}

/// A device with a whole copy of its own can be held against a computer's: asked over the relay.
fn against() -> impl IntoElement {
    let own = computed(|| read(|s| roostr_core::account::account(s).is_some() && roostr_core::lite::status(s).is_none()));
    let said = signal(String::new());
    let busy = signal(false);
    let ask = move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        said.set("Asking your computer…".to_owned());
        let (account, backend, relays) = peek(|s| {
            let relays = s.store.settings.as_ref().map(|s| s.relays.clone()).unwrap_or_default();
            (roostr_core::account::account(s), s.store.backend(), relays)
        });
        spawn(async move {
            let compared = async {
                let (nsec, _) = account.ok_or_else(|| anyhow::anyhow!("This device has no key."))?.export_key()?;
                let remote = Remote::connect(roostr_nostr::Keys::parse(&nsec).map_err(|e| anyhow::anyhow!("{e}"))?, &relays)?;
                let Some(host) = remote.find_host(None, FIND_TIMEOUT).await else {
                    return Ok("No computer answered. Is Roostr running on one?".to_owned());
                };
                let there = DaemonApi::over(remote);
                let there = act(|s| s.rt.background(async move { there.objects().await })).await?;
                let here = act(|s| s.rt.background(async move { backend.objects().await })).await?;
                anyhow::Ok(compare(&here, &there).said(&host.host))
            };
            said.set(compared.await.unwrap_or_else(|error| error.to_string()));
            busy.set(false);
        });
    };
    when(move || own.get(), move || {
        view().gap(px(8.0)).child(quiet("Compare with my computer", ask)).child(says(said, false))
    })
}

fn one_device(record: DeviceRecord, me: &str, now: i64, why: Signal<String>) -> impl IntoElement {
    let naming = signal(None::<String>);
    let draft = signal(record.name.clone());
    let mine = record.device_id() == me;
    let id: Rc<str> = record.id.as_str().into();
    let about = format!(
        "{}{} · seen {}",
        if mine { "This device · " } else { "" },
        if record.lite { format!("{}% held", record.percent) } else { "holds everything".to_owned() },
        devices::last_seen_text(now, record.last_seen)
    );
    let finish = move |task: roostr_rt::Task<anyhow::Result<roostr_core::JsonMap>>| {
        spawn(async move {
            if let Err(error) = task.await {
                why.set(error.to_string());
            }
        });
    };
    let (named, gone, name) = (id.clone(), id, record.name.clone());
    let rename = move |to: String| {
        if !to.is_empty() {
            finish(act(|s| devices::rename(&named, &to, s)));
            naming.set(None);
        }
    };
    let first = record.name;
    view().p(px(10.0)).gap(px(6.0)).rounded(px(9.0)).border_1().border_color(|| theme().border).child(
        line()
            .child(
                view()
                    .flex_1()
                    .min_w(px(160.0))
                    .child(when(move || naming.with(Option::is_some), {
                        move || field(draft, "Device name", rename.clone()).auto_focus(true)
                    }).otherwise(move || text(name.clone()).text_size(px(13.5))))
                    .child(hint(about)),
            )
            .child(quiet("Rename", move || {
                draft.set(first.clone());
                naming.set(naming.with_untracked(Option::is_none).then(String::new));
            }))
            .child(sure("Remove", "Remove?", move || finish(act(|s| devices::remove(&gone, s))))),
    )
}

/// Whether this app shows the Roostr on this computer or keeps its own copy.
fn where_it_lives() -> impl IntoElement {
    if cfg!(target_os = "ios") || peek(|s| mode::remote(s).is_some() || s.get::<roostr_core::launch::Embedded>().is_some()) {
        return view().into_element();
    }
    let (to, name, about) = match peek(mode::current) {
        Mode::Replica => (Mode::Daemon, "Use the Roostr on this computer", "This app keeps its own copy of your account."),
        Mode::Daemon => (Mode::Replica, "Keep a copy in this app instead", "This app shows the Roostr running on this computer."),
    };
    view()
        .gap(px(8.0))
        .child(heading("Where it lives"))
        .child(hint(about))
        .child(sure(name, "Switch and start again?", move || live_in(to)))
        .into_element()
}

/// Starts the app again over the computer's Roostr or its own copy, and keeps to it.
pub(crate) fn live_in(to: Mode) {
    // True when it started again in the other mode: this one ends.
    if mode::switch(to) {
        std::process::exit(0);
    }
}

fn relays() -> impl IntoElement {
    let kept = signal(peek(|s| s.store.settings.as_ref().map(|s| s.relays.clone()).unwrap_or_default()));
    let why = signal(String::new());
    let draft = signal(String::new());
    let save = move |next: Vec<String>| {
        let asked = act(|s| api::settings::set_relays(&next, s));
        spawn(async move {
            match asked.await {
                Ok(_) => {
                    act(|s| {
                        if let Some(settings) = s.store.settings.as_mut() {
                            settings.relays = next.clone();
                        }
                    });
                    kept.set(next);
                    why.set(String::new());
                }
                Err(error) => why.set(error.to_string()),
            }
        });
    };
    let flip = move |url: String| {
        let mut next = kept.get_untracked();
        match next.iter().position(|r| *r == url) {
            Some(at) => {
                next.remove(at);
            }
            None => next.push(url),
        }
        save(next);
    };
    let add = move |typed: String| {
        if typed.is_empty() {
            return;
        }
        let url = if typed.contains("://") { typed } else { format!("wss://{typed}") };
        draft.set(String::new());
        if kept.with_untracked(|k| !k.contains(&url)) {
            flip(url);
        }
    };
    let rows = dynamic(move || {
        let kept = kept.get();
        let mut all: Vec<(String, String)> = KNOWN_RELAYS.iter().map(|(u, n)| ((*u).to_owned(), (*n).to_owned())).collect();
        all.extend(kept.iter().filter(|r| !KNOWN_RELAYS.iter().any(|k| k.0 == *r)).map(|r| (r.clone(), "Added by you".to_owned())));
        let rows: Vec<AnyElement> = all
            .into_iter()
            .map(|(url, about)| {
                let on = kept.contains(&url);
                let of = url.clone();
                line()
                    .child(quiet(if on { "On" } else { "Off" }, move || flip(of.clone())).w(px(52.0)).border_1().border_color(move || if on { theme().primary } else { theme().muted }))
                    .child(view().child(text(url).text_size(px(13.0))).child(hint(about)))
                    .into_element()
            })
            .collect();
        Some(view().gap(px(8.0)).child(rows))
    });
    view()
        .gap(px(12.0))
        .child(hint("Relays pass your changes between your devices. They hold only encrypted data. With none on, nothing syncs."))
        .child(rows)
        .child(
            line()
                .child(field(draft, "wss://…", add).flex_1().min_w(px(200.0)))
                .child(quiet("Add", move || add(draft.with_untracked(|d| d.trim().to_owned())))),
        )
        .child(says(why, true))
}

fn unpaired() -> bool {
    peek(|s| s.harness.is_none())
}

fn plan() -> impl IntoElement {
    if unpaired() {
        return hint("Open Settings on a computer that runs Roostr: Claude's sign-in opens in the browser there.").into_element();
    }
    let status = signal(None::<PlanStatus>);
    let machines = signal(Vec::<MachineRow>::new());
    let server = signal(String::new());
    let busy = signal(false);
    let why = signal(String::new());
    let code = signal(String::new());
    let call = move |path: &'static str, body: Option<Json>| async move {
        let asked = act(|s| match body {
            Some(body) => local::post::<PlanStatus>(path, body, s),
            None => local::get::<PlanStatus>(path, s),
        });
        match asked.await.map_err(|e| with_status(e, |code| format!("Claude plan: {code}"))) {
            Ok(plan) => {
                if server.with_untracked(String::is_empty) {
                    server.set(if plan.served_by.is_empty() { plan.this_computer.clone() } else { plan.served_by.clone() });
                }
                status.set(Some(plan));
                why.set(String::new());
            }
            Err(error) => why.set(error.to_string()),
        }
    };
    spawn(async move {
        call("/claude-plan", None).await;
        let found = peek(fetch_machines).await;
        machines.set(found.map(|(_, m)| m).unwrap_or_default());
        // A sign-in is followed until its window is done.
        loop {
            timer(PLAN_POLL).await;
            if status.with_untracked(|s| s.as_ref().is_some_and(|s| s.signing_in)) {
                call("/claude-plan", None).await;
            }
        }
    });
    let run = move |path: &'static str, body: Option<Json>| {
        if !busy.get_untracked() {
            busy.set(true);
            spawn(async move {
                call(path, body).await;
                busy.set(false);
            });
        }
    };
    let start = move || run("/claude-plan/start", Some(json!({ "servedBy": server.get_untracked() })));
    let finish = move |typed: String| {
        if !typed.is_empty() {
            code.set(String::new());
            run("/claude-plan/code", Some(json!({ "code": typed })));
        }
    };
    let named = move |id: &str| machines.with(|m| if id.is_empty() { "this computer".to_owned() } else { machine_name(m, id) });
    let open = signal(false);
    let shown = dynamic(move || {
        let Some(plan) = status.get() else { return Some(hint("Checking…").into_element()) };
        let signed = !plan.account.is_empty();
        let mut out: Vec<AnyElement> = Vec::new();
        if signed {
            out.push(text(format!("Signed in as {}", plan.account)).text_size(px(13.5)).into_element());
        }
        if plan.signing_in {
            let at = named(&plan.this_computer);
            out.push(hint(format!("Sign in to Claude in the browser that opened on {at}, and press Authorize. If it shows a code, paste it here.")).into_element());
            out.push(line().child(quiet("Open it again", start)).child(quiet("Cancel", move || run("/claude-plan/cancel", None))).into_element());
        } else {
            let again = if signed { "Sign in again" } else { "Sign in with Claude" };
            let mut row = line().child(quiet(again, start));
            if signed {
                row = row.child(sure("Sign out", "Sign out of Claude?", move || run("/claude-plan/signout", None)));
            }
            out.push(row.into_element());
        }
        if plan.signing_in || !plan.sign_in_error.is_empty() {
            out.push(
                line()
                    .child(field(code, "Code from claude.ai", finish).flex_1().min_w(px(200.0)))
                    .child(quiet("Finish", move || finish(code.with_untracked(|c| c.trim().to_owned()))))
                    .into_element(),
            );
        }
        if !plan.sign_in_error.is_empty() {
            out.push(text(plan.sign_in_error.clone()).text_size(px(12.5)).text_color(|| theme().destructive).into_element());
        }
        let here = plan.this_computer.clone();
        let sign = view().px(px(12.0)).py(px(6.0)).rounded(px(7.0)).bg(|| theme().muted).child(
            text(move || SharedString::from(format!("{} ▾", named(&server.get())))).text_size(px(13.0)),
        );
        let menu = move || {
            let here = here.clone();
            let all = move |q: &str| {
                machines.with(|m| {
                    m.iter()
                        .filter(|m| m.name.to_lowercase().contains(q))
                        .map(|m| Pick {
                            id: m.machine_id.clone(),
                            icon: "🖥️".to_owned(),
                            name: format!("{}{}", m.name, if m.machine_id == here { " (this computer)" } else { "" }),
                            color: None,
                            chosen: server.with(|s| *s == m.machine_id),
                        })
                        .collect()
                })
            };
            picks(
                all,
                move |p: Pick| {
                    open.set(false);
                    server.set(p.id.clone());
                    if signed {
                        run("/claude-plan/serve", Some(json!({ "machine": p.id })));
                    }
                },
                None,
            )
        };
        out.push(heading("Kept fresh by").into_element());
        out.push(popped(open, sign, menu).into_element());
        out.push(hint("One computer that is always on renews it for every space.").into_element());
        if signed {
            out.push(heading("Spaces").into_element());
            for space in &plan.spaces {
                let how = match (space.status.as_str(), space.auth.as_str()) {
                    ("active", "plan") => "on the plan",
                    ("active", _) => "on its API key",
                    _ => "not working",
                };
                let trouble = if space.error.is_empty() { String::new() } else { format!(": {}", space.error) };
                out.push(line().child(text(space.name.clone()).text_size(px(13.0)).flex_1()).child(hint(format!("{how}{trouble}"))).into_element());
            }
        }
        Some(view().gap(px(10.0)).child(out).into_element())
    });
    view()
        .gap(px(12.0))
        .child(hint("Agents in every space you own run on your Claude plan while it works, and on the space's API key otherwise."))
        .child(shown)
        .child(says(why, true))
        .into_element()
}

fn openai_key() -> impl IntoElement {
    let status = signal(None::<openai::KeyStatus>);
    let state = signal(String::new());
    let why = signal(String::new());
    let busy = signal(false);
    let draft = signal(String::new());
    let load = move || {
        let asked = act(openai::load);
        spawn(async move {
            match asked.await {
                Ok(found) => status.set(Some(found)),
                Err(error) => why.set(format!("{error:#}")),
            }
        });
    };
    load();
    let write = move |key: String, done: String| async move {
        match act(|s| openai::write(s, key)).await {
            Ok(_) => {
                draft.set(String::new());
                state.set(done);
            }
            Err(error) => why.set(format!("{error:#}")),
        }
        busy.set(false);
        load();
    };
    let save = move |key: String| {
        if key.is_empty() || busy.get_untracked() {
            return;
        }
        busy.set(true);
        why.set(String::new());
        state.set("Checking the key…".to_owned());
        spawn(async move {
            let done = match peek(|s| openai::check(s, &key)).await {
                Check::Works => "Saved".to_owned(),
                Check::Unchecked(why) => format!("Saved, not checked: {why}"),
                Check::Refused => {
                    busy.set(false);
                    state.set(String::new());
                    return why.set("OpenAI refused this key.".to_owned());
                }
            };
            write(key, done).await;
        });
    };
    let has = move || status.with(|s| s.as_ref().is_some_and(|s| s.saved > 0));
    view()
        .gap(px(12.0))
        .child(hint("One key for every space you own. Voice in search and cover pictures use it."))
        .child(text(move || SharedString::from(status.with(|s| s.as_ref().map_or_else(|| "Checking…".to_owned(), openai::status_line)))).text_size(px(13.5)))
        .child(
            line()
                .child(field(draft, "sk-…", save).masked(true).flex_1().min_w(px(200.0)))
                .child(quiet("Save", move || save(draft.with_untracked(|d| d.trim().to_owned()))))
                .child(when(has, move || {
                    sure("Remove", "Remove it everywhere?", move || {
                        if !busy.get_untracked() {
                            busy.set(true);
                            spawn(write(String::new(), "Removed".to_owned()));
                        }
                    })
                })),
        )
        .child(says(state, false))
        .child(says(why, true))
}

fn kimi() -> impl IntoElement {
    if unpaired() {
        return hint("Open Settings on a computer that runs Roostr: this key belongs to one computer.").into_element();
    }
    let status = signal(None::<AgentAuth>);
    let why = signal(String::new());
    let draft = signal(String::new());
    let load = move || {
        let asked = peek(|s| local::get::<AgentAuth>("/auth/status", s));
        spawn(async move {
            match asked.await.map_err(|e| with_status(e, |code| format!("Agent keys: {code}"))) {
                Ok(found) => status.set(Some(found)),
                Err(error) => why.set(error.to_string()),
            }
        });
    };
    load();
    let save = move |key: String| {
        let asked = peek(|s| local::post::<Json>("/auth/key", json!({ "provider": "kimi", "key": key }), s));
        spawn(async move {
            match asked.await.map_err(|e| with_status(e, |code| format!("The key wasn't saved: {code}"))) {
                Ok(_) => {
                    draft.set(String::new());
                    load();
                }
                Err(error) => why.set(error.to_string()),
            }
        });
    };
    let set = computed(move || status.with(|s| s.as_ref().filter(|s| s.kimi.mode == "api_key").map(|s| s.kimi.masked.clone().unwrap_or_default())));
    view()
        .gap(px(12.0))
        .child(hint("A Kimi (Moonshot) key for this computer only, for agents that list no credential of their own."))
        .child(dynamic(move || {
            Some(match set.get() {
                Some(masked) => line()
                    .child(text(format!("Set: {masked}")).text_size(px(13.0)))
                    .child(sure("Clear", "Clear it?", move || save(String::new())))
                    .into_element(),
                None => line()
                    .child(field(draft, "sk-…", move |t| if !t.is_empty() { save(t) }).masked(true).flex_1().min_w(px(200.0)))
                    .child(quiet("Save", move || {
                        let key = draft.with_untracked(|d| d.trim().to_owned());
                        if !key.is_empty() {
                            save(key);
                        }
                    }))
                    .into_element(),
            })
        }))
        .child(says(why, true))
        .into_element()
}

/// The words added to the spelling: seen, and taken out again.
fn dictionary() -> impl IntoElement {
    let words = computed(|| {
        let mut words: Vec<String> = read(|s| s.ui.get(WORDS)).unwrap_or_default();
        words.sort();
        words.dedup();
        words
    });
    let remove = move |word: &str| {
        let kept: Vec<String> = words.get_untracked().into_iter().filter(|w| w != word).collect();
        act(|s| s.ui.set(WORDS, &kept));
    };
    view()
        .gap(px(12.0))
        .child(hint("Words you added to the spelling on this device. One taken out is marked as wrong again."))
        .child(when(move || words.with(Vec::is_empty), || hint("No words added yet.")))
        .child(line().child(each(words, Clone::clone, move |word, _| {
            let (shown, gone) = (word.get_untracked(), word.get_untracked());
            view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .pl(px(11.0))
                .pr(px(3.0))
                .h(px(30.0))
                .rounded(px(15.0))
                .bg(|| theme().muted)
                .child(text(shown).text_size(px(13.0)))
                .child(
                    button()
                        .size(px(22.0))
                        .items_center()
                        .justify_center()
                        .accessibility_label(format!("Remove {gone}"))
                        .on_press(move || remove(&gone))
                        .child(text("×").text_color(|| theme().muted_foreground)),
                )
        })))
}

fn export() -> impl IntoElement {
    let state = signal(String::new());
    let busy = signal(false);
    let run = move |format: ExportFormat| {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        state.set("Reading everything…".to_owned());
        let (tell, mut told) = futures::channel::mpsc::unbounded::<(usize, usize)>();
        let done = act(|s| {
            let backend = s.store.backend();
            s.rt.background(export_all(backend, format, move |at, of| {
                let _ = tell.unbounded_send((at, of));
            }))
        });
        spawn(async move {
            while let Some((at, of)) = told.next().await {
                state.set(format!("{at} of {of}…"));
            }
            state.set(match done.await {
                Ok(n) => format!("{n} objects are in {}.", if io::WEB { "your downloads" } else { "your Downloads folder" }),
                Err(error) => error.to_string(),
            });
            busy.set(false);
        });
    };
    view()
        .gap(px(12.0))
        .child(hint("Everything in your spaces as one zip, a file for each object. Nothing leaves this device."))
        .child(line().child(quiet("As Markdown", move || run(ExportFormat::Markdown))).child(quiet("As JSON", move || run(ExportFormat::Json))))
        .child(says(state, false))
}
