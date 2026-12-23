//! One answer of Finder's: with the space's Finder agent (its System prompt, Model and Anthropic
//! login, all synced objects) it asks Claude, searches the space's pages in this app's own copy,
//! shows cards and buttons, and hands off by posting "@Agent …" as Finder on the page's chat -
//! the @ wakes that agent wherever it runs.
//!
//! With no model to ask (offline, no login, a model the app can't call) it still shows the pages
//! the words name, as cards that open the page.

use anyhow::{Context as _, Result, bail};
use roostr_chat::chat::{ChatMessage, object_chat_messages};
use roostr_chat::live::now_ms;
use roostr_core::types::{Object, QueryRow, Value, field_str};
use roostr_core::{State, api};
use roostr_rt::AsyncCx;
use serde::{Deserialize, Serialize};
use serde_json::{Value as Json, json};

use crate::pages::{self, finder_id};
use crate::{Choice, Finder, Kind, claude, mutate};

/// Tool calls one answer may make before it must reply.
const MAX_STEPS: usize = 6;
/// The name on the card for a new page, which is also what a tap on it says.
const NEW_PAGE: &str = "＋ New page";

/// A hand-off waiting on [✅ Do it].
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Pending {
    page: String,
    agent: String,
    message: String,
}

/// What one answer works with.
struct Answer<'a> {
    cx: &'a AsyncCx<State>,
    chat: Object,
    space: String,
    space_name: String,
    finder: Object,
    /// The space's objects, and the pages made on the way.
    rows: Vec<QueryRow>,
    /// The buttons on show when it was asked.
    offered: Vec<Choice>,
    pending: Option<Pending>,
    /// What it answered, for the voice to say.
    said: Vec<String>,
    offers: Vec<Choice>,
}

/// Answers the person's newest message in the session `chat`, and says what it answered in words
/// to speak. Whoever calls it noted the message as answered.
pub(crate) async fn answer(cx: &AsyncCx<State>, chat: &str, space: &str) -> String {
    let turn = cx.update(|s| s.slot::<Finder>().session(chat).map(|session| session.turn.clone()));
    let _mine = match &turn {
        Some(turn) => Some(turn.lock().await),
        None => None,
    };
    let busy = |busy| {
        cx.update(|s| {
            if let Some(session) = s.slot::<Finder>().session(chat) {
                session.busy = busy;
            }
        })
    };
    busy(true);
    let words = match run(cx, chat, space).await {
        Ok(words) => words,
        Err(error) => {
            log::warn!("[finder] {error:#}");
            let why: String = format!("Finder couldn't run: {error}").chars().take(400).collect();
            let line = json!({ "object_id": chat, "text": why, "as_author": finder_id(space) });
            if mutate(cx, "chat_post", line).await.is_err() {
                cx.update(|s| s.slot::<Finder>().trouble = why.clone());
            }
            why
        }
    };
    busy(false);
    words
}

async fn run(cx: &AsyncCx<State>, chat: &str, space: &str) -> Result<String> {
    let chat = fetch(cx, chat).await?;
    let finder = fetch(cx, &finder_id(space))
        .await
        .ok()
        .filter(|o| !o.deleted)
        .context("this space has no Finder yet - its computer adds one")?;
    let body = json!({ "filters": [{ "key": "channel", "condition": "equal", "value": space }] });
    let rows = cx.update(|s| api::query_all(body, s)).await?;
    let space_name = fetch(cx, space).await.map(|o| o.name().to_string()).unwrap_or_default();
    let messages = object_chat_messages(&chat);
    // The person's newest: what the voice said after it (as Finder) is not a request.
    let asked = messages.iter().rfind(|m| m.author != finder.id);
    let asked = asked.map(|m| m.text.trim().to_string()).unwrap_or_default();
    let mut answer = Answer {
        cx,
        offered: serde_json::from_str(chat.field_str("finder_options")).unwrap_or_default(),
        pending: serde_json::from_str(chat.field_str("finder_pending")).ok(),
        chat,
        space: space.to_string(),
        space_name,
        finder,
        rows,
        said: Vec::new(),
        offers: Vec::new(),
    };
    let tapped = answer.offered.iter().find(|o| o.name == asked).cloned();
    let done = match tapped {
        Some(choice) => answer.press(&choice).await?,
        None => false,
    };
    if !done && let Err(why) = answer.think(&messages, &asked).await {
        answer.offline(&asked, &why.to_string()).await?;
    }
    Ok(spoken(&answer.said, &answer.offers))
}

