//! A space's own page: its name and picture, what it makes by default, who is in it, its bin,
//! and deleting it.

use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_account::local::{JoinRequest, clear_join_request, list_join_requests};
use roostr_account::space::{self, binned_name, default_type, default_types, is_owner};
use roostr_core::objects::object_icon;
use roostr_props::rows::date_label;
use roostr_core::types::{QueryRow, Value, field_str};
use roostr_core::{State, api};
use roostr_rt::Task;

use crate::live::{Typed, act, computed, peek, read};
use crate::props::{Pick, picks, popped};
use crate::settings::{copied, face, field, heading, hint, line, quiet, says, sure};
use crate::shell::icon;

/// Tells `why` when `task` fails; what it wrote comes back with the store.
fn tell<T: 'static>(task: Task<anyhow::Result<T>>, why: Signal<String>) {
    Owner::detached().run(|| {
        spawn(async move {
            match task.await {
                Ok(_) => act(|s| s.store.refresh_all()),
                Err(error) => {
                    why.try_set(error.to_string());
                }
            }
        })
    });
}

pub(crate) fn page(id: String) -> impl IntoElement {
    let why = signal(String::new());
    let own = computed({
        let id = id.clone();
        move || read(|s| is_owner(&s.store, &id))
    });
    let (of, named) = (id.clone(), id.clone());
    let named_now = computed({
        let id = id.clone();
        move || read(|s| s.store.space(&id).map(|c| c.name.clone()).unwrap_or_default())
    });
    // Saved when the field is left, whatever way.
    let typed = Typed::new(named_now, move |name| {
        let name = name.trim().to_owned();
        let changed = !name.is_empty() && named_now.with_untracked(|n| *n != name);
        if changed {
            tell(act(|s| api::note::set_field(&named, "name", Value::string(name), s)), why);
        }
        changed
    });
    let (shown, left, done) = (typed.clone(), typed.clone(), typed.clone());
    let head = computed(move || read(|s| s.store.space(&of).map(|c| (c.icon.clone(), c.name.clone())).unwrap_or_default()));
    let picking = signal(false);
    let signed = id.clone();
    let sign = popped(
        picking,
        view().label("Change icon").child(icon(move || head.get(), 38.0)),
        move || {
            let id = signed.clone();
            crate::emoji::icons(move |icon| {
                picking.set(false);
                tell(act(|s| roostr_props::icon::set(&id, &icon, s)), why);
            })
        },
    );
    let (kind, members, bin, gone) = (id.clone(), id.clone(), id.clone(), id.clone());
    scroll().keyboard_taps(KeyboardTaps::Handled).flex_1().child(
        view()
            .gap(px(12.0))
            .max_w(px(720.0))
            .px(crate::shell::margin)
            .pt(px(36.0))
            .pb(px(60.0))
            .child(crate::install::card())
            .child(
                view().flex_row().items_center().gap(px(12.0)).child(sign).child(
                    input()
                        .value(move || shown.get().unwrap_or_else(|| named_now.get()))
                        .on_change(move |t: &str| typed.set(t.to_owned()))
                        .on_blur(move || left.done())
                        .label("Space name")
                        .flex_1()
                        .text_size(px(28.0))
                        .font_weight(FontWeight::BOLD)
                        .text_color(|| theme().foreground)
                        .on_submit(move |_: &str| done.done()),
                ).child(crate::more::more(id)),
            )
            .child(says(why, true))
            .child(heading("New things are"))
            .child(makes(kind, why))
            .child(people(members, own, why))
            .child(binned(bin, why))
            .child(end(gone, own, why)),
    )
}

fn makes(id: String, why: Signal<String>) -> impl IntoElement {
    let open = signal(false);
    let of = id.clone();
    let shown = move || {
        let name = read(|s| {
            let now = default_type(&s.store, &of);
            default_types(&s.store, &of).into_iter().find(|t| t.0 == now).map_or(now, |t| t.1)
        });
        SharedString::from(format!("{name} ▾"))
    };
    let sign = view().px(px(12.0)).py(px(6.0)).rounded(px(7.0)).bg(|| theme().muted).child(text(shown).text_size(px(13.0)));
    popped(open, sign, move || {
        let (from, to) = (id.clone(), id.clone());
        let all = move |q: &str| {
            read(|s| {
                let now = default_type(&s.store, &from);
                default_types(&s.store, &from)
                    .into_iter()
                    .filter(|t| t.1.to_lowercase().contains(q))
                    .map(|(key, name)| Pick { chosen: key == now, id: key, icon: String::new(), name, color: None })
                    .collect()
            })
        };
        let pick = move |p: Pick| {
            open.set(false);
            tell(act(|s| api::note::set_field(&to, "default_type", Value::string(p.id), s)), why);
        };
        picks(all, pick, None)
    })
}

