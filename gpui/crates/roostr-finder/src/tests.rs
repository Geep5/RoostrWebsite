//! Finder on a vault in memory, with a Claude and a voice service of the test's own.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use futures::channel::mpsc::{UnboundedSender, unbounded};
use roostr_core::nav::Route;
use roostr_core::types::Value;
use roostr_core::{State, api};
use serde_json::{Value as Json, json};

use crate::fake::{Claude, FINDER, ME, Vault, calls};
use crate::voice::{Event, Line, hold, let_go};
use crate::{Choice, Finder, Kind, Stage, choose, new_chat, set_open, shown};

struct App {
    vault: Vault,
    s: State,
}

impl App {
    fn new() -> Self {
        let vault = Vault::new();
        let mut s = vault.state();
        crate::register(&mut s);
        Self { s, vault }
    }

    /// Finder open on a session.
    fn open() -> (Self, String) {
        let mut app = Self::new();
        set_open(&mut app.s, true);
        let id = app.session();
        (app, id)
    }

    fn session(&mut self) -> String {
        self.until("a session", |app| matches!(app.stage(), Stage::Open(_)));
        match self.stage() {
            Stage::Open(id) => id,
            _ => unreachable!("just seen"),
        }
    }

    fn stage(&self) -> Stage {
        shown(&self.s).expect("open").stage
    }

