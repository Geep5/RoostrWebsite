//! A link to join a space (`/j#…`): it names the space and its owner, and holds no key. Asking
//! sends the owner this account's public key; the space comes once they let it in.

use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::invite::{SpaceJoinLink, ask as send, blob_in, can_ask, decode_join_link};

use crate::gate::{card, framed, note, wide, wrong};
use crate::live::{act, computed, peek, read};
use crate::settings::quiet;
use crate::tips;

/// The link being looked at, over whatever else the app shows.
#[derive(Default)]
struct Link {
    blob: Option<String>,
    /// The person went to sign in from its page, which steps aside until they have.
    signing_in: bool,
}

/// Shows the page of link `blob`.
pub(crate) fn ask(s: &mut State, blob: String) {
    s.put(Link { blob: Some(blob), signing_in: false });
}

/// Whether a link is being looked at.
pub(crate) fn asked(s: &State) -> bool {
    s.get::<Link>().is_some_and(|l| l.blob.is_some() && !(l.signing_in && crate::gate::no_account(s)))
}

/// Closes the link's page.
pub(crate) fn leave(s: &mut State) {
    s.put(Link::default());
}

fn close() {
    act(|s| {
        leave(s);
        #[cfg(target_family = "wasm")]
        crate::boot::name_shown(s);
    });
}

/// The join link in what was typed.
pub(crate) fn link_in(text: &str) -> Option<(String, SpaceJoinLink)> {
    let blob = blob_in(text)?;
    Some((blob.to_owned(), decode_join_link(blob)?))
}

pub(crate) fn called(link: &SpaceJoinLink) -> String {
    link.name.clone().filter(|n| !n.is_empty()).unwrap_or_else(|| "a shared space".to_owned())
}

/// The link's page: who owns the space, and asking to be let in.
pub(crate) fn page() -> impl IntoElement {
    let blob = computed(|| read(|s| s.get::<Link>().and_then(|l| l.blob.clone()).unwrap_or_default()));
    framed(dynamic(move || {
        Some(match decode_join_link(&blob.get()) {
            Some(link) => untracked(|| request(link)).into_element(),
            None => card("This link doesn't work")
                .child(note("It is damaged or not whole. Ask for it again."))
                .child(quiet("Close", close).self_center())
                .into_element(),
        })
    }))
}

fn request(link: SpaceJoinLink) -> impl IntoElement {
    let sent = signal(false);
    let busy = signal(false);
    let why = signal(String::new());
    let name = called(&link);
    let owner = link.owner.clone();
    let short: String = owner.chars().take(20).collect();
    let relays = link.relays.join(", ");
    let ask = std::rc::Rc::new(move || {
        if busy.get_untracked() {
            return;
        }
        busy.set(true);
        why.set(String::new());
        let asked = peek(|s| send(&link, s));
        spawn(async move {
            match asked.await {
                Ok(()) => sent.set(true),
                Err(error) => why.set(error.to_string()),
            }
            busy.set(false);
        });
    });
    let title = name.clone();
    when(move || sent.get(), move || {
        card("Asked to join")
            .child(note(format!("The owner of {title} sees it in the space's settings. The space comes here once they let you in.")))
            .child(quiet("Open Roostr", close).self_center())
    })
    .otherwise(move || {
        let (ask, owner) = (ask.clone(), owner.clone());
        let head = card("Join a space")
            .child(text(name.clone()).self_center().text_center().text_size(px(17.0)).font_weight(FontWeight::SEMIBOLD))
            .child(
                view()
                    .self_center()
                    .tooltip(tips::says(move || owner.clone()))
                    .child(note(format!("Its owner is {short}…"))),
            )
            .child((!relays.is_empty()).then(|| note(format!("Asked over {relays}"))))
            .child(note("The owner lets each person in. The link alone opens nothing."));
        head.child(when(|| read(can_ask), {
            move || {
                let ask = ask.clone();
                wide(
                    move || SharedString::from(if busy.get() { "Asking…" } else { "Ask to join" }),
                    true,
                    move || !busy.get(),
                    ask,
                )
            }
        })
        .otherwise(sign_in))
        .child(wrong(why))
        .child(quiet("Not now", close).self_center())
    })
    .into_element()
}

/// Asking needs an account.
fn sign_in() -> impl IntoElement {
    when(|| read(crate::gate::no_account), || {
        wide("Sign in first", true, || true, std::rc::Rc::new(|| act(|s| s.slot::<Link>().signing_in = true)))
    })
    .otherwise(|| {
        note("This app can't ask by itself. Open the link on a computer that runs Roostr, or on your phone.")
    })
}
