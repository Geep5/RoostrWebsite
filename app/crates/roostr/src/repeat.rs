//! An object's Repeat: when its agent runs on it by itself, set in a menu under its row.

use std::rc::Rc;

use nsh_base::{input, theme};
use nsh_core::prelude::*;
use roostr_core::repeat::{WD, describe_draft, describe_repeat, last_message_ms, ordinal_of, period_name, to_draft};
use roostr_core::types::{Fields, guest_agents, repeat_of};
use roostr_core::{Object, RepeatFreq, State, Value, api};
use roostr_props::repeat::{self as rule, AFTER_FREQS, FREQS, date_of, fmt_long, freq_word, hhmm, minutes_of, preview, same_rule, seed};

use crate::motion::button;
use crate::live::{act, computed, peek, read};
use crate::props::{day_picker, faint, plain, popped, run};
use crate::settings::{hint, line, quiet, sure};
use crate::shell::words;

type Draft = Signal<roostr_core::repeat::RepeatDraft>;

/// What the row says: the rule, or that there is none. `open` is whether it is being set.
pub(crate) fn repeat(id: Rc<str>, open: Signal<bool>) -> impl IntoElement {
    let trouble = signal(String::new());
    let of = id.clone();
    let says = computed(move || read(|s| s.store.object(&of).and_then(|o| repeat_of(&o.fields)).map(|r| describe_repeat(&r))));
    let shown = dynamic(move || {
        Some(match says.get() {
            Some(line) => plain(line).into_element(),
            None => faint("Off").into_element(),
        })
    });
    view()
        .child(popped(open, shown, move || editor(id.clone(), open, trouble)))
        .child(crate::settings::says(trouble, true))
}

fn object(id: &str) -> Option<std::sync::Arc<Object>> {
    read(|s| s.store.object(id))
}

fn editor(id: Rc<str>, open: Signal<bool>, trouble: Signal<String>) -> impl IntoElement {
    let Some(now) = untracked(|| object(&id)) else { return view().into_element() };
    let kept = repeat_of(&now.fields);
    let draft: Draft = signal(kept.as_ref().map(to_draft).unwrap_or_else(seed));
    let guests: Vec<(String, String)> = peek(|s| {
        let agent = |g: &String| s.store.agent(g).map(|a| (a.id.clone(), format!("{} {}", a.icon, a.name)));
        guest_agents(&now.fields).iter().filter_map(agent).collect()
    });
    if guests.is_empty() {
        let body = view().p(px(12.0)).gap(px(9.0)).w(px(300.0));
        // Its agent was taken off: the rule can still go.
        return match kept {
            Some(_) => body
                .child(hint("No agent runs this: give the object an Agent, or turn the repeat off."))
                .child(turn_off(id, open, trouble)),
            None => body.child(hint("Give this object an Agent first: a repeat needs one to run it.")),
        }
        .into_element();
    }
    let chosen = now.field_str("assignee").to_owned();
    let who = signal(if guests.iter().any(|g| g.0 == chosen) { chosen } else { guests[0].0.clone() });
    let after = computed(move || draft.with(|d| d.after));
    let freq = computed(move || draft.with(|d| d.freq));
    let sub = computed(move || freq.get().is_sub_daily() && !after.get());

    let agents: Vec<AnyElement> = guests
        .into_iter()
        .map(|(agent, name)| {
            let of = agent.clone();
            part(name, move || who.with(|w| *w == of), move || who.set(agent.clone())).into_element()
        })
        .collect();
    let when = line()
        .child(part("On a schedule", move || !after.get(), move || draft.update(|d| rule::set_after(d, false))))
        .child(part("After the last message", move || after.get(), move || draft.update(|d| rule::set_after(d, true))));
    let last = last_message_ms(&now);
    let next = dynamic(move || {
        let d = draft.get();
        let wrong = rule::invalid(&d);
        if !wrong.is_empty() {
            return Some(text(wrong).text_size(|| words(12.5)).text_color(|| theme().destructive).into_element());
        }
        let runs: Vec<String> = preview(&d, last).into_iter().map(fmt_long).collect();
        let more = if d.after { "Every new message starts the wait again." } else { "…" };
        Some(view().gap(px(4.0)).child(plain(describe_draft(&d))).child(hint(format!("{}  {more}", runs.join("  ·  ")))).into_element())
    });
    view()
        .w(px(410.0))
        .p(px(12.0))
        .gap(px(9.0))
        .child(labelled("Agent", line().child(agents)))
        .child(labelled("When", when))
        .child(labelled(move || SharedString::from(if after.get() { "Wait" } else { "Every" }), every(draft, after, freq)))
        .child(when_true(move || !sub.get() && !after.get(), move || labelled("Starts", starts(draft))))
        .child(when_true(move || sub.get() || after.get(), move || labelled("Hours", hours(draft))))
        .child(when_true(move || !after.get() && (freq.get() == RepeatFreq::Week || sub.get()), move || labelled("On", weekdays(draft))))
        .child(when_true(move || !after.get() && freq.get() == RepeatFreq::Month, move || labelled("On", monthly(draft))))
        .child(when_true(move || !sub.get() && !after.get(), move || times(draft)))
        .child(view().h(px(1.0)).bg(|| theme().border))
        .child(next)
        .child(feet(id, kept.is_some(), draft, who, open, trouble))
        .into_element()
}