    /// Runs the app until `done`.
    #[track_caller]
    fn until(&mut self, what: &str, done: impl Fn(&Self) -> bool) {
        for _ in 0..1000 {
            self.s.poll();
            if done(self) {
                return;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        panic!("never came: {what}. {:?}", shown(&self.s));
    }

    /// Runs what can run now.
    fn settle(&mut self) {
        for _ in 0..10 {
            self.s.poll();
            std::thread::sleep(Duration::from_millis(3));
        }
    }

    fn say(&mut self, chat: &str, text: &str) {
        api::chat::post(chat, text, "", "", &[], &mut self.s).detach();
    }

    fn choices(&self) -> Vec<Choice> {
        shown(&self.s).expect("open").choices
    }

    #[track_caller]
    fn press(&mut self, name: &str) {
        self.until(name, |app| app.choices().iter().any(|c| c.name == name));
        let choice = self.choices().into_iter().find(|c| c.name == name).expect("just seen");
        choose(&mut self.s, &choice);
    }

    fn last(&self, chat: &str) -> String {
        self.vault.chat(chat).pop().map(|(_, text)| text).unwrap_or_default()
    }

    fn at(&self) -> Route {
        self.s.nav.route().clone()
    }
}

#[test]
fn each_opening_is_a_new_private_session_and_old_ones_go() {
    let mut app = App::new();
    let old = |days: i64| roostr_chat::live::now_ms() - days * 86_400_000;
    for (id, days) in [("week-old", 8), ("yesterdays", 1)] {
        app.vault.put(id, "finder_session", vec![]);
        app.vault.edit(id, |o| o.updated_at = old(days));
    }
    set_open(&mut app.s, true);
    let first = app.session();
    let made = app.vault.object(&first).unwrap();
    assert_eq!((made.field_str("finder_space"), made.channel()), ("sp", ""), "for this space, in none");
    app.until("the old one gone", |app| app.vault.object("week-old").is_none());
    assert!(app.vault.object("yesterdays").is_some());
    set_open(&mut app.s, false);
    assert_eq!(shown(&app.s), None);
    set_open(&mut app.s, true);
    let second = app.session();
    assert_ne!(first, second);
    new_chat(&mut app.s);
    assert_ne!(second, app.session());
}

#[test]
fn a_session_that_cannot_be_made_says_why_and_can_be_tried_again() {
    let mut app = App::new();
    app.vault.refuse(Some("the disk is full"));
    set_open(&mut app.s, true);
    app.until("why", |app| app.stage() == Stage::Failed("the disk is full".into()));
    app.settle();
    assert_ne!(app.stage(), Stage::Starting, "it waits for the person");
    app.vault.refuse(None);
    new_chat(&mut app.s);
    app.session();
}

#[test]
fn without_a_model_the_pages_the_words_name_are_offered_and_open() {
    let (mut app, chat) = App::open();
    app.say(&chat, "open the hunter overview");
    app.until("cards", |app| !app.choices().is_empty());
    assert_eq!(app.choices().iter().map(|c| (c.id.as_str(), c.kind)).collect::<Vec<_>>(), [("hunt", Kind::Open)]);
    assert!(app.last(&chat).contains("Finder has no Anthropic login"), "{}", app.last(&chat));
    app.press("Hunter Overview");
    app.until("the page", |app| app.at() == Route::Object("hunt".into()));
    app.until("opened", |app| app.last(&chat).starts_with("Opened"));
    app.settle();
    assert_eq!(app.vault.chat(&chat).len(), 4, "asked, offered, pressed, opened - each once");
    // The same buttons again are pressable again.
    app.say(&chat, "the hunter overview once more");
    app.press("Hunter Overview");
    // Nothing named: said, not guessed.
    app.until("opened", |app| app.last(&chat).starts_with("Opened"));
    app.say(&chat, "something unheard of");
    app.until("an answer", |app| app.last(&chat).contains("no page's name matches"));
}

#[test]
fn claude_searches_makes_a_page_and_hands_over_once_confirmed() {
    let (mut app, chat) = App::open();
    app.vault.sign_in();
    let claude = Claude::new(vec![
        calls("find_pages", json!({ "query": "hunter" })),
        calls("show_pages", json!({ "prompt": "Which one?", "page_ids": ["hunt"] })),
        calls("new_page", json!({ "name": "PvP notes" })),
        // The agent isn't named, so the person confirms it.
        calls("hand_off", json!({ "page_id": "groceries", "message": "Grant asks: add a pvp note", "sure": true })),
    ]);
    claude.serve(&mut app.s);
    app.say(&chat, "note this about pvp");
    app.press("＋ New page");
    app.until("the question", |app| app.last(&chat).contains("with @Personal Space?"));
    assert_eq!(app.last(&chat), "add a pvp note - on [Groceries](/app/object/groceries), with @Personal Space?");
    app.press("Pick another agent");
    app.until("the agents", |app| app.choices().iter().any(|c| c.kind == Kind::Agent));
    assert!(app.choices().iter().all(|c| c.name != "Finder"), "never to itself");
    app.press("Writer");
    app.until("handed over", |app| app.last(&chat).starts_with("➡️"));
    assert_eq!(app.vault.chat("groceries"), [(FINDER.into(), "@Writer Grant asks: add a pvp note".into())]);
    assert_eq!(app.last(&chat), "➡️ Sent to @Writer on [Groceries](/app/object/groceries).");
    app.until("the page", |app| app.at() == Route::Object("groceries".into()));

    let asked = claude.asked();
    assert_eq!(asked.len(), 4, "the presses on Pick and Writer need no model");
    assert_eq!((&asked[0]["key"], &asked[0]["model"]), (&json!("sk-test"), &json!("claude-opus-5-6")));
    assert_eq!(asked[0]["messages"], json!([{ "role": "user", "content": "note this about pvp" }]));
    let found: Json = serde_json::from_str(asked[1]["messages"][2]["content"][0]["content"].as_str().unwrap()).unwrap();
    assert_eq!(found, json!([{ "id": "hunt", "name": "Hunter Overview", "type": "page" }]));
    let made = asked[3]["messages"].as_array().unwrap().last().unwrap()["content"][0].clone();
    assert_eq!(made["is_error"], false, "a new page once the person asked for one: {made}");
}

#[test]
fn a_new_page_waits_for_the_person_and_a_failing_claude_falls_back() {
    let (mut app, chat) = App::open();
    app.vault.sign_in();
    let claude = Claude::new(vec![calls("new_page", json!({ "name": "X" }))]);
    claude.serve(&mut app.s);
    app.say(&chat, "groceries please");
    app.until("cards", |app| !app.choices().is_empty());
    let told = &claude.asked()[1]["messages"][2]["content"][0];
    assert_eq!(told["is_error"], true, "{told}");
    assert!(app.last(&chat).contains("Overloaded"), "says why: {}", app.last(&chat));
    assert_eq!(app.choices()[0].id, "groceries");
}

#[test]
fn a_press_that_is_not_sent_says_so_and_the_buttons_come_back() {
    let (mut app, chat) = App::open();
    app.say(&chat, "groceries");
    app.until("cards", |app| !app.choices().is_empty());
    app.vault.refuse(Some("offline"));
    app.press("Groceries");
    assert!(app.choices().is_empty(), "pressed once");
    app.until("why", |app| shown(&app.s).unwrap().trouble == "Not sent: offline");
    assert_eq!(app.choices().len(), 1);
}

/// What the app did on its line.
#[derive(Clone, Default)]
struct Told(Rc<RefCell<Vec<String>>>);

struct FakeLine(Told);

impl Line for FakeLine {
    fn mic(&self, on: bool) {
        self.0.0.borrow_mut().push(format!("mic {on}"));
    }

    fn send(&self, message: Json) {
        self.0.0.borrow_mut().push(message["content"].as_str().unwrap_or("?").to_string());
    }
}

impl Drop for FakeLine {
    fn drop(&mut self) {
        self.0.0.borrow_mut().push("hung up".into());
    }
}

/// An app whose voice lines are the test's: what it did on them, and where to put events.
fn with_voice() -> (App, String, Told, Rc<RefCell<Option<UnboundedSender<Event>>>>) {
    let (mut app, chat) = App::open();
    let (told, events) = (Told::default(), Rc::new(RefCell::new(None)));
    let (heard, put) = (told.clone(), events.clone());
    app.s.slot::<Finder>().line = Rc::new(move |key, session| {
        heard.0.borrow_mut().push(format!("{key} {}", session["audio"]["output"]["voice"]));
        let (tx, rx) = unbounded();
        *put.borrow_mut() = Some(tx);
        Ok((Box::new(FakeLine(heard.clone())) as Box<dyn Line>, rx))
    });
    (app, chat, told, events)
}

#[test]
fn a_request_spoken_is_written_down_done_and_read_out() {
    let (mut app, chat, told, events) = with_voice();
    app.vault.put("openai-sp", "credential", vec![("key_api_key", Value::string("sk-voice"))]);
    app.vault.edit(FINDER, |o| {
        o.fields.insert("voice".into(), Value::string("cedar"));
    });
    hold(&mut app.s);
    app.until("the line", |_| events.borrow().is_some());
    let tell = |event| events.borrow().as_ref().unwrap().unbounded_send(event).unwrap();
    tell(Event::Started);
    tell(Event::Heard("open the hunter overview".into()));
    app.until("live words", |app| shown(&app.s).unwrap().voice == "open the hunter overview");
    let_go(&mut app.s);
    tell(Event::Said("On it".into()));
    app.until("their words", |app| app.vault.chat(&chat).len() == 1);
    app.settle();
    assert!(app.choices().is_empty() && !shown(&app.s).unwrap().thinking, "the voice's to hand over");
    tell(Event::Asked("d1".into()));
    app.settle();
    app.s.rt.advance(Duration::from_secs(1));
    app.until("the result", |_| told.0.borrow().len() == 4);
    let said = "I can't think right now (Finder has no Anthropic login) - these pages match your words. Tap one to open it.";
    assert_eq!(
        *told.0.borrow(),
        ["sk-voice \"cedar\"", "mic true", "mic false", &format!("{said} Options: Hunter Overview.")]
    );
    let by = |author: &str, text: &str| (author.to_string(), text.to_string());
    assert_eq!(app.vault.chat(&chat), [by(ME, "open the hunter overview"), by(FINDER, "On it"), by(FINDER, said)]);
    // Handed over again with nothing new said.
    tell(Event::Asked("d2".into()));
    app.settle();
    app.s.rt.advance(Duration::from_secs(1));
    app.until("an answer", |_| told.0.borrow().len() == 5);
    assert!(told.0.borrow()[4].starts_with("I didn't catch that"));
    // A minute with nothing said, and the line is gone.
    app.s.rt.advance(Duration::from_secs(61));
    app.until("hung up", |_| told.0.borrow().last().unwrap() == "hung up");
    assert_eq!(shown(&app.s).unwrap().voice, "");
}

#[test]
fn a_voice_that_cannot_start_says_why_and_closing_finder_hangs_up() {
    let (mut app, chat, told, events) = with_voice();
    hold(&mut app.s);
    let trouble = |app: &App| shown(&app.s).unwrap().trouble;
    app.until("why", |app| trouble(app).starts_with("Voice needs your OpenAI API key"));
    assert!(!shown(&app.s).unwrap().held);
    app.vault.put("openai-sp", "credential", vec![("key_api_key", Value::string("sk-voice"))]);
    hold(&mut app.s);
    assert_eq!(trouble(&app), "");
    app.until("the line", |_| events.borrow().is_some());
    events.borrow().as_ref().unwrap().unbounded_send(Event::Heard("half a".into())).unwrap();
    app.settle();
    set_open(&mut app.s, false);
    app.until("what was said", |app| app.vault.chat(&chat) == [(ME.to_string(), "half a".to_string())]);
    assert_eq!(told.0.borrow().last().unwrap(), "hung up");
}
