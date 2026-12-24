//! What an object links to: objects, agents, logins, skills, tools, the computer that serves
//! it and its folder there. What doesn't work says so.

use std::cell::Cell as Kept;
use std::collections::HashMap;
use std::rc::Rc;

use nsh_base::{button, theme};
use nsh_core::prelude::*;
use roostr_core::create::{from_type, new_agent, this_machine_id};
use roostr_core::objects::object_icon;
use roostr_core::serving::{MachineRow, fetch_machines, machine_name};
use roostr_core::types::{Fields, Value};
use roostr_core::State;
use roostr_props::folder::{self, folder_computer};
use roostr_props::health::{self, Note};
use roostr_props::rows::{allowed_type_keys, create_type, object_ids, plain_text, row_label};
use roostr_views::query::link_name;

use crate::live::{act, computed, peek, read};
use crate::props::{Cell, Pick, faint, named_object, picks, plain, popped, written};
use crate::settings::{hint, line, quiet, says};
use crate::shell::{listed, token, touch, words};
use crate::table::{follow_commits, getting, open};

/// An object's icon and name; an agent's too, which no list holds.
pub(crate) fn label(id: &str, s: &State) -> (String, String) {
    match s.store.agent(id) {
        Some(a) if s.store.summary(id).is_none() => (object_icon(&s.store, &a.icon, "agent", &a.channel), a.name.clone()),
        _ => (listed(id, s).0, link_name(&s.store, id)),
    }
}

/// A linked object by its name; a press opens it. `note` is what is known of its state.
pub(crate) fn chip(id: String, note: impl Fn() -> Option<Note> + 'static) -> impl IntoElement {
    let of = id.clone();
    let note = computed(note);
    let shown = computed(move || {
        let (icon, name) = read(|s| label(&of, s));
        note.with(|n| match n {
            Some(n) if icon.is_empty() => (String::new(), n.name.clone(), n.bad),
            n => (icon, name, n.as_ref().is_some_and(|n| n.bad)),
        })
    });
    view()
        .flex_row()
        .items_center()
        .px(px(7.0))
        .h(px(22.0))
        .rounded(px(6.0))
        .max_w(relative(1.0))
        .flex_shrink(1.0)
        .min_w(px(0.0))
        .overflow_hidden()
        .bg(|| token("accent"))
        .on_press(move || open(id.clone()))
        .tooltip(plain(move || SharedString::from(note.with(|n| n.as_ref().map(|n| n.says.clone())).unwrap_or_else(|| "Open".to_owned()))))
        .child(dynamic(move || {
            let (icon, name, bad) = shown.get();
            Some(named_object(&icon, name, bad))
        }))
}

/// The state of what `cell` links, asked again when anything changes.
fn states(cell: &Cell, linked: Memo<Vec<String>>) -> Signal<HashMap<String, Note>> {
    let notes = signal(HashMap::new());
    let Some(key) = health::KEYS.into_iter().find(|k| *k == cell.rel.key && cell.bulk.is_none()) else { return notes };
    let load = move || {
        let asked = peek(|s| health::look(key, linked.get_untracked(), s));
        async move {
            match asked.await {
                Ok(found) if notes.with_untracked(|n| *n != found) => notes.set(found),
                Ok(_) => {}
                Err(why) => log::error!("state of {key}: {why:#}"),
            }
        }
    };
    let here = Owner::current();
    effect(move || {
        linked.with(|_| ());
        here.run(|| spawn(async move { load().await }));
    });
    follow_commits(move || {
        spawn(load());
    });
    notes
}