async fn fetch(cx: &AsyncCx<State>, id: &str) -> Result<Object> {
    cx.update(|s| s.store.fetch_object(id)).await
}

impl Answer<'_> {
    fn row(&self, id: &str) -> Option<&QueryRow> {
        self.rows.iter().find(|r| r.id == id)
    }

    fn page(&self, id: &str) -> Option<&QueryRow> {
        self.row(id).filter(|r| pages::is_page(&r.type_key))
    }

    async fn say(&mut self, text: &str) -> Result<()> {
        self.post(&self.chat.id, text).await?;
        self.said.push(text.to_string());
        Ok(())
    }

    /// Posts on an object's chat as Finder.
    async fn post(&self, object: &str, text: &str) -> Result<()> {
        let line = json!({ "object_id": object, "text": text, "as_author": self.finder.id });
        mutate(self.cx, "chat_post", line).await.map(drop)
    }

    async fn set(&self, key: &str, value: &str) -> Result<()> {
        let value = Value::string(value);
        self.cx.update(|s| api::note::set_field(&self.chat.id, key, value, s)).await.map(drop)
    }

    /// Writes the buttons under Finder's next message, and that message.
    async fn offer(&mut self, line: &str, choices: Vec<Choice>) -> Result<()> {
        let written = serde_json::to_string(&choices)?;
        self.set("finder_options", &written).await?;
        self.say(line).await?;
        self.offers = choices;
        // The same buttons as those just pressed show again.
        self.cx.update(|s| {
            if let Some(session) = s.slot::<Finder>().session(&self.chat.id)
                && session.tapped == written
            {
                session.tapped.clear();
            }
        });
        Ok(())
    }

    fn card(&self, row: &QueryRow, kind: Kind) -> Choice {
        Choice {
            id: row.id.clone(),
            name: field_str(&row.fields, "name").to_string(),
            kind,
            type_key: if kind == Kind::Agent { String::new() } else { row.type_key.clone() },
            icon: field_str(&row.fields, "iconEmoji").to_string(),
        }
    }

    /// Three of `ids` as cards, and one for a new page.
    async fn offer_pages(&mut self, line: &str, ids: &[String]) -> Result<()> {
        let pages = ids.iter().filter_map(|id| self.page(id)).take(3);
        let mut cards: Vec<Choice> = pages.map(|r| self.card(r, Kind::Page)).collect();
        cards.push(Choice { id: "new".into(), name: NEW_PAGE.into(), kind: Kind::New, ..Choice::default() });
        self.offer(line, cards).await
    }

    /// Opens `page` in the person's app, which follows the session's hand-off, and says `line`.
    async fn go(&mut self, page: &str, line: &str) -> Result<()> {
        self.set("finder_handoff", &json!({ "page": page, "at": now_ms() }).to_string()).await?;
        self.set("finder_options", "").await?;
        self.set("finder_pending", "").await?;
        self.say(line).await
    }

    async fn open_page(&mut self, id: &str, name: &str) -> Result<()> {
        self.go(id, &format!("Opened {}.", pages::page_link(id, name))).await
    }

    /// Posts the request on the page as Finder, tagging the agent, and opens the page.
    async fn send(&mut self, p: &Pending) -> Result<()> {
        let page = match self.row(&p.page) {
            Some(row) => Some(field_str(&row.fields, "name").to_string()),
            None => fetch(self.cx, &p.page).await.ok().filter(|o| !o.deleted).map(|o| o.name().to_string()),
        };
        let agent = self.row(&p.agent).map(|r| field_str(&r.fields, "name").to_string());
        let (Some(page), Some(agent)) = (page, agent) else {
            return self.say("That page or agent is gone - tell me again what you need.").await;
        };
        self.post(&p.page, &format!("@{agent} {}", p.message)).await?;
        let line = format!("➡️ Sent to @{agent} on {}.", pages::page_link(&p.page, &page));
        self.go(&p.page, &line).await
    }

    /// Does what a button says when that needs no model. True when done.
    async fn press(&mut self, choice: &Choice) -> Result<bool> {
        match (choice.kind, self.pending.clone()) {
            (Kind::Open, _) => self.open_page(&choice.id, &choice.name).await?,
            (Kind::Page | Kind::New, _) | (_, None) => return Ok(false),
            (Kind::Do, Some(pending)) => self.send(&pending).await?,
            (Kind::PickAgent, Some(_)) => {
                let agents = pages::agents(&self.rows).map(|a| self.card(a, Kind::Agent)).collect();
                self.offer("Which agent?", agents).await?;
            }
            (Kind::Agent, Some(pending)) => {
                self.send(&Pending { agent: choice.id.clone(), ..pending }).await?;
            }
        }
        Ok(true)
    }

    /// No model to ask: the pages the words name, as cards that open them.
    async fn offline(&mut self, asked: &str, why: &str) -> Result<()> {
        log::info!("[finder] answering without the model: {why}");
        let hits = pages::rank_pages(&self.rows, &self.space, asked, 3);
        if hits.is_empty() {
            let line = format!("I can't think right now ({why}), and no page's name matches those words. Try again when you're online, or use words from the page's name.");
            return self.say(&line).await;
        }
        let cards = hits.iter().filter_map(|h| self.page(&h.id)).map(|r| self.card(r, Kind::Open)).collect();
        let line = format!("I can't think right now ({why}) - these pages match your words. Tap one to open it.");
        self.offer(&line, cards).await
    }

    /// The key the Finder agent calls Claude with: its first Anthropic credential that has one.
    async fn model_key(&self) -> Result<String> {
        let ids = self.finder.field("credentials").map(Value::link_ids).unwrap_or_default();
        let mut empty = None;
        for id in ids {
            let Ok(login) = fetch(self.cx, &id).await else {
                continue;
            };
            if login.deleted || login.field_str("service") != "anthropic" {
                continue;
            }
            if let Some(key) = claude::anthropic_key(&login.fields, now_ms()) {
                return Ok(key);
            }
            empty.get_or_insert(login.name().to_string());
        }
        match empty {
            Some(name) => bail!("the \"{name}\" login isn't signed in"),
            None => bail!("Finder has no Anthropic login"),
        }
    }

    /// What the model is told: the agent's prompt, the space, its agents, what is on show.
    async fn system(&self) -> String {
        let prompt = match self.finder.field("prompt").map(Value::link_ids).unwrap_or_default().first() {
            Some(id) => fetch(self.cx, id).await.map(|o| paragraphs(&o)).unwrap_or_default(),
            None => String::new(),
        };
        let mut parts = vec![
            prompt,
            format!("This space: {} (id {}).", self.space_name, self.space),
            "When the person only wants to find, see, open or look something up, open the page with open_page once they picked it (or it is the one clear match) - never hand it to an agent. Hand off only when an agent has work to do.".into(),
            format!("Its agents:\n{}", pages::roster(&self.rows)),
        ];
        if !self.offered.is_empty() {
            parts.push(format!("Buttons you last showed (name → id): {}. When the person picks one - in words (\"yes\", \"do it\", \"the second one\", a page's name) - call press with its id.", self.buttons()));
        }
        if let Some(p) = &self.pending {
            parts.push(format!("Waiting on the person's yes: \"{}\" on page {} with agent {}.", p.message, p.page, p.agent));
        }
        parts.retain(|p| !p.is_empty());
        parts.join("\n\n")
    }

    fn buttons(&self) -> String {
        self.offered.iter().map(|o| format!("{} → {}", o.name, o.id)).collect::<Vec<_>>().join("; ")
    }

    /// The model's turns: search, cards, open or hand off. An `Err` means it couldn't be asked;
    /// [`Self::offline`] answers then.
    async fn think(&mut self, messages: &[ChatMessage], asked: &str) -> Result<()> {
        let model = claude::model_of(&self.finder.fields);
        let key = self.model_key().await?;
        let system = self.system().await;
        let mut turns = turns(messages, &self.finder.id);
        let mut steps = Steps { new: asked == NEW_PAGE, found: Vec::new() };
        for _ in 0..MAX_STEPS {
            let (key, model, system, said) = (key.clone(), model.clone(), system.clone(), turns.clone());
            let reply = self.cx.update(|s| {
                let url = s.slot::<Finder>().claude.clone();
                s.rt.background(async move { claude::call(&url, &key, &model, &system, &said).await })
            });
            let reply = reply.await?;
            if reply.tool_uses.is_empty() {
                let text = reply.text.trim();
                // Show, don't ask: pages it found go out as cards, whatever it wrote.
                if !steps.found.is_empty() {
                    let line = text.lines().next().filter(|l| !l.is_empty()).unwrap_or("Which page?");
                    self.offer_pages(line, &steps.found).await?;
                } else if !text.is_empty() {
                    self.say(text).await?;
                }
                return Ok(());
            }
            let mut results: Vec<Json> = Vec::new();
            for call in &reply.tool_uses {
                let (content, wrong) = match self.step(&call.name, &call.input, &mut steps).await? {
                    Step::Done => return Ok(()),
                    Step::Tell(content) => (content, false),
                    Step::Wrong(why) => (why, true),
                };
                results.push(json!({ "type": "tool_result", "tool_use_id": call.id, "content": content, "is_error": wrong }));
            }
            turns.push(json!({ "role": "assistant", "content": reply.content }));
            turns.push(json!({ "role": "user", "content": results }));
        }
        if steps.found.is_empty() {
            self.say("I couldn't find where this goes - tell me the page's name.").await
        } else {
            self.offer_pages("Which page?", &steps.found).await
        }
    }

    /// One tool the model called.
    async fn step(&mut self, tool: &str, input: &Json, steps: &mut Steps) -> Result<Step> {
        let arg = |k: &str| input[k].as_str().unwrap_or_default().trim().to_string();
        let or = |k: &str, none: &str| Some(arg(k)).filter(|v| !v.is_empty()).unwrap_or_else(|| none.to_string());
        Ok(match tool {
            "press" => {
                let id = arg("id");
                let Some(hit) = self.offered.iter().find(|o| o.id == id).cloned() else {
                    return Ok(Step::Wrong(format!("no button with id {id}; the buttons are: {}", self.buttons())));
                };
                if self.press(&hit).await? {
                    return Ok(Step::Done);
                }
                // A page card or New page: the model goes on with it, as when it is tapped.
                steps.new |= hit.kind == Kind::New;
                let kind = if hit.kind == Kind::New { "new" } else { "page" };
                Step::Tell(format!("they picked {} ({kind}, id {})", hit.name, hit.id))
            }
            "find_pages" => {
                let hits = pages::rank_pages(&self.rows, &self.space, &arg("query"), 8);
                steps.found = hits.iter().map(|h| h.id.clone()).collect();
                let list = hits.iter().map(|h| json!({ "id": h.id, "name": h.name, "type": h.type_key }));
                Step::Tell(Json::Array(list.collect()).to_string())
            }
            "show_pages" => {
                let ids: Vec<String> = match input["page_ids"].as_array() {
                    Some(ids) => ids.iter().filter_map(|v| v.as_str().map(str::to_string)).collect(),
                    None => steps.found.clone(),
                };
                self.offer_pages(&or("prompt", "Which page?"), &ids).await?;
                Step::Done
            }
            "new_page" if !steps.new => Step::Wrong(
                "not yet: show_pages first; a new page is made only after the person taps '+ New page'".into(),
            ),
            "new_page" => {
                let name = or("name", "New page");
                let fields = [("channel".to_string(), Value::string(&self.space))].into();
                match self.cx.update(|s| api::note::create(&name, Some("page"), Some(fields), s)).await {
                    Ok(id) => {
                        let now = now_ms();
                        let told = json!({ "id": id, "name": name }).to_string();
                        self.rows.push(QueryRow {
                            id,
                            type_key: "page".into(),
                            created_at: now,
                            updated_at: now,
                            fields: [
                                ("name".to_string(), Value::string(&name)),
                                ("channel".to_string(), Value::string(&self.space)),
                            ]
                            .into(),
                            ..QueryRow::default()
                        });
                        Step::Tell(told)
                    }
                    Err(why) => Step::Wrong(format!("could not make the page: {why}")),
                }
            }
            "open_page" => {
                let id = arg("page_id");
                let Some(name) = self.page(&id).map(|r| field_str(&r.fields, "name").to_string()) else {
                    return Ok(Step::Wrong("page_id must be a page id from find_pages".into()));
                };
                self.open_page(&id, &name).await?;
                Step::Done
            }
            "hand_off" => {
                let (Some(page), message) = (self.page(&arg("page_id")), arg("message")) else {
                    return Ok(Step::Wrong(NO_PAGE.into()));
                };
                if message.is_empty() {
                    return Ok(Step::Wrong(NO_PAGE.into()));
                }
                let taker = pages::hand_off_agent(&self.rows, page, &self.space, &self.space_name, &arg("agent_id"));
                let Some((agent, fallback)) = taker else {
                    return Ok(Step::Wrong("this space has no agent to take it".into()));
                };
                let page_link = pages::page_link(&page.id, field_str(&page.fields, "name"));
                let pending = Pending { page: page.id.clone(), agent, message };
                if input["sure"].as_bool() == Some(true) && !fallback {
                    self.send(&pending).await?;
                } else {
                    self.confirm(pending, &page_link).await?;
                }
                Step::Done
            }
            other => Step::Wrong(format!("no tool {other}")),
        })
    }

    /// Asks before handing over: [✅ Do it] or another agent.
    async fn confirm(&mut self, pending: Pending, page: &str) -> Result<()> {
        self.set("finder_pending", &serde_json::to_string(&pending)?).await?;
        let agent = self.row(&pending.agent).map(|r| field_str(&r.fields, "name").to_string()).unwrap_or_default();
        // "Grant asks: add …" reads "add …" here.
        let request = match pending.message.find("asks:") {
            Some(at) if at < 40 => pending.message[at + 5..].trim(),
            _ => &pending.message,
        };
        let button = |id: &str, name: &str, kind| Choice { id: id.into(), name: name.into(), kind, ..Choice::default() };
        let choices = vec![
            button("do", "✅ Do it", Kind::Do),
            button("pick", "Pick another agent", Kind::PickAgent),
        ];
        self.offer(&format!("{request} - on {page}, with @{agent}?"), choices).await
    }
}