fn when_true<C: IntoElement>(is: impl Fn() -> bool + 'static, then: impl Fn() -> C + 'static) -> impl IntoElement {
    when(is, then)
}

fn labelled(name: impl IntoReactive<SharedString>, body: impl IntoElement) -> impl IntoElement {
    view()
        .flex_row()
        .gap(px(8.0))
        .child(text(name).text_size(|| words(12.0)).w(px(52.0)).pt(px(5.0)).text_color(|| theme().muted_foreground))
        .child(view().flex_1().min_w(px(0.0)).child(body))
}

/// One of a few choices, marked while it is the one.
pub(crate) fn part(name: impl IntoReactive<SharedString>, on: impl Fn() -> bool + 'static, press: impl Fn() + 'static) -> impl IntoElement {
    let on = computed(on);
    button()
        .px(px(7.0))
        .py(px(4.0))
        .rounded(px(7.0))
        .border_1()
        .border_color(move || if on.get() { theme().primary } else { theme().border })
        .on_press(press)
        .child(text(name).text_size(|| words(12.5)).text_color(move || if on.get() { theme().popover_foreground } else { theme().muted_foreground }))
}

/// A short field that says what was typed once it is left.
fn short(value: impl Fn() -> String + 'static, label: &'static str, set: impl Fn(&str) + 'static) -> nsh_base::Input {
    input()
        .value(move || value())
        .on_change(move |t: &str| set(t))
        .label(label)
        .w(px(58.0))
        .h(px(26.0))
        .px(px(7.0))
        .rounded(px(6.0))
        .bg(|| theme().muted)
        .text_size(|| words(12.5))
        .text_color(|| theme().popover_foreground)
}

fn every(draft: Draft, after: Memo<bool>, freq: Memo<RepeatFreq>) -> impl IntoElement {
    // What is typed stays as typed; the draft takes what it means.
    let typed = signal(draft.with_untracked(|d| d.interval.to_string()));
    let count = short(move || typed.get(), "How many", move |t| {
        typed.set(t.to_owned());
        if let Ok(n) = t.trim().parse::<u32>() {
            draft.update(|d| rule::set_interval(d, n));
        }
    });
    let units = dynamic(move || {
        let units: &[RepeatFreq] = if after.get() { &AFTER_FREQS } else { &FREQS };
        let units: Vec<AnyElement> = units
            .iter()
            .map(|&f| {
                let name = move || SharedString::from(freq_word(f, draft.with(|d| d.interval != 1)));
                part(name, move || freq.get() == f, move || draft.update(|d| rule::set_freq(d, f))).into_element()
            })
            .collect();
        Some(line().gap(px(5.0)).child(units))
    });
    view().gap(px(6.0)).child(count).child(units)
}

