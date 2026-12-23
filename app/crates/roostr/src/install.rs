//! What to do while no computer runs Roostr for this account: agents, recurring work and logins
//! all live on one.

use std::time::Duration;

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::serving::fetch_machines;

use crate::live::{peek, read};
use crate::settings::{hint, says};
use crate::shell::tool;

/// A computer that just started shows up within seconds: looked for this often.
const LOOK: Duration = Duration::from_secs(5);

/// Hidden for now, until the app starts again.
#[derive(Clone, Copy, Default)]
struct Hidden(bool);

/// How to install a computer, while the account has none; nothing at all otherwise.
pub(crate) fn card() -> impl IntoElement {
    // `None` until the first answer.
    let machines = signal(None::<usize>);
    let why = signal(String::new());
    spawn(async move {
        loop {
            match peek(fetch_machines).await {
                Ok((_, all)) => {
                    machines.set(Some(all.len()));
                    why.set(String::new());
                }
                Err(error) => why.set(error.to_string()),
            }
            timer(LOOK).await;
        }
    });
    let hidden = global::<Hidden>();
    when(move || machines.get() == Some(0) && !hidden.get().0, move || steps(why, move || hidden.set(Hidden(true))))
}

fn steps(why: Signal<String>, hide: impl Fn() + 'static) -> impl IntoElement {
    let step = |n: &'static str, line: &'static str| {
        view().flex_row().gap(px(8.0)).child(hint(n)).child(view().flex_1().min_w(px(0.0)).child(hint(line)))
    };
    view()
        .test_id("install")
        .max_w(px(560.0))
        .gap(px(10.0))
        .p(px(16.0))
        .rounded(px(12.0))
        .border_1()
        .border_color(|| theme().border)
        .bg(|| theme().card)
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(10.0))
                .child(text("🖥️").text_size(px(20.0)))
                .child(text("Install a computer").text_size(px(15.0)).font_weight(FontWeight::SEMIBOLD).flex_1())
                .child(tool("×", "Hide for now", hide)),
        )
        .child(hint("Agents run on a computer you own. It answers chats, does recurring work and holds the logins. Until there is one, this space only keeps things."))
        .child(step("1.", "On that computer, install Roostr, then run “bun run service install” in its harness folder. It then starts by itself."))
        .child(step("2.", "Sign it in with your own key, so it joins your spaces instead of making new ones."))
        .child(step("3.", "It shows up here within seconds. Then choose it as “Served by” on each agent."))
        .child(
            view()
                .flex_row()
                .items_center()
                .gap(px(8.0))
                .child(view().size(px(8.0)).rounded(px(4.0)).bg(|| theme().primary).animate_pulse())
                .child(hint("Waiting for a computer to appear…")),
        )
        .child(when(|| read(|s| s.harness.is_some()), || {
            hint("Roostr's store runs on this computer, but its harness does not: start that too.")
        }))
        .child(says(why, true))
}
