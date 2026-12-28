//! Finder's panel: a chat that gets what you say to the right page or agent. What it does is in
//! `roostr-finder`; this shows it, beside the rail or, on a phone, from the bottom.

use nsh_base::theme;
use nsh_core::keymap::When;
use nsh_core::prelude::*;
use roostr_core::objects::object_icon;
use roostr_finder::{Choice, Kind, Shown, Stage, choose, is_open, new_chat, set_open, shown, voice};

use crate::motion::button;
use crate::chat::chat_over;
use crate::live::{act, computed, peek, read};
use crate::settings::{hint, quiet};
use crate::shell::{icon, is_phone, tool};

/// Opens Finder on a new chat, or closes it.
pub(crate) fn toggle() {
    act(|s| set_open(s, !is_open(s)));
}

/// Finder over the window, while it is open. The page behind stays usable: Finder opens pages.
pub(crate) fn finder() -> impl IntoElement {
    on_key_with(crate::tips::keys_of("Finder"), KeyOptions { when: When::Always, ..Default::default() }, |_| toggle());
    when(|| read(is_open), || {
        let phone = computed(is_phone);
        let tall = move || match phone.get() {
            // Over the keyboard, and never past the top.
            true => (window().height * 0.72).min(window().height - keyboard_height() - px(50.0)),
            false => px(540.0).min(window().height - px(44.0)),
        };
        view()
            .test_id("finder")
            .absolute()
            .left(move || px(if phone.get() { 0.0 } else { crate::shell::rail_ends() + 8.0 }))
            .bottom(move || if phone.get() { keyboard_height() } else { px(6.0) })
            .w(move || if phone.get() { window().width } else { px(380.0) })
            .h(tall)
            .rounded(px(14.0))
            .overflow_hidden()
            .bg(|| theme().background)
            .border_1()
            .border_color(|| theme().border)
            .shadow_lg()
            .child(panel())
    })
}

fn panel() -> impl IntoElement {
    let now = computed(|| read(shown));
    let stage = computed(move || now.with(|n| n.as_ref().map(|n| n.stage.clone())));
    let title = move || SharedString::from(now.with(|n| n.as_ref().map(|n| n.title.clone())).unwrap_or_default());
    let head = view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .pl(px(14.0))
        .pr(px(8.0))
        .py(px(8.0))
        .border_b_1()
        .border_color(|| theme().border)
        .child(text("🧭").text_size(px(16.0)))
        .child(text(title).text_size(px(14.0)).font_weight(FontWeight::SEMIBOLD).number_of_lines(1).flex_1())
        .child(talk(now))
        .child(tool("＋", "New Finder chat", || act(new_chat)))
        .child(tool("×", "Close Finder", toggle));
    view().flex_1().min_h(px(0.0)).child(head).child(dynamic(move || {
        let stage = stage.get()?;
        Some(untracked(|| match stage {
            Stage::Starting => view().p(px(14.0)).child(hint("Starting…")).into_element(),
            Stage::Failed(why) => view()
                .p(px(14.0))
                .gap(px(10.0))
                .child(bad(format!("Finder couldn't start: {why}")))
                .child(quiet("Try again", || act(new_chat)))
                .into_element(),
            Stage::Open(chat) => view()
                .flex_1()
                .min_h(px(0.0))
                .when(is_phone() && keyboard_height() == px(0.0), |v| v.pb_safe_area())
                .child(chat_over(chat, "Ask Finder…", answers(now)))
                .into_element(),
        }))
    }))
}

fn bad(line: impl IntoReactive<SharedString>) -> impl IntoElement {
    text(line).text_size(px(13.0)).text_color(|| theme().destructive)
}

/// Hold to talk: the voice hears you while it is down.
fn talk(now: Memo<Option<Shown>>) -> impl IntoElement {
    let is = move |f: fn(&Shown) -> bool| now.with(|n| n.as_ref().is_some_and(f));
    view()
        .size(px(36.0))
        .items_center()
        .justify_center()
        .rounded(px(18.0))
        .bg(move || match () {
            _ if is(|n| n.held) => theme().primary,
            _ if is(|n| !n.voice.is_empty()) => theme().accent,
            _ => theme().background,
        })
        .hover(|s| s.opacity(0.8))
        .role(AccessibilityRole::Button)
        .label("Hold to talk")
        .tooltip(crate::tips::tip("Hold to talk"))
        // Held until the finger lifts, wherever it slides meanwhile.
        .claim_touches(TouchClaim::on_start())
        .keep_touches(true)
        .on_responder_grant(|_: &ResponderEvent| act(voice::hold))
        .on_responder_release(|_: &ResponderEvent| act(voice::let_go))
        .on_responder_terminate(|_: &ResponderEvent| act(voice::let_go))
        .child(text("🎙").text_size(px(16.0)))
}