fn starts(draft: Draft) -> impl IntoElement {
    let at = computed(move || Some(draft.with(|d| d.anchor)));
    view().pt(px(3.0)).child(day_picker(signal(false), at, move |ms| draft.update(|d| rule::set_anchor(d, roostr_core::repeat::sod(ms))), None))
}

fn hours(draft: Draft) -> impl IntoElement {
    let kept = computed(move || draft.with(|d| d.window));
    let edge = move |n: usize, label| {
        clock(kept.with_untracked(|w| w.map_or(0, |w| w[n])), label, move |t| {
            draft.update(|d| {
                if let Some(w) = &mut d.window {
                    w[n] = t;
                }
            });
        })
    };
    view()
        .gap(px(6.0))
        .child(
            line()
                .child(part("All day", move || kept.with(Option::is_none), move || draft.update(|d| d.window = None)))
                .child(part("Only between", move || kept.with(Option::is_some), move || {
                    draft.update(|d| {
                        d.window.get_or_insert([8 * 60, 20 * 60]);
                    });
                })),
        )
        .child(when(move || kept.with(Option::is_some), move || line().child(edge(0, "From")).child(plain("to".to_owned())).child(edge(1, "Until"))))
}

/// A time of day, taken as soon as it is one.
fn clock(at: u32, label: &'static str, set: impl Fn(u32) + 'static) -> impl IntoElement {
    let typed = signal(hhmm(at));
    short(move || typed.get(), label, move |t| {
        typed.set(t.to_owned());
        if let Some(t) = minutes_of(t) {
            set(t);
        }
    })
}

fn weekdays(draft: Draft) -> impl IntoElement {
    let days: Vec<AnyElement> = WD
        .iter()
        .enumerate()
        .map(|(n, name)| {
            let n = n as u8;
            part(*name, move || draft.with(|d| d.weekdays.contains(&n)), move || draft.update(|d| rule::toggle_weekday(d, n))).into_element()
        })
        .collect();
    view().gap(px(4.0)).child(line().gap(px(4.0)).child(days)).child(when(move || draft.with(|d| d.weekdays.is_empty()), || hint("Every day.")))
}

fn monthly(draft: Draft) -> impl IntoElement {
    let pick = move |kind: &'static str, name: fn(i64) -> String| {
        part(
            move || SharedString::from(name(draft.with(|d| d.anchor))),
            move || draft.with(|d| d.monthly == kind),
            move || draft.update(|d| d.monthly = kind.to_owned()),
        )
    };
    line()
        .child(pick("date", |at| format!("Day {}", date_of(at).format("%-d"))))
        .child(pick("weekday", |at| {
            let which = ["", "First", "Second", "Third", "Fourth", "Last"][ordinal_of(at)];
            format!("{which} {}", date_of(at).format("%A"))
        }))
}

/// The times of day: one line, or one for each period when it repeats every 2 or more.
fn times(draft: Draft) -> impl IntoElement {
    let shape = computed(move || draft.with(|d| std::iter::once(&d.times).chain(&d.more).map(Vec::len).collect::<Vec<_>>()));
    let unit = computed(move || draft.with(|d| d.freq));
    dynamic(move || {
        let shape = shape.get();
        let cycle = shape.len() > 1;
        let rows: Vec<AnyElement> = shape
            .iter()
            .enumerate()
            .map(|(k, count)| {
                let mut row = line();
                if *count == 0 {
                    row = row.child(hint("Off"));
                }
                for n in 0..*count {
                    let at = draft.with_untracked(|d| std::iter::once(&d.times).chain(&d.more).nth(k).and_then(|t| t.get(n).copied()).unwrap_or(0));
                    row = row.child(clock(at, "Time", move |t| {
                        draft.update(|d| {
                            if let Some(slot) = rule::slot_mut(d, k).and_then(|s| s.get_mut(n)) {
                                *slot = t;
                            }
                        });
                    }));
                    // A plain rule keeps one time; a period may be off.
                    if cycle || *count > 1 {
                        row = row.child(
                            button()
                                .accessibility_label("Remove time")
                                .tooltip(crate::tips::tip("Remove time"))
                                .on_press(move || draft.update(|d| rule::remove_time(d, k, n)))
                                .child(text("×").text_color(|| theme().muted_foreground)),
                        );
                    }
                }
                row = row.child(
                    button()
                        .accessibility_label("Add time")
                        .on_press(move || draft.update(|d| rule::add_time(d, k)))
                        .child(text("+ Add time").text_size(|| words(12.0)).text_color(|| theme().muted_foreground)),
                );
                let name = if cycle { format!("{} {}", period_name(unit.get()), k + 1) } else { "At".to_owned() };
                labelled(name, row).into_element()
            })
            .collect();
        Some(view().gap(px(6.0)).child(rows))
    })
}