fn people(id: String, own: Memo<bool>, why: Signal<String>) -> impl IntoElement {
    let of = id.clone();
    let members = computed(move || read(|s| s.store.space(&of).map(|c| c.members.clone()).unwrap_or_default()));
    let key = {
        let of = id.clone();
        computed(move || read(|s| s.store.space(&of).map(|c| c.key_id).unwrap_or_default()))
    };
    let asks = signal(Vec::<JoinRequest>::new());
    // Why the requests to join can't be shown.
    let unheard = signal(String::new());
    let of = id.clone();
    let load = move || {
        let (asked, of) = (peek(list_join_requests), of.clone());
        spawn(async move {
            match asked.await {
                Ok(all) => {
                    asks.set(all.into_iter().filter(|r| r.space == of).collect());
                    unheard.set(String::new());
                }
                Err(error) => unheard.set(format!("Requests to join can't be shown: {error}")),
            }
        });
    };
    load();
    let answer = {
        let (id, load) = (id.clone(), load.clone());
        move |ask: JoinRequest, yes: bool| {
            let (id, load) = (id.clone(), load.clone());
            spawn(async move {
                let done = async {
                    if yes {
                        act(|s| api::space::member_add(&id, &ask.requester_npub, None, s)).await?;
                    }
                    peek(|s| clear_join_request(&ask.key, s)).await
                };
                match done.await {
                    Ok(()) => {
                        act(|s| s.store.refresh_all());
                        load();
                    }
                    Err(error) => why.set(error.to_string()),
                }
            });
        }
    };
    let draft = signal(String::new());
    let (adds, takes, link, turns) = (id.clone(), id.clone(), id.clone(), id);
    let add = move |npub: String| {
        if !npub.is_empty() {
            draft.set(String::new());
            tell(act(|s| api::space::member_add(&adds, &npub, None, s)), why);
        }
    };
    let list = dynamic(move || {
        let own = own.get();
        let rows: Vec<AnyElement> = members
            .get()
            .into_iter()
            .map(|m| {
                let (id, npub) = (takes.clone(), m.npub.clone());
                let row = line().child(whole_key(&m.npub, 13.5).flex_1()).child(hint(m.role));
                match own {
                    true => row.child(sure("Remove", "Remove them?", move || tell(act(|s| api::space::member_remove(&id, &npub, s)), why))),
                    false => row,
                }
                .into_element()
            })
            .collect();
        Some(match rows.is_empty() {
            true => hint("Only you.").into_element(),
            false => view().gap(px(6.0)).child(rows).into_element(),
        })
    });
    let asking = dynamic(move || {
        let rows: Vec<AnyElement> = asks
            .get()
            .into_iter()
            .map(|ask| {
                let (yes, no) = (ask.clone(), ask.clone());
                let (let_in, turn_down) = (answer.clone(), answer.clone());
                let name = ask.name.filter(|n| !n.is_empty());
                let when = date_label(ask.at as i64);
                let known = name.is_some();
                let who = view()
                    .flex_1()
                    .min_w(px(160.0))
                    .child(match name {
                        Some(name) => text(format!("{name} asks to join")).text_size(px(13.5)).into_element(),
                        None => whole_key(&ask.requester_npub, 13.5).into_element(),
                    })
                    .child(known.then(|| whole_key(&ask.requester_npub, 12.0).opacity(0.7)));
                line()
                    .child(face(ask.picture.unwrap_or_default(), 30.0))
                    .child(who)
                    .child(hint(when))
                    .child(quiet("Let in", move || let_in(yes.clone(), true)))
                    .child(quiet("No", move || turn_down(no.clone(), false)))
                    .into_element()
            })
            .collect();
        Some(view().gap(px(6.0)).child(rows))
    });
    view()
        .gap(px(10.0))
        .child(heading("People"))
        .child(list)
        .child(asking)
        .child(when(move || own.get() && unheard.with(|u| !u.is_empty()), move || {
            let load = load.clone();
            view().gap(px(6.0)).child(says(unheard, true)).child(quiet("Try again", load))
        }))
        .child(when(move || own.get(), move || {
            let (add, press, link, turns) = (add.clone(), add.clone(), link.clone(), turns.clone());
            view()
                .gap(px(10.0))
                .child(
                    line()
                        .child(field(draft, "npub1…", add).flex_1().min_w(px(200.0)))
                        .child(quiet("Add", move || press(draft.with_untracked(|d| d.trim().to_owned())))),
                )
                .child(line().child(copied("Copy a link to join", move || peek(|s| space::join_link(&link, s)))).child(sure(
                    "Change the space's key",
                    "Change it for everyone?",
                    move || tell(act(|s| api::space::key_rotate(&turns, s)), why),
                )))
                .child(hint(move || {
                    SharedString::from(format!("This is key {}. It changes by itself when someone is removed: they can't read what is written after.", key.get()))
                }))
        }))
}