const NO_PAGE: &str = "page_id must be a page id from find_pages or new_page, and message not empty";

/// What the model's steps so far found.
struct Steps {
    /// The person asked for a new page.
    new: bool,
    /// The pages its last search named.
    found: Vec<String>,
}

enum Step {
    /// The person has their answer.
    Done,
    /// The model goes on with this.
    Tell(String),
    /// The model called it wrongly: why.
    Wrong(String),
}

/// The chat's last messages as the model's turns, from a person's to a person's.
fn turns(messages: &[ChatMessage], finder: &str) -> Vec<Json> {
    let last = &messages[messages.len().saturating_sub(12)..];
    let theirs = |m: &ChatMessage| m.author != finder;
    let (Some(from), Some(to)) = (last.iter().position(theirs), last.iter().rposition(theirs)) else {
        return Vec::new();
    };
    let role = |m| if theirs(m) { "user" } else { "assistant" };
    last[from..=to].iter().map(|m| json!({ "role": role(m), "content": m.text })).collect()
}

/// The prompt object's text: its paragraphs, not its chat.
fn paragraphs(o: &Object) -> String {
    let texts = o.blocks.iter().filter_map(|b| b.content.text.as_ref().map(|t| t.text.as_str()));
    texts.collect::<Vec<_>>().join("\n").trim().to_string()
}