fn turn_off(id: Rc<str>, open: Signal<bool>, trouble: Signal<String>) -> impl IntoElement {
    sure("Turn off", "Stop repeating?", move || {
        open.set(false);
        run(act(|s| api::repeat::clear(&id, s)), trouble);
    })
}

/// The buttons: turn it off, skip or start a run, and save.
fn feet(id: Rc<str>, on: bool, draft: Draft, who: Signal<String>, open: Signal<bool>, trouble: Signal<String>) -> impl IntoElement {
    let of = id.clone();
    // (a run is going, one was asked for, one is open and undone)
    let state = computed(move || {
        let Some(o) = object(&of) else { return (false, false, false) };
        let undone = repeat_of(&o.fields).is_some_and(|r| r.fired_for == Some(r.next) && !r.freq.is_sub_daily() && !r.after);
        (o.field("run_active").and_then(|v| v.entries()).is_some(), o.fields.contains_key("run_now"), undone)
    });
    let (stop, skip, start) = (id.clone(), id.clone(), id.clone());
    let save = move || {
        if !rule::invalid(&draft.get_untracked()).is_empty() {
            return;
        }
        open.set(false);
        let task = act(|s| keep(&id, &draft.get_untracked(), &who.get_untracked(), s));
        if let Some(task) = task {
            run(task, trouble);
        }
    };
    let mut row = line();
    if on {
        row = row
            .child(turn_off(stop, open, trouble))
            .child(when(move || state.with(|s| s.2 && !s.0), move || {
                let skip = skip.clone();
                quiet("Skip this run", move || {
                    open.set(false);
                    run(act(|s| api::note::set_field(&skip, "done", Value::bool(true), s)), trouble);
                })
            }))
            .child(quiet(
                move || {
                    SharedString::from(match state.get() {
                        (true, ..) => "Running…",
                        (_, true, _) => "Starting…",
                        (.., true) => "Run it again",
                        _ => "Run now",
                    })
                },
                move || {
                    if state.with_untracked(|s| s.0 || s.1) {
                        return;
                    }
                    open.set(false);
                    let at = Value::map(Fields::from([("at".to_owned(), Value::int(chrono::Utc::now().timestamp_millis()))]));
                    run(act(|s| api::note::set_field(&start, "run_now", at, s)), trouble);
                },
            ));
    }
    row.child(view().flex_1()).child(quiet(if on { "Save" } else { "Repeat" }, save).bg(|| theme().primary).text_color(|| theme().primary_foreground))
}

/// Writes who runs it and the rule; nothing when both are as they were.
fn keep(id: &str, d: &roostr_core::repeat::RepeatDraft, who: &str, s: &mut State) -> Option<roostr_rt::Task<anyhow::Result<()>>> {
    let now = s.store.object(id)?;
    let agent = (who != now.field_str("assignee")).then(|| api::note::set_field(id, "assignee", Value::string(who), s));
    // Saving the same rule again could bring back a run already done.
    let same = repeat_of(&now.fields).as_ref().map(to_draft).is_some_and(|kept| same_rule(&kept, d));
    let set = (!same).then(|| api::repeat::set(id, &rule::rule_of(d), s));
    if agent.is_none() && set.is_none() {
        return None;
    }
    Some(s.rt.spawn(async move |_| {
        if let Some(agent) = agent {
            agent.await?;
        }
        if let Some(set) = set {
            set.await?;
        }
        Ok(())
    }))
}