/// What an object property may link: the objects of its space it is limited to.
fn candidates(cell: &Cell, space: &str, linked: &[String], q: &str, s: &State) -> Vec<Pick> {
    let allowed = allowed_type_keys(s, &cell.rel);
    let here = |of: &str| space.is_empty() || of.is_empty() || of == space;
    let hit = |name: &str| q.is_empty() || name.to_lowercase().contains(q);
    let pick = |id: &str, icon: String, name: &str| Pick {
        id: id.to_owned(),
        icon,
        name: if name.is_empty() { "Untitled".to_owned() } else { name.to_owned() },
        color: None,
        chosen: linked.iter().any(|l| l == id),
    };
    if allowed.iter().any(|k| k == "agent") {
        let agents = s.store.agents.iter().filter(|a| here(&a.channel) && hit(&a.name));
        return agents.map(|a| pick(&a.id, object_icon(&s.store, &a.icon, "agent", &a.channel), &a.name)).collect();
    }
    let system = roostr_core::types::is_system_type;
    s.store
        .summaries
        .iter()
        .filter(|o| if allowed.is_empty() { !system(&o.type_key) } else { allowed.contains(&o.type_key) })
        .filter(|o| here(&o.channel_id) && hit(&o.name))
        .take(if allowed.is_empty() { 50 } else { 500 })
        .map(|o| pick(&o.id, object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id), &o.name))
        .collect()
}

/// The tags an object has: an agent made from it starts with them.
fn tags(object: &str, s: &State) -> Fields {
    let Some(object) = s.store.object(object) else { return Fields::new() };
    let tag = |key: &str| s.store.relation(key, object.channel()).is_some_and(|r| r.format == "tag");
    object.fields.iter().filter(|(key, _)| tag(key)).map(|(k, v)| (k.clone(), v.clone())).collect()
}

pub(crate) fn links(cell: Cell, fixed: bool) -> impl IntoElement {
    let value = cell.clone();
    let linked = computed(move || object_ids(value.value().as_ref()));
    let one = cell.rel.max_count == 1;
    let trouble = signal(String::new());
    let save = {
        let cell = cell.clone();
        Rc::new(move |ids: Vec<String>| {
            let key = cell.rel.key.clone();
            cell.save(Value::values(ids.into_iter().map(|id| Value::link(id, key.clone())).collect()));
        })
    };
    let notes = states(&cell, linked);
    let take = save.clone();
    let chips = each(
        move || linked.get(),
        |id| id.clone(),
        move |id, _| {
            let id = id.get_untracked();
            let (of, gone, take) = (id.clone(), id.clone(), take.clone());
            let shown = chip(id, move || notes.with(|n| n.get(&of).cloned()));
            let name = peek(|s| label(&gone, s).1);
            let bad = {
                let id = gone.clone();
                computed(move || notes.with(|n| n.get(&id).is_some_and(|n| n.bad)))
            };
            view().flex_row().items_center().max_w(relative(1.0)).group().child(shown).child((!fixed).then(|| {
                button()
                    .px(|| px(if touch() { 10.0 } else { 4.0 }))
                    .accessibility_label(format!("Unlink {name}"))
                    .opacity(move || if bad.get() || touch() { 1.0_f32 } else { 0.0 })
                    .group_hover(|s| s.opacity(1.0))
                    .on_press(move || take(linked.with_untracked(|l| l.iter().filter(|l| **l != gone).cloned().collect())))
                    .child(text("×").text_size(|| words(12.0)).text_color(|| theme().muted_foreground))
            }))
        },
    );
    // Said in full where it happens: a hover is no help on a phone.
    let broken = dynamic(move || {
        let lines: Vec<AnyElement> = linked
            .get()
            .iter()
            .filter_map(|id| notes.with(|n| n.get(id).filter(|n| n.bad).map(|n| format!("{}: {}", n.name, n.says))))
            .map(|why| text(why).text_size(|| words(12.0)).line_height(px(17.0)).text_color(|| theme().destructive).into_element())
            .collect();
        (!lines.is_empty()).then(|| view().child(lines))
    });
    let chips = view().flex_row().flex_wrap().items_center().gap(px(4.0)).max_w(relative(1.0)).child(chips);
    if fixed {
        return view().gap(px(3.0)).child(chips).child(broken);
    }
    let opened = signal(cell.opened.is_some());
    let empty = move || linked.with(Vec::is_empty);
    let sign = dynamic(move || if empty() { faint("Empty").into_element() } else { plain("+").into_element() });
    let sign = view().label(format!("Choose {}", row_label(&cell.rel))).child(sign);
    let menu = popped(opened, sign, move || {
        let space = cell.space();
        let (of, made) = (cell.clone(), cell.clone());
        let choose = {
            let save = save.clone();
            Rc::new(move |id: String| {
                let mut next = linked.get_untracked();
                match next.iter().position(|n| *n == id) {
                    Some(at) => drop(next.remove(at)),
                    None if one => next = vec![id],
                    None => next.push(id),
                }
                opened.set(false);
                save(next);
            })
        };
        let kind = peek(|s| create_type(s, &made.rel));
        let what = peek(|s| s.store.types.iter().find(|t| t.key == kind).map(|t| t.name.to_lowercase()));
        let (added, home) = (choose.clone(), space.clone());
        let of_space = space.clone();
        let make: Rc<dyn Fn(String)> = Rc::new(move |name| {
            let created = act(|s| match kind.as_str() {
                "agent" => new_agent(&home, &name, tags(&made.object, s), s),
                _ => from_type(&name, &kind, Fields::from([("channel".into(), Value::string(&home))]), s),
            });
            let added = added.clone();
            trouble.set(String::new());
            spawn(async move {
                match created.await {
                    Ok(id) => added(id),
                    Err(why) => trouble.set(why.to_string()),
                }
            });
        });
        let all = move |q: &str| {
            let linked = linked.get();
            read(|s| candidates(&of, &space, &linked, q, s))
        };
        let list = picks(all, move |p| choose(p.id), Some((what.unwrap_or_else(|| "object".into()), make)));
        view().child(list).child(getting(of_space))
    });
    view().gap(px(3.0)).child(chips.child(menu)).child(broken).child(says(trouble, true))
}

