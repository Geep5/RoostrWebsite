//! A talk with Finder's voice, as rules alone: [`Talk::step`] takes what happened and says what
//! to do about it. No sound, no network, no clock of its own.

use std::time::Duration;

use web_time::Instant;

/// The words of a hand-over may still be arriving: it carries no text itself.
const SETTLE: Duration = Duration::from_millis(800);
/// A turn with no new words for this long is finished.
const TURN_DONE: Duration = Duration::from_millis(1500);
/// A line with nothing said on it closes after this long.
pub const IDLE: Duration = Duration::from_secs(60);
/// A line never lasts longer, so a forgotten one can't bill for hours.
const LONGEST: Duration = Duration::from_secs(600);

#[derive(Clone, Debug, Default, PartialEq)]
pub enum Phase {
    #[default]
    Off,
    Connecting,
    /// It hears the person while the button is held.
    Listening,
    /// Finder works on what was asked.
    Thinking,
    Speaking,
    Failed(String),
}

/// What the voice service tells.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    Started,
    /// A piece of what the person said.
    Heard(String),
    /// A piece of what the voice said.
    Said(String),
    /// It hands work over; the result goes back with this id.
    Asked(String),
    Failed(String),
    Closed,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Input {
    /// The talk button went down.
    Hold,
    LetGo,
    Line(Event),
    /// Finder has the result of the work `id`.
    Answered { id: String, words: String },
    /// The time [`Talk::next`] named came.
    Tick,
    Stop,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Job {
    /// Open a line; its [`Event`]s come back as [`Input::Line`].
    Open,
    /// Whether the microphone reaches the line.
    Mic(bool),
    /// A finished turn, the person's or the voice's: write it in the chat.
    Write { person: bool, text: String },
    /// Answer the person's last message, once what was written before it is in the chat.
    Answer(String),
    /// Have the voice say a result.
    Say { id: String, words: String },
    HangUp,
}

#[derive(Clone, Debug, Default)]
pub struct Talk {
    pub phase: Phase,
    /// The talk button is held.
    pub held: bool,
    /// The person's turn so far, and when its last words came.
    heard: Turn,
    /// The voice's.
    said: Turn,
    /// When the line was asked for, while there is one.
    since: Option<Instant>,
    /// The service hears.
    ready: bool,
    /// When anything last happened.
    active: Option<Instant>,
    /// Work handed over, waiting for its last words.
    asked: Vec<(Instant, String)>,
    /// Work Finder is at.
    work: Vec<String>,
    /// The voice's next turn reads out a result, which is in the chat already.
    reading: bool,
}

#[derive(Clone, Debug, Default)]
struct Turn {
    text: String,
    at: Option<Instant>,
}

impl Turn {
    fn add(&mut self, text: &str, now: Instant) {
        self.text.push_str(text);
        self.at = Some(now);
    }

    fn done(&self) -> Option<Instant> {
        self.at.map(|at| at + TURN_DONE)
    }

    fn take(&mut self) -> String {
        std::mem::take(self).text.trim().to_string()
    }
}

impl Talk {
    /// What the view says of it.
    pub fn line(&self) -> String {
        let words = |turn: &Turn, none: &str| match turn.text.trim() {
            "" => none.to_string(),
            text => text.to_string(),
        };
        match &self.phase {
            Phase::Off => String::new(),
            Phase::Connecting => "Connecting…".to_string(),
            Phase::Listening if self.held => words(&self.heard, "Listening…"),
            Phase::Listening => words(&self.heard, "Hold 🎙 to talk"),
            Phase::Thinking => words(&self.heard, "Thinking…"),
            Phase::Speaking => words(&self.said, "Speaking…"),
            Phase::Failed(why) => why.clone(),
        }
    }

    /// When to come back with [`Input::Tick`].
    pub fn next(&self) -> Option<Instant> {
        let turns = [self.heard.done().filter(|_| !self.held), self.said.done()];
        let asked = self.asked.iter().map(|(at, _)| *at);
        turns.into_iter().chain([self.ends()]).flatten().chain(asked).min()
    }

    /// When the line closes by itself.
    fn ends(&self) -> Option<Instant> {
        let longest = self.since? + LONGEST;
        let quiet = !self.held && self.work.is_empty() && self.asked.is_empty();
        Some(match self.active {
            Some(active) if quiet => longest.min(active + IDLE),
            _ => longest,
        })
    }

    pub fn step(&mut self, input: Input, now: Instant) -> Vec<Job> {
        let mut jobs = Vec::new();
        if !matches!(input, Input::Tick) {
            self.active = Some(now);
        }
        match input {
            Input::Hold => {
                self.held = true;
                if self.since.is_none() {
                    self.since = Some(now);
                    jobs.push(Job::Open);
                }
                self.phase = if self.ready { Phase::Listening } else { Phase::Connecting };
                jobs.push(Job::Mic(true));
            }
            Input::LetGo if self.held => {
                self.held = false;
                if self.heard.at.is_some() {
                    self.heard.at = Some(now);
                }
                jobs.push(Job::Mic(false));
            }
            Input::LetGo => {}
            Input::Line(event) => self.told(event, now, &mut jobs),
            Input::Answered { id, words } => {
                let Some(at) = self.work.iter().position(|w| *w == id) else {
                    return jobs;
                };
                self.work.remove(at);
                if self.since.is_some() {
                    self.voice_done(&mut jobs);
                    self.reading = true;
                    jobs.push(Job::Say { id, words });
                }
                self.rest();
            }
            Input::Tick => self.tick(now, &mut jobs),
            Input::Stop => {
                self.end(&mut jobs);
                self.phase = Phase::Off;
            }
        }
        jobs
    }

    fn told(&mut self, event: Event, now: Instant, jobs: &mut Vec<Job>) {
        match event {
            Event::Started => {
                self.ready = true;
                self.rest();
            }
            // The person talks again: the voice's turn before is over.
            Event::Heard(text) => {
                self.voice_done(jobs);
                self.heard.add(&text, now);
                self.rest();
            }
            Event::Said(text) => {
                self.person_done(jobs);
                self.said.add(&text, now);
                if !self.held {
                    self.go(Phase::Speaking);
                }
            }
            Event::Asked(id) => {
                self.asked.push((now + SETTLE, id));
                self.rest();
            }
            Event::Failed(why) => self.go(Phase::Failed(why)),
            Event::Closed => self.end(jobs),
        }
    }

    fn tick(&mut self, now: Instant, jobs: &mut Vec<Job>) {
        if self.ends().is_some_and(|at| at <= now) {
            return self.end(jobs);
        }
        if !self.held && self.heard.done().is_some_and(|at| at <= now) {
            self.person_done(jobs);
        }
        if self.said.done().is_some_and(|at| at <= now) {
            self.voice_done(jobs);
            self.rest();
        }
        if self.asked.iter().any(|(at, _)| *at <= now) {
            self.hand_over(jobs);
        }
    }

    /// The work asked for goes to Finder, after the words before it.
    fn hand_over(&mut self, jobs: &mut Vec<Job>) {
        self.person_done(jobs);
        self.voice_done(jobs);
        for (_, id) in std::mem::take(&mut self.asked) {
            self.work.push(id.clone());
            jobs.push(Job::Answer(id));
        }
        self.rest();
    }

    /// The line is over. What was said and asked on it still counts.
    fn end(&mut self, jobs: &mut Vec<Job>) {
        self.hand_over(jobs);
        if self.since.take().is_some() {
            jobs.push(Job::HangUp);
        }
        self.held = false;
        self.ready = false;
        self.reading = false;
        self.work.clear();
        self.rest();
    }

    fn person_done(&mut self, jobs: &mut Vec<Job>) {
        let text = self.heard.take();
        if !text.is_empty() {
            jobs.push(Job::Write { person: true, text });
        }
    }

    fn voice_done(&mut self, jobs: &mut Vec<Job>) {
        let text = self.said.take();
        if !text.is_empty() && !std::mem::take(&mut self.reading) {
            jobs.push(Job::Write { person: false, text });
        }
    }

    /// The phase when nobody speaks.
    fn rest(&mut self) {
        self.go(match (self.since, self.ready) {
            (None, _) => Phase::Off,
            (_, false) => Phase::Connecting,
            _ if self.held || (self.asked.is_empty() && self.work.is_empty()) => Phase::Listening,
            _ => Phase::Thinking,
        });
    }

    /// Why it failed stays until the person talks again.
    fn go(&mut self, phase: Phase) {
        if !matches!(self.phase, Phase::Failed(_)) {
            self.phase = phase;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A talk whose clock the test moves.
    struct Test {
        talk: Talk,
        now: Instant,
    }

    impl Test {
        fn new() -> Self {
            Self { talk: Talk::default(), now: Instant::now() }
        }

        fn on_the_line() -> Self {
            let mut t = Self::new();
            t.step(Input::Hold);
            t.line(Event::Started);
            t
        }

        fn step(&mut self, input: Input) -> Vec<Job> {
            self.talk.step(input, self.now)
        }

        fn line(&mut self, event: Event) -> Vec<Job> {
            self.step(Input::Line(event))
        }

        fn heard(&mut self, text: &str) -> Vec<Job> {
            self.line(Event::Heard(text.into()))
        }

        fn said(&mut self, text: &str) -> Vec<Job> {
            self.line(Event::Said(text.into()))
        }

        /// Time passes, with every tick asked for on the way.
        fn wait(&mut self, by: Duration) -> Vec<Job> {
            let (until, mut jobs) = (self.now + by, Vec::new());
            while let Some(at) = self.talk.next().filter(|at| *at <= until) {
                self.now = at;
                jobs.extend(self.step(Input::Tick));
            }
            self.now = until;
            jobs
        }
    }

    fn person(text: &str) -> Job {
        Job::Write { person: true, text: text.into() }
    }

    fn voice(text: &str) -> Job {
        Job::Write { person: false, text: text.into() }
    }

    const SECOND: Duration = Duration::from_secs(1);

    #[test]
    fn a_request_is_written_down_worked_on_and_answered_aloud() {
        let mut t = Test::new();
        assert_eq!(t.talk.phase, Phase::Off);
        assert_eq!(t.step(Input::Hold), [Job::Open, Job::Mic(true)]);
        assert_eq!(t.talk.phase, Phase::Connecting);
        t.line(Event::Started);
        assert_eq!(t.talk.line(), "Listening…");
        t.heard("add milk ");
        t.heard("to the groceries");
        assert_eq!(t.talk.line(), "add milk to the groceries", "live words");
        assert_eq!(t.step(Input::LetGo), [Job::Mic(false)]);
        assert_eq!(t.said("On it"), [person("add milk to the groceries")]);
        assert_eq!((&t.talk.phase, t.talk.line().as_str()), (&Phase::Speaking, "On it"));
        t.line(Event::Asked("d1".into()));
        // The end of what was said still arrives before the work starts.
        assert_eq!(t.wait(SETTLE), [voice("On it"), Job::Answer("d1".into())]);
        assert_eq!(t.talk.phase, Phase::Thinking);
        // Long work is not idling.
        assert_eq!(t.wait(100 * SECOND), []);
        let words = "Added.".to_string();
        assert_eq!(
            t.step(Input::Answered { id: "d1".into(), words: words.clone() }),
            [Job::Say { id: "d1".into(), words }]
        );
        // Its read-out is Finder's message already; what it says next is not.
        t.said("I added it.");
        assert_eq!(t.wait(2 * SECOND), []);
        assert_eq!(t.talk.phase, Phase::Listening);
        t.said("Anything else?");
        assert_eq!(t.wait(2 * SECOND), [voice("Anything else?")]);
    }

    #[test]
    fn a_turn_ends_with_the_button_up_and_no_more_words() {
        let mut t = Test::on_the_line();
        t.heard("so");
        assert_eq!(t.wait(10 * SECOND), [], "a pause while holding is not the end");
        t.step(Input::LetGo);
        t.wait(SECOND);
        t.heard(" the notes");
        assert_eq!(t.wait(SECOND), []);
        assert_eq!(t.wait(SECOND), [person("so the notes")]);
        assert_eq!(t.said("Which notes?"), []);
        assert_eq!(t.heard("mine"), [voice("Which notes?")], "talking over it ends its turn");
    }

    #[test]
    fn a_quiet_line_closes_and_no_line_lasts() {
        let mut t = Test::on_the_line();
        assert_eq!(t.wait(100 * SECOND), [], "held");
        t.step(Input::LetGo);
        assert_eq!(t.wait(59 * SECOND), []);
        assert_eq!(t.wait(SECOND), [Job::HangUp]);
        assert_eq!((&t.talk.phase, t.talk.next()), (&Phase::Off, None));
        assert_eq!(t.step(Input::Hold), [Job::Open, Job::Mic(true)], "the next press opens another");
        assert_eq!(t.wait(599 * SECOND), []);
        assert_eq!(t.wait(SECOND), [Job::HangUp], "ten minutes, even held");
        assert!(!t.talk.held);
    }

    #[test]
    fn a_failure_says_why_until_the_next_press() {
        let mut t = Test::new();
        t.step(Input::Hold);
        t.line(Event::Failed("No microphone found.".into()));
        assert_eq!(t.line(Event::Closed), [Job::HangUp]);
        assert_eq!(t.talk.phase, Phase::Failed("No microphone found.".into()));
        assert!(!t.talk.held);
        t.step(Input::Hold);
        assert_eq!(t.talk.phase, Phase::Connecting);
        t.step(Input::Stop);
        assert_eq!(t.talk.phase, Phase::Off);
    }

    #[test]
    fn what_was_asked_before_the_line_went_is_still_answered() {
        let mut t = Test::on_the_line();
        t.heard("open the notes");
        t.line(Event::Asked("d1".into()));
        assert_eq!(t.line(Event::Closed), [person("open the notes"), Job::Answer("d1".into()), Job::HangUp]);
        assert_eq!(t.step(Input::Answered { id: "d1".into(), words: "Opened.".into() }), [], "nobody to tell");
    }
}