/// Between the messages and the composer: what went wrong, what the voice hears and says, and
/// the buttons Finder offers.
fn answers(now: Memo<Option<Shown>>) -> impl IntoElement {
    let of = move |f: fn(&Shown) -> String| computed(move || now.with(|n| n.as_ref().map(f)).unwrap_or_default());
    let trouble = of(|n| n.trouble.clone());
    let spoken = of(|n| n.voice.clone());
    let choices = computed(move || now.with(|n| n.as_ref().map(|n| n.choices.clone())).unwrap_or_default());
    view()
        .gap(px(6.0))
        .px(px(12.0))
        .child(when(move || trouble.with(|t| !t.is_empty()), move || bad(move || SharedString::from(trouble.get()))))
        .child(when(move || spoken.with(|t| !t.is_empty()), move || {
            text(move || SharedString::from(format!("🎙 {}", spoken.get()))).text_size(px(13.0)).text_color(|| theme().foreground)
        }))
        .child(when(move || now.with(|n| n.as_ref().is_some_and(|n| n.thinking)), || hint("Finding…")))
        .child(each(choices, |c| (c.id.clone(), c.name.clone()), |c, _| offered(c.get_untracked())))
}

/// A button Finder offers: a page as a card, a step as a pill.
fn offered(choice: Choice) -> impl IntoElement {
    let name = text(choice.name.clone()).text_size(px(13.5)).number_of_lines(1);
    let page = matches!(choice.kind, Kind::Page | Kind::New | Kind::Open);
    let yes = choice.kind == Kind::Do;
    let sign = (page && choice.kind != Kind::New || !choice.icon.is_empty()).then(|| {
        let sign = peek(|s| object_icon(&s.store, &choice.icon, &choice.type_key, s.nav.space()));
        icon(move || (sign.clone(), String::new()), 18.0)
    });
    let kind = page.then(|| hint(choice.type_name()));
    button()
        .flex_row()
        .items_center()
        .gap(px(8.0))
        .px(px(12.0))
        .py(px(8.0))
        .rounded(px(10.0))
        .when(!page, |b| b.self_start())
        .bg(move || if yes { theme().primary } else { theme().muted })
        .hover(|s| s.opacity(0.85))
        .accessibility_label(choice.name.clone())
        .on_press(move || act(|s| choose(s, &choice)))
        .child(sign)
        .child(match (page, yes) {
            (true, _) => name.flex_1(),
            (_, true) => name.text_color(|| theme().primary_foreground),
            _ => name,
        })
        .child(kind)
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;
    use std::time::Duration;

    use nsh_core::element::desktop::window as app_window;
    use nsh_core::platform::Os;
    use nsh_engine::{EngineConfig, Root};
    use nsh_testing::{Headless, TouchAction, TouchPointer};
    use roostr_finder::fake::Vault;

    use super::*;

    /// The vault the next [`Stage`] opens.
    static VAULT: Mutex<Option<Vault>> = Mutex::new(None);

    /// The whole window over a vault in memory.
    #[component]
    fn Window() -> impl IntoElement {
        let mut s = VAULT.lock().unwrap().take().expect("a vault").state();
        crate::boot::register(&mut s, None);
        crate::live::start(s);
        app_window().id("main").content(crate::shell::shell)
    }

    fn app(vault: &Vault, wide: f32, os: Os) -> Headless {
        *VAULT.lock().unwrap() = Some(vault.clone());
        let mut config = EngineConfig { viewport: size(px(wide), px(800.0)), ..EngineConfig::new(Root::of::<Window>()) };
        config.environment.os = os;
        Headless::start(config).unwrap()
    }

    const SOON: Duration = Duration::from_secs(10);

    /// One finger on the talk button.
    fn finger(app: &mut Headless, does: TouchAction) {
        app.touch(&[TouchPointer::new(1, vec![does])]).unwrap();
    }

    #[test]
    fn finder_opens_beside_the_rail_and_on_the_phone_and_does_what_is_asked() {
        let vault = Vault::new();
        let mut app = app(&vault, 1400.0, Os::MacOs);
        app.wait_for_within("label:Finder", SOON).unwrap();
        app.press("label:Finder").unwrap();
        app.wait_for_within("Finder · Personal", SOON).unwrap();
        app.wait_for_within("No messages yet.", SOON).unwrap();
        app.type_text("label:Message", "open the hunter overview").unwrap();
        app.press_keys(&["enter"]).unwrap();
        app.wait_for_within("id:finder >> label:Hunter Overview", SOON).unwrap();
        app.press("id:finder >> label:Hunter Overview").unwrap();
        let chat = vault.sessions()[0].clone();
        app.wait_until("the page is opened", SOON, |_| vault.chat(&chat).len() == 4).unwrap();
        // Holding with no key for the voice says so, and what to do.
        finger(&mut app, TouchAction::Down { target: "label:Hold to talk".to_owned(), position: None });
        app.wait_for_within("Voice needs your OpenAI API key: add it in Settings › OpenAI.", SOON).unwrap();
        finger(&mut app, TouchAction::Up);
        // The shortcut closes it, and the next opening is a new chat.
        app.press_keys(&["mod+j"]).unwrap();
        app.wait_for_gone("label:Hold to talk", SOON).unwrap();
        app.press_keys(&["mod+j"]).unwrap();
        app.wait_for_within("No messages yet.", SOON).unwrap();
        assert_eq!(vault.sessions().len(), 2);
        drop(app);

        let vault = Vault::new();
        vault.refuse(Some("the disk is full"));
        let mut app = self::app(&vault, 390.0, Os::MacOs);
        app.wait_for_within("label:Finder", SOON).unwrap();
        app.press("label:Finder").unwrap();
        app.wait_for_within("Finder couldn't start: the disk is full", SOON).unwrap();
        vault.refuse(None);
        app.press("Try again").unwrap();
        app.wait_for_within("No messages yet.", SOON).unwrap();
    }
}