/// What Finder answered, then its buttons, as words to speak.
fn spoken(said: &[String], offers: &[Choice]) -> String {
    let mut words = said.iter().map(|text| plain(text)).collect::<Vec<_>>().join(" ");
    let names: Vec<&str> = offers
        .iter()
        .map(|o| if o.kind == Kind::New { "a new page" } else { o.name.as_str() })
        .collect();
    let confirms = offers.iter().any(|o| o.kind == Kind::Do);
    if let (Some((last, rest)), false) = (names.split_last(), confirms) {
        let list = if rest.is_empty() { last.to_string() } else { format!("{}, or {last}", rest.join(", ")) };
        words.push_str(&format!(" Options: {list}."));
    }
    if words.is_empty() { "Done.".to_string() } else { words }
}

/// Chat text as speech: `[Name](/app/object/…)` reads "Name", `@Agent` reads "Agent", arrows and
/// ticks go.
fn plain(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some((before, link)) = rest.split_once('[') {
        let Some((name, after)) = link.split_once("](") else {
            break;
        };
        let Some((_, after)) = after.split_once(')') else {
            break;
        };
        out.push_str(before);
        out.push_str(name);
        rest = after;
    }
    out.push_str(rest);
    out.replace('@', "").replace("➡️", "").replace("✅", "").trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_answer_reads_aloud_without_its_markup() {
        let sent = "➡️ Sent to @Grant Private Space on [Hunter Overview](/app/object/abc).".to_string();
        assert_eq!(spoken(&[sent], &[]), "Sent to Grant Private Space on Hunter Overview.");
        let card = |name: &str, kind| Choice { name: name.into(), kind, ..Choice::default() };
        let pages = [card("Groceries", Kind::Page), card("Hunter Overview", Kind::Page), card(NEW_PAGE, Kind::New)];
        assert_eq!(
            spoken(&["Which page?".into()], &pages),
            "Which page? Options: Groceries, Hunter Overview, or a new page."
        );
        assert_eq!(spoken(&["Add it?".into()], &[card("✅ Do it", Kind::Do)]), "Add it?");
    }
}
