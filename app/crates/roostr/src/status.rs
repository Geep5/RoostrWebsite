//! Whether a login or a computer's software works, and what a person can do about it here.

use std::rc::Rc;

use nsh_base::theme;
use nsh_core::prelude::*;
use roostr_core::State;
use roostr_core::create::this_machine_id;
use roostr_core::serving::{MachineRow, fetch_machines, machine_name, served_by_machine_id};
use roostr_core::types::{Fields, QueryRow, field_str};
use roostr_props::capability::{self as software, CapabilityRequest, OPEN_REQUEST, REQUEST_POLL};
use roostr_props::credentials::{
    self as login, CredentialRef, CredentialTarget, Progress, ReconnectPhase, action_gate, browser_login, check_says,
    connect_label, connecting_hint, credentials_for_error, linked_credential_ids,
};
use roostr_rt::Task;
use serde_json::json;

use crate::live::{act, computed, later, peek, read};
use crate::props::{plain, popped};
use crate::settings::{hint, line, quiet, says};
use crate::table::{one_line, open, pill};
use crate::shell::words;

/// Every computer, and the id of this one.
#[derive(PartialEq)]
struct Computers {
    rows: Vec<MachineRow>,
    here: String,
}

impl Computers {
    /// The id and name of the computer `fields` is served by; empty when none.
    fn serving(&self, fields: &Fields) -> (String, String) {
        let id = served_by_machine_id(fields, &self.rows);
        let name = if id.is_empty() { String::new() } else { machine_name(&self.rows, &id) };
        (id, name)
    }
}

/// The computers, once they are known.
fn computers() -> Signal<Option<Rc<Computers>>> {
    let known = signal(None);
    let (roster, here) = peek(|s| (fetch_machines(s), this_machine_id(s)));
    spawn(async move {
        let rows = roster.await.map(|(_, m)| m).unwrap_or_default();
        let here = here.await;
        known.set(Some(Rc::new(Computers { rows, here })));
    });
    known
}

/// Runs `task` whether or not its menu stays open, saying what went wrong.
fn run<T: 'static>(task: Task<anyhow::Result<T>>, busy: Signal<bool>, trouble: Signal<String>, done: impl Fn(T) + 'static) {
    busy.set(true);
    trouble.set(String::new());
    Owner::detached().run(|| {
        spawn(async move {
            match task.await {
                // Its menu, and so what `done` tells, can be gone by now.
                Ok(answer) if busy.try_set(false) => done(answer),
                Ok(_) => {}
                Err(why) => drop(trouble.try_set(why.to_string())),
            }
            busy.try_set(false);
        })
    });
}

fn toned(line: String, tone: &'static str) -> impl IntoElement {
    text(line).text_size(|| words(12.5)).line_height(px(19.0)).text_color(move || match tone {
        "error" => theme().destructive,
        "ok" => theme().foreground,
        _ => theme().muted_foreground,
    })
}

/// The Status of an object that has one a person can act on: a login or a computer's software.
pub(crate) fn status(id: &Rc<str>) -> Option<AnyElement> {
    let kind = peek(|s| s.store.object(id).map(|o| o.type_key.clone()))?;
    match kind.as_str() {
        "credential" => Some(login_status(id.clone()).into_element()),
        "capability" => Some(software_status(id.clone()).into_element()),
        _ => None,
    }
}

fn login_status(id: Rc<str>) -> impl IntoElement {
    let opened = signal(false);
    let of = id.clone();
    let now = computed(move || {
        read(|s| {
            s.store.object(&of).map(|o| {
                let (words, _, color) = login::credential_cell_badge(&o.id, &o.fields, s);
                (words, color)
            })
        })
    });
    let shown = dynamic(move || now.get().map(|(words, color)| pill(words, color)));
    popped(opened, shown, move || view().w(px(320.0)).p(px(12.0)).child(login_menu(id.clone(), false)))
}

