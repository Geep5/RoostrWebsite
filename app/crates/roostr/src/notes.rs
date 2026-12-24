//! What is underlined in a page without being part of it: words the dictionary doesn't know, and
//! the problems in a Tool's code.

use std::any::Any;
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use futures::StreamExt as _;
use futures::channel::mpsc::unbounded;
use nsh_base::rich_editor::model::Node;
use nsh_base::rich_editor::state::{
    Decoration, DecorationSet, EditorState, EditorStateConfig, Plugin, PluginKey, PluginSpec, PluginState, Transaction,
};
use nsh_base::rich_editor::view::{EditorSession, SessionEventKind};
use nsh_core::prelude::*;
use roostr_lint::{LintProblem, Severity, lint_tool_code};
use roostr_spell::Misspelling;
use serde_json::{Value, json};

use crate::live::{act, computed, later, peek, read};

/// How long typing pauses before the text is looked at.
const PAUSE: Duration = Duration::from_millis(350);
const SPELLING: &str = "spelling";
const CODE: &str = "code problems";

pub(crate) fn plugins() -> [Plugin; 2] {
    [Arc::new(Notes(SPELLING)), Arc::new(Notes(CODE))]
}

/// Underlines that follow the text as it changes, until they are set again.
struct Notes(&'static str);

impl PluginSpec for Notes {
    fn key(&self) -> PluginKey {
        PluginKey::new(self.0)
    }

    fn init_state(&self, _: &EditorStateConfig, _: &EditorState) -> Option<PluginState> {
        Some(Arc::new(DecorationSet::empty()))
    }

    fn apply_state(&self, tr: &Transaction, value: &PluginState, _: &EditorState, _: &EditorState) -> PluginState {
        if let Some(set) = tr.get_meta_any::<DecorationSet>(self.0) {
            return set;
        }
        match value.downcast_ref::<DecorationSet>() {
            Some(set) if tr.doc_changed() && !set.is_empty() => Arc::new(set.map(&tr.mapping, tr.doc())),
            _ => value.clone(),
        }
    }

    fn decorations(&self, state: &EditorState) -> Option<DecorationSet> {
        notes(state, self.0).map(|set| (*set).clone())
    }
}

fn notes(state: &EditorState, key: &str) -> Option<Arc<DecorationSet>> {
    PluginKey::new(key).get_state::<DecorationSet>(state).filter(|set| !set.is_empty())
}

fn set(session: &EditorSession, key: &str, marks: Vec<Decoration>) {
    let state = session.state();
    if marks.is_empty() && notes(&state, key).is_none() {
        return;
    }
    let mut tr = state.tr();
    let set: Arc<dyn Any + Send + Sync> = Arc::new(DecorationSet::create(state.doc(), marks));
    tr.set_meta_any(key, set);
    tr.set_add_to_history(false);
    let _ = session.dispatch(tr);
}

/// The text blocks named `name`: where their text starts, and it.
fn texts(doc: &Node, name: &str) -> Vec<(usize, Node)> {
    let mut found = Vec::new();
    doc.descendants(&mut |node, pos, _, _| {
        if node.ty().name() == name && node.content().size() > 0 {
            found.push((pos + 1, node.clone()));
        }
        !node.is_textblock()
    });
    found
}

/// The place in the document of the byte `at` of `text`, which starts at `from`.
fn place(text: &str, from: usize, at: usize) -> usize {
    from + text[..at].encode_utf16().count()
}

/// Runs `look` on the document as it is after typing pauses, and once `again` changes.
fn follow<T: PartialEq + 'static, F: Future<Output = Option<Vec<Decoration>>>>(
    session: EditorSession,
    key: &'static str,
    again: Memo<T>,
    look: impl Fn(Node) -> F + 'static,
) {
    let (tell, mut heard) = unbounded::<bool>();
    let typed = tell.clone();
    let listening = session.on(
        SessionEventKind::Update,
        Arc::new(move |_| {
            let _ = typed.unbounded_send(false);
        }),
    );
    effect(move || {
        again.with(|_| ());
        let _ = tell.unbounded_send(true);
    });
    let ended = session.clone();
    cleanup(move || ended.off(listening));
    spawn(async move {
        while heard.next().await.is_some() {
            loop {
                timer(PAUSE).await;
                if heard.try_recv().is_err() {
                    break;
                }
                while heard.try_recv().is_ok() {}
            }
            let doc = session.state().doc().clone();
            let marks = look(doc.clone()).await;
            // Typed on meanwhile: that is looked at next.
            if let Some(marks) = marks.filter(|_| session.state().doc().ptr_eq(&doc)) {
                set(&session, key, marks);
            }
        }
    });
}