/// Which computer serves it: stored as the machine's id, picked as the Computer.
pub(crate) fn machine(cell: Cell, fixed: bool) -> impl IntoElement {
    let machines = signal(Vec::<MachineRow>::new());
    // Who does the work when nothing is chosen, and whether the choice can be kept.
    let serving = signal(None::<(String, bool)>);
    let asked = peek(fetch_machines);
    spawn(async move {
        if let Ok((_, all)) = asked.await {
            machines.set(all);
        }
    });
    if cell.bulk.is_none() {
        let of = cell.object.clone();
        let load = move || {
            let asked = peek(|s| health::serving(&of, s));
            spawn(async move {
                if let Ok(found) = asked.await {
                    serving.set(Some(found));
                }
            });
        };
        load();
        follow_commits(load);
    }
    let value = cell.clone();
    let on = computed(move || plain_text(value.value().as_ref()));
    let shown = dynamic(move || {
        Some(match (on.get(), serving.get()) {
            (id, _) if !id.is_empty() => plain(machines.with(|m| machine_name(m, &id))).into_element(),
            (_, Some((says, false))) => plain(says).text_color(|| theme().muted_foreground).into_element(),
            _ => faint("Empty").into_element(),
        })
    });
    let wrong = dynamic(move || {
        let (why, _) = serving.get().filter(|s| s.1)?;
        Some(text(format!("Can't be done: {why}")).text_size(|| words(12.0)).line_height(px(17.0)).text_color(|| theme().destructive))
    });
    if fixed {
        return view().child(shown).child(wrong);
    }
    let opened = signal(cell.opened.is_some());
    let menu = popped(opened, shown, move || {
        let save = cell.clone();
        let all = move |q: &str| {
            machines.with(|m| {
                let hit = |m: &&MachineRow| machine_name(std::slice::from_ref(*m), &m.machine_id).to_lowercase().contains(q);
                let pick = |m: &MachineRow| Pick {
                    id: m.machine_id.clone(),
                    icon: "🖥️".to_owned(),
                    name: machine_name(std::slice::from_ref(m), &m.machine_id),
                    color: None,
                    chosen: on.with(|on| *on == m.machine_id),
                };
                m.iter().filter(|m| !m.machine_id.is_empty()).filter(hit).map(pick).collect()
            })
        };
        let pick = move |p: Pick| {
            opened.set(false);
            save.save(Value::string(p.id));
        };
        picks(all, pick, None)
    });
    view().child(menu).child(wrong)
}

