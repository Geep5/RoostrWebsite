//! The office page headless: ticking a step flips it and the progress, the ticks survive a
//! reload through the UI state, all seven finish the floor, and reduced motion lands the
//! diorama's parts at once.

use std::sync::{Mutex, MutexGuard, Once};

use roostr_core::State;
use roostr_core::nav::{self, Route, SitePage};
use rune::{Cx, El, ElementInfo, Env, Runtime, el};

/// The UI state key the office keeps its ticks under.
const KEY: &str = "office-founder";

const STEPS: [(&str, &str); 7] = [
    ("inbox", "Bring your inbox in"),
    ("triage", "Triage with an agent"),
    ("draft", "Drafts, never sends"),
    ("texts", "Your texts too"),
    ("finder", "Ask the Finder"),
    ("tickets", "Your team's tickets"),
    ("screenshot", "Show, don't type"),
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
    let mut rt = Runtime::new(s, view, (1280., 1400.), Env::new(true, 2.0));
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

fn has_text(rt: &Runtime<State>, text: &str) -> bool {
    find(rt, |e| e.text.as_deref() == Some(text)).is_some()
}

fn step(rt: &Runtime<State>, id: &str) -> ElementInfo {
    let key = format!("office-step-{id}");
    find(rt, |e| e.key.as_deref() == Some(key.as_str())).expect("the step's row")
}

fn label(rt: &Runtime<State>, id: &str) -> String {
    step(rt, id).label.unwrap_or_default()
}

fn press(rt: &mut Runtime<State>, id: &str) {
    let [x, y, w, h] = step(rt, id).rect;
    let (x, y) = (x + w / 2., y + h / 2.);
    rt.pointer_down(x, y);
    rt.pointer_up(x, y);
    settle(rt);
}

fn settle(rt: &mut Runtime<State>) {
    for _ in 0..180 {
        rt.frame(1.0 / 60.0);
    }
}

#[test]
fn ticking_a_step_flips_it_and_the_progress() {
    let _serial = serial();
    let mut rt = fresh();
    assert!(has_text(&rt, "The Roostr Office"));
    assert!(has_text(&rt, "0 of 7 done"));
    let row = step(&rt, "inbox");
    assert_eq!(row.role, "button");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, not done");

    press(&mut rt, "inbox");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, done");
    assert!(has_text(&rt, "1 of 7 done"));
    assert_eq!(label(&rt, "triage"), "Triage with an agent, not done");

    press(&mut rt, "inbox");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, not done");
    assert!(has_text(&rt, "0 of 7 done"));
}

#[test]
fn ticked_steps_survive_a_reload() {
    let _serial = serial();
    let mut rt = fresh();
    press(&mut rt, "triage");
    press(&mut rt, "finder");
    assert_eq!(
        rt.state.ui.get::<Vec<String>>(KEY),
        Some(vec!["triage".to_string(), "finder".to_string()])
    );
    drop(rt);

    // A new state reads the UI state file again, as a reloaded tab reads localStorage.
    let rt = runtime();
    assert!(has_text(&rt, "2 of 7 done"));
    assert_eq!(label(&rt, "triage"), "Triage with an agent, done");
    assert_eq!(label(&rt, "finder"), "Ask the Finder, done");
    assert_eq!(label(&rt, "inbox"), "Bring your inbox in, not done");
}

#[test]
fn all_seven_finish_the_floor() {
    let _serial = serial();
    let mut rt = fresh();
    for (i, (id, title)) in STEPS.iter().enumerate() {
        assert!(!has_text(&rt, "Floor 1 done"), "not done after {i}");
        press(&mut rt, id);
        assert_eq!(label(&rt, id), format!("{title}, done"));
    }
    assert!(has_text(&rt, "7 of 7 done"));
    assert!(has_text(&rt, "Floor 1 done"));
    let lights = find(&rt, |e| e.key.as_deref() == Some("office-lit-caps")).expect("the lights");
    assert!(
        lights.opacity > 0.99,
        "the cubicle lights up: {}",
        lights.opacity
    );

    press(&mut rt, "draft");
    assert!(!has_text(&rt, "Floor 1 done"));
    assert!(has_text(&rt, "6 of 7 done"));
}

#[test]
fn reduced_motion_lands_a_step_at_once() {
    let _serial = serial();
    let card = |rt: &Runtime<State>| {
        find(rt, |e| e.key.as_deref() == Some("office-inbox-card-2"))
            .expect("the last email card")
            .opacity
    };
    let tick = |rt: &mut Runtime<State>| {
        let [x, y, w, h] = step(rt, "inbox").rect;
        rt.pointer_down(x + w / 2., y + h / 2.);
        rt.pointer_up(x + w / 2., y + h / 2.);
        rt.frame(1.0 / 60.0);
        rt.frame(1.0 / 60.0);
    };

    let mut rt = fresh();
    assert_eq!(card(&rt), 0.0);
    tick(&mut rt);
    assert!(card(&rt) < 0.5, "the card is still falling: {}", card(&rt));

    let mut rt = fresh();
    rt.set_system_reduced_motion(true);
    rt.frame(1.0 / 60.0);
    tick(&mut rt);
    assert_eq!(card(&rt), 1.0, "the card is in the tray at once");
    rt.state.ui.remove(KEY);
}