/// Underlines the words the dictionary doesn't know.
pub(crate) fn check_spelling(session: EditorSession) {
    later(|s| roostr_spell::ensure_loaded(s));
    let ignored = computed(|| read(|s| roostr_spell::ignored(&s.ui)));
    let class = BTreeMap::from([("class".to_owned(), json!("underline decoration-wavy decoration-[#e2400c]"))]);
    // What was found in a text, so only new ones are looked at.
    type Found = HashMap<String, Vec<Misspelling>>;
    let known: Rc<RefCell<(HashSet<String>, Found)>> = Rc::default();
    follow(session, SPELLING, ignored, move |doc| {
        let (class, known) = (class.clone(), known.clone());
        async move {
            let words = peek(|s| roostr_spell::ignored(&s.ui));
            let dictionary = loop {
                match roostr_spell::dictionary() {
                    Some(dictionary) => break dictionary,
                    None => timer(Duration::from_millis(500)).await,
                }
            };
            let lines = texts(&doc, "line");
            if known.borrow().0 != words {
                *known.borrow_mut() = (words.clone(), Found::new());
            }
            let new: HashSet<String> =
                lines.iter().map(|(_, l)| l.text_content()).filter(|t| !known.borrow().1.contains_key(t)).collect();
            if !new.is_empty() {
                let look = async move {
                    let look = |t: String| {
                        let found = dictionary.check_text(&t, &words);
                        (t, found)
                    };
                    new.into_iter().map(look).collect::<Vec<_>>()
                };
                let found = peek(|s| s.rt.background(look)).await;
                known.borrow_mut().1.extend(found);
            }
            let known = &known.borrow().1;
            let mut marks = Vec::new();
            for (start, line) in &lines {
                let text = line.text_content();
                for miss in known.get(&text).into_iter().flatten() {
                    let (from, to) = (place(&text, *start, miss.from), place(&text, *start, miss.to));
                    if !is_name(&doc, from, to) {
                        marks.push(Decoration::inline(from, to, class.clone()));
                    }
                }
            }
            Some(marks)
        }
    });
}

/// Code, addresses and objects' names are no prose.
fn is_name(doc: &Node, from: usize, to: usize) -> bool {
    ["inline_code", "link", "mention", "object"]
        .iter()
        .filter_map(|name| roostr_page::schema().mark_type(name))
        .any(|mark| doc.range_has_mark(from, to, &mark))
}

/// The unknown word at `pos`: where it is, and it.
pub(crate) fn misspelled(state: &EditorState, pos: usize) -> Option<(usize, usize, String)> {
    let set = notes(state, SPELLING)?;
    let found = set.find(Some(pos), Some(pos)).into_iter().next()?;
    let word = state.doc().text_between(found.from, found.to, None, None);
    Some((found.from, found.to, word))
}

/// What the unknown `word` may have been meant to be.
pub(crate) fn suggestions(word: &str) -> Vec<String> {
    let words = peek(|s| roostr_spell::ignored(&s.ui));
    roostr_spell::dictionary().map(|d| d.suggestions(word, 5, &words)).unwrap_or_default()
}

pub(crate) fn learn(word: &str) {
    act(|s| roostr_spell::add(word, &mut s.ui));
}

/// Underlines what would keep a Tool's code from running, and what is probably a mistake.
pub(crate) fn check_code(session: EditorSession) {
    let once = computed(|| ());
    follow(session, CODE, once, |doc| async move {
        let blocks = texts(&doc, "code");
        let code: Vec<String> = blocks.iter().map(|(_, b)| b.text_content()).collect();
        let look = code.clone();
        let found = peek(|s| s.rt.background(async move { lint_tool_code(&look) })).await;
        let mut marks = Vec::new();
        for (((start, _), text), problems) in blocks.iter().zip(&code).zip(found) {
            marks.extend(problems.iter().map(|p| mark(p, text, *start)));
        }
        Some(marks)
    });
}

fn mark(problem: &LintProblem, text: &str, start: usize) -> Decoration {
    let error = problem.severity == Severity::Error;
    let class = if error { "underline decoration-wavy decoration-red-500" } else { "underline decoration-wavy decoration-amber-500" };
    let spec = json!({ "problem": problem.message, "line": problem.line, "column": problem.col, "error": error });
    let spec: BTreeMap<String, Value> = spec.as_object().expect("an object").clone().into_iter().collect();
    let (from, to) = (place(text, start, problem.from), place(text, start, problem.to));
    Decoration::inline(from, to, BTreeMap::from([("class".to_owned(), json!(class))])).with_spec(spec)
}

/// A problem in a block of code, as it is listed under it.
#[derive(Clone, PartialEq)]
pub(crate) struct Problem {
    pub place: String,
    pub says: String,
    pub error: bool,
}

/// The problems among the decorations of a block of code.
pub(crate) fn problems(marks: &[Decoration]) -> Vec<Problem> {
    let read = |d: &Decoration| {
        Some(Problem {
            says: d.spec.get("problem")?.as_str()?.to_owned(),
            place: format!("Line {}:{}", d.spec.get("line")?, d.spec.get("column")?),
            error: d.spec.get("error")?.as_bool()?,
        })
    };
    marks.iter().filter_map(read).collect()
}