/// The Project folder: its path, chosen in this computer's own window and checked when the
/// folder is on this computer.
pub(crate) fn project_folder(cell: Cell) -> impl IntoElement {
    let here = signal(String::new());
    let found = signal(None::<(bool, String)>);
    let choosing = signal(false);
    let trouble = signal(String::new());
    let about = signal(false);
    let asked = peek(this_machine_id);
    spawn(async move { here.set(asked.await) });
    let of = cell.object.clone();
    // (where it must be, the path, whether it is an agent's own)
    let now = computed(move || {
        read(|s| {
            let object = s.store.object(&of)?;
            Some((folder_computer(&object, s), object.field_str("repo_path").trim().to_owned(), object.type_key == "agent"))
        })
        .unwrap_or_default()
    });
    let local = computed(move || here.with(|h| !h.is_empty() && now.with(|n| n.0 == *h)));
    let path = computed(move || Some(now.with(|n| n.1.clone())).filter(|p| !p.is_empty() && local.get()));
    let (owner, turn) = (Owner::current(), Rc::new(Kept::new(0u32)));
    effect(move || {
        let (path, turn) = (path.get(), turn.clone());
        turn.set(turn.get() + 1);
        let mine = turn.get();
        owner.run(|| {
            spawn(async move {
                found.set(None);
                let Some(path) = path else { return };
                let said = peek(|s| folder::check(&path, s)).await;
                if turn.get() == mine {
                    found.set(Some(said.unwrap_or_else(|why| (false, why.to_string()))));
                }
            })
        });
    });
    let save = cell.clone();
    let choose = Rc::new(move || {
        choosing.set(true);
        trouble.set(String::new());
        let (picked, save) = (peek(folder::choose), save.clone());
        Owner::detached().run(|| {
            spawn(async move {
                match picked.await {
                    Ok(Some(path)) => save.save(Value::string(path)),
                    Ok(None) => {}
                    Err(why) => drop(trouble.try_set(why.to_string())),
                }
                choosing.try_set(false);
            })
        });
    });
    let state = dynamic(move || {
        let (ok, line) = found.get()?;
        let color = move || if ok { theme().muted_foreground } else { theme().destructive };
        Some(text(line).text_size(|| words(12.0)).line_height(px(17.0)).text_color(color))
    });
    let button_of = move || {
        let choose = choose.clone();
        let name = move || SharedString::from(if choosing.get() { "Choose in the window that opened…" } else { "Choose…" });
        quiet(name, move || choose()).disabled(move || choosing.get())
    };
    view()
        .gap(px(4.0))
        .child(written(cell, "Empty"))
        .child(state)
        .child(line().child(when(move || local.get(), button_of)).child(
            button()
                .accessibility_label("About this folder")
                .on_press(move || about.set(!about.get_untracked()))
                .child(text("What is this?").text_size(|| words(12.0)).text_color(|| theme().muted_foreground)),
        ))
        .child(when(move || about.get(), move || {
            let lines = move || {
                let (computer, _, agent) = now.get();
                let place = if local.get() { String::new() } else { format!("{} ", folder::where_note(agent, !computer.is_empty())) };
                SharedString::from(format!("{place}{}", folder::about(agent)))
            };
            hint(lines)
        }))
        .child(says(trouble, true))
}