/// A login's state and the buttons that change it; `named` when it is shown away from its page.
fn login_menu(id: Rc<str>, named: bool) -> impl IntoElement {
    let known = computers();
    let busy = signal(false);
    let trouble = signal(String::new());
    let asked = id.clone();
    later(move |s| {
        s.store.ensure_object(&asked);
        let Some(o) = s.store.object(&asked) else { return };
        // A sign-in or a Check started elsewhere is followed here too.
        if field_str(&o.fields, "status") == "connecting" {
            Progress::reconnect(s, &asked, true);
        }
        Progress::follow_check(s, &asked, &o.fields);
    });
    dynamic(move || {
        let known = known.get();
        let Some(o) = read(|s| s.store.object(&id)) else { return Some(hint("Loading…").into_element()) };
        let fields = &o.fields;
        let name = match field_str(fields, "name") {
            "" => "this login".to_owned(),
            n => n.to_owned(),
        };
        let words = login::credential_status_text(field_str(fields, "status"));
        let body = view().gap(px(8.0)).child(
            plain(if named { format!("{name} · {words}") } else { words }).font_weight(FontWeight::SEMIBOLD),
        );
        if o.type_key == "template" {
            return Some(body.child(hint("A template does not connect; each login made from it does.")).into_element());
        }
        let Some(known) = known else { return Some(body.into_element()) };
        let (served_by, computer) = known.serving(fields);
        let gate = action_gate(peek(|s| s.harness.is_some()), &known.here, &served_by, &computer, fields);
        let (phase, failed, waiting, checked) = read(|s| {
            let none = Progress::default();
            let p = s.get::<Progress>().unwrap_or(&none);
            let r = p.reconnect_state(&id);
            (
                r.map(|r| r.phase),
                r.map(|r| r.error.clone()).unwrap_or_default(),
                p.checking(&id, fields),
                check_says(p, &id, fields, &computer),
            )
        });
        let running = matches!(phase, Some(ReconnectPhase::Starting | ReconnectPhase::Waiting));
        let connects = gate.can_connect && login::can_connect(fields);

        let mut buttons = line();
        if connects {
            let of = id.clone();
            let label = connect_label(field_str(fields, "status"));
            buttons = buttons.child(quiet(label, move || act(|s| Progress::reconnect(s, &of, false))).disabled(running));
        }
        if gate.can_check {
            let (of, fields, here) = (id.clone(), fields.clone(), gate.check_here);
            let check = move || act(|s| Progress::check(s, &of, &fields, here, 0));
            buttons = buttons.child(quiet("Check now", check).disabled(waiting));
        }
        if connects && !named {
            let of = id.clone();
            let stop = move || {
                let task = peek(|s| login::run_action("disconnect", &of, s));
                let of = of.clone();
                run(task, busy, trouble, move |_| act(|s| login::changed(&of, s)));
            };
            buttons = buttons.child(quiet("Disconnect", stop).disabled(move || busy.get()));
        }
        if named {
            let of = id.to_string();
            buttons = buttons.child(quiet("Open", move || open(of.clone())));
        }
        let mut body = body.child(buttons);
        if browser_login(fields) {
            body = body.child(hint(format!("Roostr Ext brings {name}'s sign-in from Chrome: sign in there if it asks.")));
        } else if !gate.reason.is_empty() {
            body = body.child(hint(gate.reason.clone()));
        } else if !login::can_connect(fields) && named {
            body = body.child(hint(format!("{name} signs in with pasted keys. Open it to replace them.")));
        }
        body = match phase {
            Some(ReconnectPhase::Starting) => body.child(hint("Opening the sign-in on this computer…")),
            Some(ReconnectPhase::Failed) => body.child(toned(failed, "error")),
            Some(ReconnectPhase::Waiting) => {
                let hands_to = if known.here.is_empty() || known.here == served_by { "" } else { computer.as_str() };
                body.child(hint(connecting_hint(fields, if hands_to.is_empty() { &computer } else { "this computer" }, hands_to)))
            }
            _ => body,
        };
        if let Some((words, tone)) = checked {
            body = body.child(toned(words, tone));
        }
        Some(body.child(says(trouble, true)).into_element())
    })
}

/// What a signed-out Error offers: its text, and under it each login it names.
pub(crate) fn signed_out(row: &QueryRow, key: &str) -> Option<AnyElement> {
    let target = login::reconnect_target(row, key)?;
    let (error_text, linked) = match &target {
        CredentialTarget::Error(error) => (one_line(error), linked_credential_ids(&row.fields)),
        CredentialTarget::Credential(_) => {
            let (words, _, color) = peek(|s| login::credential_cell_badge(&row.id, &row.fields, s));
            let id: Rc<str> = row.id.as_str().into();
            let shown = if key == "status" { pill(words, color) } else { toned(one_line(field_str(&row.fields, "error")), "error").into_element() };
            let menu = move || view().w(px(320.0)).p(px(12.0)).child(login_menu(id.clone(), true));
            return Some(popped(signal(false), shown, menu).into_element());
        }
    };
    let CredentialTarget::Error(error) = target else { return None };
    let shown = text(error_text).text_size(|| words(13.0)).number_of_lines(1).text_color(|| theme().destructive);
    let menu = move || view().w(px(320.0)).p(px(12.0)).child(named_logins(error.clone(), linked.clone()));
    Some(popped(signal(false), shown, menu).into_element())
}

fn named_logins(error: String, linked: Vec<String>) -> impl IntoElement {
    let found = signal(None::<Result<Vec<Rc<str>>, String>>);
    let every = peek(|s| roostr_core::api::query_all(json!({ "type": "credential" }), s));
    spawn(async move {
        found.set(Some(match every.await {
            Ok(rows) => {
                let all: Vec<CredentialRef> = rows
                    .iter()
                    .map(|r| CredentialRef { id: r.id.clone(), name: field_str(&r.fields, "name").to_owned() })
                    .collect();
                let mine: Vec<CredentialRef> = all.iter().filter(|c| linked.contains(&c.id)).cloned().collect();
                Ok(credentials_for_error(&error, &mine, &all).into_iter().map(|c| c.id.into()).collect())
            }
            Err(why) => Err(why.to_string()),
        }));
    });
    dynamic(move || {
        Some(match found.get() {
            None => hint("Loading…").into_element(),
            Some(Err(why)) => toned(why, "error").into_element(),
            Some(Ok(ids)) if ids.is_empty() => hint("No login here has that name any more.").into_element(),
            Some(Ok(ids)) => {
                let each: Vec<AnyElement> = ids.into_iter().map(|id| login_menu(id, true).into_element()).collect();
                view().gap(px(14.0)).child(each).into_element()
            }
        })
    })
}