/// Someone's public key, cut short; whole when the pointer rests on it.
fn whole_key(npub: &str, size: f32) -> View {
    let whole = npub.to_owned();
    view().tooltip(crate::tips::says(move || whole.clone())).child(text(short(npub)).text_size(px(size)))
}

fn short(npub: &str) -> String {
    match npub.char_indices().nth(20) {
        Some((at, _)) => format!("{}…", &npub[..at]),
        None => npub.to_owned(),
    }
}

fn binned(id: String, why: Signal<String>) -> impl IntoElement {
    let rows = signal(None::<Vec<QueryRow>>);
    let of = id.clone();
    let load = move || {
        let asked = act(|s| space::bin(&of, s));
        spawn(async move {
            match asked.await {
                Ok(found) => rows.set(Some(found)),
                Err(error) => why.set(error.to_string()),
            }
        });
    };
    load();
    crate::table::follow_commits(load);
    let all = signal(false);
    let list = dynamic(move || {
        let found = rows.get();
        let Some(found) = found else { return Some(hint("Looking…").into_element()) };
        if found.is_empty() {
            return Some(hint("Empty.").into_element());
        }
        let ids: Vec<String> = found.iter().map(|r| r.id.clone()).collect();
        let count = found.len();
        let shown = if all.get() { count } else { 10 };
        let mut lines: Vec<AnyElement> = found
            .iter()
            .take(shown)
            .map(|r| {
                let (back, gone) = (r.id.clone(), r.id.clone());
                let sign = read(|s: &State| object_icon(&s.store, field_str(&r.fields, "iconEmoji"), &r.type_key, &id));
                line()
                    .child(icon(move || (sign.clone(), String::new()), 15.0))
                    .child(text(binned_name(r)).text_size(px(13.0)).number_of_lines(1).flex_1())
                    .child(quiet("Restore", move || tell(act(|s| api::note::restore(&back, s)), why)))
                    .child(sure("Delete", "Gone for good?", move || tell(act(|s| api::note::vanish(std::slice::from_ref(&gone), s)), why)))
                    .into_element()
            })
            .collect();
        if count > shown {
            lines.push(quiet(format!("Show all {count}"), move || all.set(true)).into_element());
        }
        lines.push(sure("Empty the bin", "Everything here, for good?", move || tell(act(|s| api::note::vanish(&ids, s)), why)).into_element());
        Some(view().gap(px(6.0)).child(lines).into_element())
    });
    view().gap(px(10.0)).child(heading("Bin")).child(list)
}

/// Deleting or leaving the space; the last space of an account stays.
fn end(id: String, own: Memo<bool>, why: Signal<String>) -> impl IntoElement {
    let of = id.clone();
    let stays = computed(move || read(|s| !space::can_go(&s.store, &of)));
    when(move || stays.get(), || hint("This is your only space, so it can't be deleted.")).otherwise(move || parting(id.clone(), own, why))
}

fn parting(id: String, own: Memo<bool>, why: Signal<String>) -> impl IntoElement {
    let typed = signal(String::new());
    let busy = signal(false);
    let of = id.clone();
    let phrase = computed(move || read(|s| space::phrase(&s.store, &of)));
    let ready = move || !busy.get() && typed.with(|t| phrase.with(|p| space::matches(t, p)));
    let go = move || {
        if !untracked(ready) {
            return;
        }
        busy.set(true);
        let task = act(|s| space::remove(&id, s));
        Owner::detached().run(|| {
            spawn(async move {
                if let Err(error) = task.await {
                    why.try_set(error.to_string());
                }
                // The space's page can be gone by now.
                busy.try_set(false);
            })
        });
    };
    let name = move || SharedString::from(match (busy.get(), own.get()) {
        (true, _) => "Working…",
        (_, true) => "Delete this space for good",
        _ => "Leave this space",
    });
    view()
        .gap(px(10.0))
        .child(text(move || SharedString::from(if own.get() { "Delete this space" } else { "Leave this space" })).text_size(px(13.5)).font_weight(FontWeight::SEMIBOLD))
        .child(hint(move || SharedString::from(match own.get() {
            true => format!("Everything in it goes, on every device and for everyone. Type {} to be sure.", phrase.get()),
            false => format!("Your copy goes; the space stays for the others. Type {} to be sure.", phrase.get()),
        })))
        .child(field(typed, "Name of the space", |_| ()).max_w(px(300.0)))
        .child(quiet(name, go).opacity(move || if ready() { 1.0_f32 } else { 0.4 }))
}
