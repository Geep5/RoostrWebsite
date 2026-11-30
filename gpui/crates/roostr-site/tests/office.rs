//! The office page headless: ticking a step flips it and the progress, the ticks survive a
//! reload through the UI state, all four finish the mailroom, and reduced motion lands the
//! diorama's parts at once.

use std::sync::{Mutex, MutexGuard, Once};

use roostr_core::State;
use roostr_core::nav::{self, Route, SitePage};
use rune::{Cx, El, ElementInfo, Env, Runtime, el};

/// The UI state key the mailroom keeps its ticks under.
const KEY: &str = "office-mailroom";

const STEPS: [(&str, &str); 4] = [
    ("inbox", "Bring your inbox in"),
    ("sort", "Sort with an agent"),
    ("junk", "Junk to the bin"),
    ("draft", "Drafts, never sends"),
];

fn view(s: &State, cx: &mut Cx<State>) -> El {
    match s.nav.route() {
        Route::Site(page) => roostr_site::view(s, cx, page),
        _ => el(),
    }
}

/// The tests share one UI state file: one at a time.
fn serial() -> MutexGuard<'static, ()> {
    static LOCK: Mutex<()> = Mutex::new(());
    LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

/// A state with no vault and its UI prefs in this run's scratch file, showing the office.
fn runtime() -> Runtime<State> {
    static SCRATCH: Once = Once::new();
    SCRATCH.call_once(|| {
        let path =
            std::env::temp_dir().join(format!("roostr-office-test-{}.json", std::process::id()));
        // SAFETY: set once, before any test thread reads the environment through `UiState`.
        unsafe { std::env::set_var("ROOSTR_UI_STATE", path) };
    });
    let mut s = State::unopened();
    roostr_site::register(&mut s);
    nav::navigate(Route::Site(SitePage::Office), &mut s);
    let mut rt = Runtime::new(s, view, (1280., 1200.), Env::new(true, 2.0));
    rt.frame(0.0);
    rt
}

/// The office with nothing ticked, freshly loaded.
fn fresh() -> Runtime<State> {
    runtime().state.ui.remove(KEY);
    runtime()
}

fn find(rt: &Runtime<State>, f: impl Fn(&ElementInfo) -> bool) -> Option<ElementInfo> {
    rt.elements().into_iter().find(f)
}

fn by_key(rt: &Runtime<State>, key: &str) -> ElementInfo {
    find(rt, |e| e.key.as_deref() == Some(key)).unwrap_or_else(|| panic!("no {key}"))
}

fn has_text(rt: &Runtime<State>, text: &str) -> bool {
    find(rt, |e| e.text.as_deref() == Some(text)).is_some()
}

fn label(rt: &Runtime<State>, id: &str) -> String {
    by_key(rt, &format!("office-step-{id}"))
        .label
        .unwrap_or_default()
}

/// Press step `id`'s row and run `frames` frames.
fn press_for(rt: &mut Runtime<State>, id: &str, frames: usize) {
    let [x, y, w, h] = by_key(rt, &format!("office-step-{id}")).rect;
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    for _ in 0..frames {
        rt.frame(1.0 / 60.0);
    }
}

fn press(rt: &mut Runtime<State>, id: &str) {
    press_for(rt, id, 180);
}

#[test]
fn ticking_a_step_flips_it_and_the_progress() {
    let _serial = serial();
    let mut rt = fresh();
    assert!(has_text(&rt, "The Roostr Office"));
    assert!(has_text(&rt, "0 of 4 done"));
    assert_eq!(by_key(&rt, "office-step-inbox").role, "button");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, not done");

    press(&mut rt, "inbox");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, done");
    assert!(has_text(&rt, "1 of 4 done"));
    assert_eq!(label(&rt, "sort"), "Sort with an agent, not done");
    assert_eq!(by_key(&rt, "office-inbox-letter-2").opacity, 1.0);

    press(&mut rt, "inbox");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, not done");
    assert!(has_text(&rt, "0 of 4 done"));
    assert_eq!(by_key(&rt, "office-inbox-letter-2").opacity, 0.0);
}

#[test]
fn ticked_steps_survive_a_reload() {
    let _serial = serial();
    let mut rt = fresh();
    press(&mut rt, "sort");
    press(&mut rt, "draft");
    assert_eq!(
        rt.state.ui.get::<Vec<String>>(KEY),
        Some(vec!["sort".to_string(), "draft".to_string()])
    );
    drop(rt);

    // A new state reads the UI state file again, as a reloaded tab reads localStorage.
    let rt = runtime();
    assert!(has_text(&rt, "2 of 4 done"));
    assert_eq!(label(&rt, "sort"), "Sort with an agent, done");
    assert_eq!(label(&rt, "draft"), "Drafts, never sends, done");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, not done");
    // The ticked parts rest where they ended, from the first frame.
    assert_eq!(by_key(&rt, "office-envelope").opacity, 1.0);
    assert_eq!(by_key(&rt, "office-sorted-0").opacity, 1.0);
}

#[test]
fn all_four_finish_the_mailroom() {
    let _serial = serial();
    let mut rt = fresh();
    for (i, (id, title)) in STEPS.iter().enumerate() {
        assert!(!has_text(&rt, "Mailroom done"), "not done after {i}");
        press(&mut rt, id);
        assert_eq!(label(&rt, id), format!("{title}, done"));
    }
    assert!(has_text(&rt, "4 of 4 done"));
    assert!(has_text(&rt, "Mailroom done"));
    let lights = by_key(&rt, "office-lit-caps").opacity;
    assert!(lights > 0.99, "the room lights up: {lights}");

    press(&mut rt, "junk");
    assert!(!has_text(&rt, "Mailroom done"));
    assert!(has_text(&rt, "3 of 4 done"));
    let lights = by_key(&rt, "office-lit-caps").opacity;
    assert!(lights < 0.01, "the lights go out: {lights}");
}

#[test]
fn reduced_motion_lands_a_step_at_once() {
    let _serial = serial();
    let letter = |rt: &Runtime<State>| by_key(rt, "office-inbox-letter-2").opacity;

    let mut rt = fresh();
    assert_eq!(letter(&rt), 0.0);
    press_for(&mut rt, "inbox", 2);
    assert!(
        letter(&rt) < 0.5,
        "the letter is still falling: {}",
        letter(&rt)
    );

    let mut rt = fresh();
    rt.set_system_reduced_motion(true);
    rt.frame(1.0 / 60.0);
    press_for(&mut rt, "inbox", 2);
    assert_eq!(letter(&rt), 1.0, "the letter is in the tray at once");
    rt.state.ui.remove(KEY);
}