fn software_status(id: Rc<str>) -> impl IntoElement {
    let opened = signal(false);
    let of = id.clone();
    let now = computed(move || read(|s| s.store.object(&of).map(|o| o.field_str("status").to_owned())));
    let shown = dynamic(move || {
        now.get().map(|now| pill(software::capability_status_text(&now), software::capability_status_badge(&now).1))
    });
    let busy = signal(false);
    let trouble = signal(String::new());
    let notice = signal(String::new());
    popped(opened, shown, move || software_menu(id.clone(), busy, trouble, notice))
}

fn software_menu(id: Rc<str>, busy: Signal<bool>, trouble: Signal<String>, notice: Signal<String>) -> impl IntoElement {
    let known = computers();
    let asked = signal(Vec::<CapabilityRequest>::new());
    let of = id.clone();
    // Followed while the menu is open: another window may ask or approve too.
    spawn(async move {
        while peek(|s: &State| s.harness.is_some()) {
            if let Ok(all) = peek(software::list_requests).await {
                asked.set(all.into_iter().filter(|r| *r.object_id == *of).collect());
            }
            timer(REQUEST_POLL).await;
        }
    });
    let body = dynamic(move || {
        let known = known.get();
        let Some(o) = read(|s| s.store.object(&id)) else { return Some(hint("Loading…").into_element()) };
        let fields = &o.fields;
        let status = field_str(fields, "status");
        let mut body = view()
            .gap(px(8.0))
            .child(plain(software::capability_status_text(status)).font_weight(FontWeight::SEMIBOLD));
        let error = field_str(fields, "error");
        if !error.is_empty() {
            body = body.child(toned(error.to_owned(), "error"));
        }
        if o.type_key == "template" {
            return Some(body.child(hint("A template does not install; each one made from it does.")).into_element());
        }
        let Some(known) = known else { return Some(body.into_element()) };
        let (served_by, computer) = known.serving(fields);
        if served_by.is_empty() {
            return Some(body.child(hint("Set Served by to a computer first.")).into_element());
        }
        if peek(|s| s.harness.is_none()) || known.here != served_by {
            let where_to = format!("Open Roostr on {computer} to install or check this.");
            return Some(body.child(hint(where_to)).into_element());
        }
        let buttons: Vec<AnyElement> = software::actions(status)
            .iter()
            .map(|&(operation, label)| {
                let (id, key) = (id.to_string(), field_str(fields, "key").to_owned());
                let ask = move || {
                    let task = act(|s| software::stage_request(id.clone(), key.clone(), operation.to_owned(), s));
                    run(task, busy, trouble, move |()| notice.set("Asked. Approve it below.".to_owned()));
                };
                quiet(label, ask).disabled(move || busy.get()).into_element()
            })
            .collect();
        Some(
            body.child(line().child(buttons))
                .child(each(
                    move || {
                        let waiting = |r: &CapabilityRequest| OPEN_REQUEST.contains(&r.status.as_str()) || r.status == "failed";
                        asked.with(|a| a.iter().filter(|r| waiting(r)).cloned().collect::<Vec<_>>())
                    },
                    |r| (r.message_id.clone(), r.status.clone(), r.can_approve),
                    move |r, _| request(r.get_untracked(), computer.clone(), busy, trouble, notice),
                ))
                .into_element(),
        )
    });
    view().w(px(320.0)).p(px(12.0)).gap(px(8.0)).child(body).child(says(notice, false)).child(says(trouble, true))
}

fn request(r: CapabilityRequest, computer: String, busy: Signal<bool>, trouble: Signal<String>, notice: Signal<String>) -> impl IntoElement {
    let what = r.operation.trim_start_matches("skill.").to_owned();
    let mut row = line().child(plain(format!("{what} · {}", r.status.replace('_', " "))));
    if matches!(r.status.as_str(), "pending" | "awaiting_approval") {
        if r.can_approve {
            for (action, label, done) in [("approve", "Approve", "Approved."), ("reject", "Reject", "Rejected.")] {
                let r = r.clone();
                let answer = move || {
                    let task = peek(|s| software::resolve_request(&r, action, s));
                    run(task, busy, trouble, move |()| notice.set(done.to_owned()));
                };
                row = row.child(quiet(label, answer).disabled(move || busy.get()));
            }
        } else {
            row = row.child(hint(format!("Approve on {computer}")));
        }
    }
    view().child(row).child((!r.error.is_empty()).then(|| toned(r.error.clone(), "error")))
}
