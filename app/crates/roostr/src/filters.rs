//! A view's filters, as Anytype has them: chips in a line under its controls, each opening what
//! it asks for, and groups of rules joined by And or Or.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use nsh_base::{context_menu, input, theme};
use nsh_core::prelude::*;
use roostr_core::objects::object_icon;
use roostr_core::types::{RelationDef, is_system_type};
use roostr_core::State;
use roostr_props::rows::{allowed_type_keys, date_label, parse_js_number};
use roostr_views::config::{
    ConditionDef, DAYS_AGO, EXACT_DATE, FilterRule, Operator, condition_of, conditions_for, filter_format,
    is_date, label_of, multi_value, option_color, options_for, quick_of, quick_options, rule_keys,
};
use roostr_views::query::link_name;
use roostr_views::view::{Change, View as Shown};

use crate::motion::{button, AWAY, MENU};
use crate::controls::{prop, types_named};
use crate::live::{Typed, act, computed, read};
use crate::more::item;
use crate::props::{Pick, faint, menu_row, month, option_picks, picks, plain, popped, popped_at};
use crate::settings::{hint, says};
use crate::shell::{is_phone, touch, words};
use crate::signs::{Sign, sign};
use crate::table::{mark, pill};
use crate::{sorts, views_bar};

/// Where a rule is: its place among the view's filters, then in its group, and so on inwards.
type Path = Rc<[usize]>;

/// How far in a rule can be and still become a group: Anytype has three levels.
const DEEPEST: usize = 2;
/// What is typed is kept once the typing rests this long.
const RESTS: Duration = Duration::from_millis(300);

/// The open view of an object, whose filters and sorts are shown and changed.
#[derive(Clone)]
pub(crate) struct Of {
    pub id: Rc<str>,
    pub view: Memo<Shown>,
    pub relations: Memo<Vec<RelationDef>>,
    /// It can only be looked at.
    pub fixed: Memo<bool>,
}

impl Of {
    pub(crate) fn new(id: Rc<str>) -> Self {
        Self { view: views_bar::open_view(&id), relations: views_bar::relations(&id), fixed: views_bar::fixed(&id), id }
    }

    pub(crate) fn view_id(&self) -> String {
        self.view.with_untracked(|v| v.id.clone())
    }

    fn rule(&self, path: &Path) -> Memo<FilterRule> {
        let (view, path) = (self.view, path.clone());
        computed(move || view.with(|v| rule_at(&v.filters, &path).cloned()).unwrap_or_default())
    }

    fn refilter(&self, f: impl FnOnce(&mut Vec<FilterRule>) + 'static) {
        refilter(&self.id, &self.view_id(), f);
    }

    /// Changes the rule at `path`.
    fn change(&self, path: &Path, f: impl FnOnce(&mut FilterRule) + 'static) {
        let path = path.clone();
        self.refilter(move |rules| {
            if let (Some(list), Some(at)) = (list_of(rules, &path), path.last()) {
                f(&mut list[*at]);
            }
        });
    }

    /// Adds `rule` and opens it, in [`menu`] when `listed`, else in the line, which then shows.
    pub(crate) fn start(&self, rule: FilterRule, listed: bool) {
        let at = self.view.with_untracked(|v| v.filters.len());
        self.refilter(move |rules| rules.push(rule));
        if !listed {
            self.show_line(true);
        }
        global::<Fresh>().set(Fresh(Some((self.id.to_string(), listed, at))));
    }

    fn take(&self, path: &Path) {
        let path = path.clone();
        self.refilter(move |rules| take(rules, &path));
    }

    /// Whether the line of filters shows, on this device.
    fn line_shown(&self) -> bool {
        let view = self.view.with(|v| v.id.clone());
        read(|s| s.ui.get(&line_key(&self.id, &view))).unwrap_or(false)
    }

    pub(crate) fn show_line(&self, on: bool) {
        let key = line_key(&self.id, &self.view_id());
        act(|s| s.ui.set(&key, &on));
    }

    /// The properties whose name has `q`, Name and those the view has before the rest; `nested`:
    /// for a rule of a group.
    pub(crate) fn props(&self, q: &str, nested: bool) -> Vec<Pick> {
        self.relations.with(|relations| {
            let mut keys = rule_keys(relations, nested);
            self.view.with(|v| {
                keys[1..].sort_by_key(|key| v.columns.iter().position(|c| c.key == *key).unwrap_or(usize::MAX));
            });
            let all = keys.iter().map(|key| prop(key, relations, false));
            all.filter(|p| p.name.to_lowercase().contains(q)).collect()
        })
    }
}

fn line_key(id: &str, view: &str) -> String {
    format!("filters-{id}-{view}")
}

fn refilter(id: &str, view: &str, f: impl FnOnce(&mut Vec<FilterRule>) + 'static) {
    views_bar::change(id, view, move |v| {
        let mut rules = v.filters.clone();
        f(&mut rules);
        vec![Change::Filters(rules)]
    });
}

fn rule_at<'a>(rules: &'a [FilterRule], path: &[usize]) -> Option<&'a FilterRule> {
    let (last, groups) = path.split_last()?;
    groups.iter().try_fold(rules, |rules, at| Some(rules.get(*at)?.nested.as_slice()))?.get(*last)
}

/// The rules the one at `path` is among, if it is there.
fn list_of<'a>(rules: &'a mut Vec<FilterRule>, path: &[usize]) -> Option<&'a mut Vec<FilterRule>> {
    let (last, groups) = path.split_last()?;
    let list = groups.iter().try_fold(rules, |rules, at| Some(&mut rules.get_mut(*at)?.nested))?;
    (*last < list.len()).then_some(list)
}

/// Takes the rule at `path` away, and each group that leaves empty.
fn take(rules: &mut Vec<FilterRule>, path: &[usize]) {
    let Some((last, group)) = path.split_last() else { return };
    let Some(list) = list_of(rules, path) else { return };
    list.remove(*last);
    if list.is_empty() {
        take(rules, group);
    }
}

/// Puts a copy of the rule at `path` after it.
fn double(rules: &mut Vec<FilterRule>, path: &[usize]) {
    if let (Some(list), Some(at)) = (list_of(rules, path), path.last()) {
        list.insert(at + 1, list[*at].clone());
    }
}

/// `rule` asked under `condition`, keeping what it compares with where that fits.
fn ask(rule: &mut FilterRule, condition: &ConditionDef, relations: &[RelationDef]) {
    if !condition.needs_value {
        rule.value.clear();
    } else if !multi_value(condition.id) {
        rule.value.truncate(1);
    }
    let days = quick_options(relations, &rule.key, condition.id);
    let now = quick_of(rule).map(|q| q.id);
    if let Some(first) = days.first()
        && !days.iter().any(|q| Some(q.id) == now)
    {
        rule.quick_option = first.id.into();
        rule.value.clear();
    }
    rule.condition = condition.id.into();
}

/// What a chip says: the property, and of a rule that filters something how and by what.
/// `named` is the name of a linked object, or of a type.
fn said(rule: &FilterRule, relations: &[RelationDef], named: impl Fn(&str) -> String) -> (String, String, String) {
    if rule.is_group() {
        let n = rule.nested.len();
        return (format!("{n} {}", if n == 1 { "rule" } else { "rules" }), String::new(), String::new());
    }
    let name = label_of(relations, &rule.key);
    let Some(condition) = condition_of(relations, rule).filter(|_| rule.is_active(relations)) else {
        return (name, String::new(), String::new());
    };
    // One said in full is a sentence: "Name is …", but "Due: before …".
    let colon = condition.needs_value && condition.short != condition.name;
    let first = rule.value.first().map(String::as_str).unwrap_or_default();
    let value = match asks(rule, relations) {
        Asks::Nothing | Asks::States => String::new(),
        Asks::Dated => match quick_of(rule).map(|q| (q.id, q.name)) {
            Some((EXACT_DATE, _)) => first.parse().map(date_label).unwrap_or_default(),
            Some((id, _)) if quick_counts(id) => {
                let days = if first == "1" { "day" } else { "days" };
                format!("{first} {days} {}", if id == DAYS_AGO { "ago" } else { "from now" })
            }
            Some((_, name)) => name.to_lowercase(),
            None => rule.quick_option.clone(),
        },
        Asks::Options => rule.value.join(", "),
        Asks::Types | Asks::Objects => rule.value.iter().map(|v| named(v)).collect::<Vec<_>>().join(", "),
        Asks::Typed(Typing::Number) => first.to_owned(),
        Asks::Typed(_) => format!("“{}”", rule.value.join(", ")),
    };
    (if colon { format!("{name}:") } else { name }, condition.short.to_lowercase(), value)
}

fn quick_counts(id: &str) -> bool {
    matches!(id, DAYS_AGO | "numberOfDaysNow")
}

/// What a rule's value is chosen with.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Asks {
    Nothing,
    /// No condition of the property takes a value: the condition is all there is to choose.
    States,
    Options,
    Types,
    Objects,
    Dated,
    Typed(Typing),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Typing {
    Text,
    /// Several texts, with commas between.
    List,
    Number,
    /// A number of days.
    Days,
}

fn asks(rule: &FilterRule, relations: &[RelationDef]) -> Asks {
    if conditions_for(relations, &rule.key).iter().all(|c| !c.needs_value) {
        return Asks::States;
    }
    if condition_of(relations, rule).is_some_and(|c| !c.needs_value) {
        return Asks::Nothing;
    }
    if is_date(relations, &rule.key) {
        return Asks::Dated;
    }
    match (rule.key.as_str(), filter_format(relations, &rule.key).as_str()) {
        ("type", _) => Asks::Types,
        ("serving", _) | (_, "status" | "tag") => Asks::Options,
        (_, "object") => Asks::Objects,
        (_, "number") => Asks::Typed(Typing::Number),
        _ if multi_value(&rule.condition) => Asks::Typed(Typing::List),
        _ => Asks::Typed(Typing::Text),
    }
}

/// The value a typed line is; none for one that isn't a number yet.
fn parsed(line: &str, typing: Typing) -> Option<Vec<String>> {
    let mut value: Vec<String> = match typing {
        Typing::Text => vec![line.to_owned()],
        Typing::List => line.split(',').map(|v| v.trim().to_owned()).collect(),
        Typing::Days => vec![line.chars().filter(char::is_ascii_digit).collect()],
        Typing::Number => {
            let line = line.trim();
            if !line.is_empty() {
                parse_js_number(line)?;
            }
            vec![line.to_owned()]
        }
    };
    value.retain(|v| !v.is_empty());
    Some(value)
}

/// The filter just added, whose editor opens once it is there: the object, whether it was added
/// in [`menu`], and its place.
#[derive(Clone, Default, PartialEq)]
struct Fresh(Option<(String, bool, usize)>);

/// The filters' button, drawn by `look`, which is told whether anything is filtered.
pub(crate) fn control<E: IntoElement>(id: Rc<str>, look: impl Fn(Memo<bool>) -> E + 'static) -> impl IntoElement {
    let of = Of::new(id);
    let some = {
        let view = of.view;
        computed(move || view.with(|v| !v.filters.is_empty()))
    };
    let on = {
        let (view, relations) = (of.view, of.relations);
        computed(move || relations.with(|r| view.with(|v| v.filters.iter().any(|f| f.is_active(r)))))
    };
    let add = of.clone();
    line_button(of, "Filters", some, move || look(on), move |open| adding(add.clone(), false, open))
}

/// A button that shows the line of filters or hides it; with none yet (`some`) it opens `menu`.
pub(crate) fn line_button<E: IntoElement, M: IntoElement>(
    of: Of,
    name: &'static str,
    some: Memo<bool>,
    look: impl Fn() -> E + 'static,
    menu: impl Fn(Signal<bool>) -> M + 'static,
) -> impl IntoElement {
    let menu = Rc::new(menu);
    dynamic(move || {
        let (of, menu) = (of.clone(), menu.clone());
        let look = untracked(&look);
        if some.get() || of.fixed.get() {
            let line = of.clone();
            return Some(
                button()
                    .accessibility_label(name)
                    .accessibility_state(move || AccessibilityState { expanded: Some(line.line_shown()), ..Default::default() })
                    .tooltip(crate::tips::tip(name))
                    .on_press(move || of.show_line(!untracked(|| of.line_shown())))
                    .child(look)
                    .into_element(),
            );
        }
        let open = signal(false);
        let look = view().label(name).tooltip(crate::tips::tip(name)).child(look);
        Some(popped_at(open, Align::Center, look, move || menu(open)).into_element())
    })
}

/// As wide as a menu wants to be; all of a sheet.
pub(crate) fn wide(width: f32) -> Length {
    if is_phone() { relative(1.0).into() } else { crate::controls::room(width) }
}

pub(crate) fn divider() -> impl IntoElement {
    view().h(px(1.0)).my(px(4.0)).mx(px(8.0)).bg(|| theme().border)
}

/// A line of a menu that does something, after its sign.
pub(crate) fn does(with: Sign, name: &'static str, press: impl Fn() + 'static) -> nsh_base::ButtonElement {
    menu_row(press).gap(px(6.0)).child(sign(with, 18.0, || theme().muted_foreground)).child(plain(name))
}

/// A line of a menu that is ticked while `on`.
pub(crate) fn choice(name: &'static str, on: impl Fn() -> bool + Copy + 'static, press: impl Fn() + 'static) -> nsh_base::ButtonElement {
    menu_row(press)
        .accessibility_state(move || AccessibilityState { selected: on(), ..Default::default() })
        .justify_between()
        .gap(px(12.0))
        .child(plain(name))
        .child(when(on, || sign(Sign::Check, 18.0, || theme().foreground)))
}

/// Picks the property of a new filter, or starts a group of rules. `listed`: from [`menu`].
fn adding(of: Of, listed: bool, open: Signal<bool>) -> impl IntoElement {
    let (choices, one, grouped) = (of.clone(), of.clone(), of.view);
    let add = Rc::new(move |rule: FilterRule| {
        open.set(false);
        of.start(rule, listed);
    });
    let group = add.clone();
    view()
        .w(|| wide(256.0))
        .child(picks(move |q| choices.props(q, false), move |p| add(one.relations.with_untracked(|r| FilterRule::of(r, p.id))), None))
        .child(when(move || grouped.with(|v| !v.filters.iter().any(FilterRule::is_group)), move || {
            let group = group.clone();
            view().child(divider()).child(does(Sign::Filter, "Add advanced filter", move || group(FilterRule::fresh_group())))
        }))
}

/// The line under a view's controls: its sorts, its filters, and what adds one.
pub(crate) fn bar(id: Rc<str>) -> impl IntoElement {
    let of = Of::new(id);
    let shown = {
        let of = of.clone();
        computed(move || of.view.with(|v| !v.filters.is_empty() || !v.sorts.is_empty()) && of.line_shown())
    };
    when(move || shown.get(), move || {
        let (sorted, adds, clear) = (of.clone(), of.clone(), of.clone());
        let (fixed, view_of) = (of.fixed, of.view);
        let apart = if touch() { 0.0 } else { 8.0 };
        view()
            .flex_row()
            .items_start()
            .py(px(12.0))
            .child(
                view()
                    .flex_row()
                    .flex_wrap()
                    .flex_1()
                    .min_w(px(0.0))
                    .items_center()
                    .gap_x(px(8.0))
                    .gap_y(px(apart))
                    .child(when(move || view_of.with(|v| !v.sorts.is_empty()), move || {
                        view()
                            .flex_row()
                            .items_center()
                            .gap(px(8.0))
                            .child(sorts::chip(sorted.clone()))
                            .child(view().w(px(1.0)).h(px(20.0)).bg(|| theme().border))
                    }))
                    .child(chips(of.clone(), false))
                    .child(when(move || !fixed.get(), move || {
                        let of = adds.clone();
                        let open = signal(false);
                        let sign = tag().pl(px(6.0)).pr(px(8.0)).child(sign(Sign::Plus, 20.0, || theme().muted_foreground)).child(
                            plain("Filter").text_color(|| theme().muted_foreground),
                        );
                        popped(open, finger(sign.hover(|s| s.bg(|| theme().muted))), move || adding(of.clone(), false, open))
                    })),
            )
            .child(when(move || !fixed.get() && view_of.with(|v| !v.filters.is_empty()), move || {
                let of = clear.clone();
                let none = || vec![Change::Filters(Vec::new()), Change::Sorts(Vec::new())];
                button()
                    .h(|| px(if touch() { 40.0 } else { 28.0 }))
                    .justify_center()
                    .px(px(8.0))
                    .accessibility_label("Clear filters and sorts")
                    .on_press(move || {
                        of.show_line(false);
                        views_bar::change(&of.id, &of.view_id(), move |_| none());
                    })
                    .child(plain("Clear").font_weight(FontWeight::MEDIUM).text_color(|| theme().muted_foreground))
            }))
    })
}

/// The filters as a menu of their own.
pub(crate) fn menu(id: Rc<str>) -> impl IntoElement {
    let of = Of::new(id);
    let (some, fixed) = (of.view, of.fixed);
    let (adds, clear) = (of.clone(), of.clone());
    let some = move || some.with(|v| !v.filters.is_empty());
    view()
        .gap(px(2.0))
        .child(when(move || !some(), || view().px(px(8.0)).py(px(8.0)).child(hint("No filters applied to this View"))))
        .child(view().items_start().gap(px(4.0)).child(chips(of, true)))
        .child(when(move || !fixed.get(), move || {
            let (of, clear) = (adds.clone(), clear.clone());
            let open = signal(false);
            let sign = view()
                .flex_row()
                .items_center()
                .gap(px(6.0))
                .h(crate::props::pick_line)
                .px(px(8.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().accent))
                .child(sign(Sign::Plus, 18.0, || theme().muted_foreground))
                .child(plain("New filter"));
            view().child(divider()).child(popped(open, sign, move || adding(of.clone(), true, open))).child(when(some, move || {
                let of = clear.clone();
                does(Sign::Bin, "Clear", move || of.refilter(Vec::clear))
            }))
        }))
}

/// The round frame of a chip.
pub(crate) fn tag() -> View {
    view().flex_row().items_center().gap(px(4.0)).h(|| px(if touch() { 34.0 } else { 28.0 })).rounded(px(17.0))
}

/// `chip`, with the room around it a finger needs.
pub(crate) fn finger(chip: View) -> View {
    view().min_h(|| px(if touch() { 40.0 } else { 28.0 })).justify_center().child(chip)
}

/// A chip's colors: the accent while it does something, muted while it is unfinished.
pub(crate) fn ink(on: bool) -> AdaptiveColor {
    if on { theme().primary } else { theme().muted_foreground }
}

pub(crate) fn tinted(chip: View, on: impl Fn() -> bool + Copy + 'static) -> View {
    chip.bg(move || theme().primary.opacity(if on() { 0.12 } else { 0.0 }))
        .hover(move |s| s.bg(move || if on() { theme().primary.opacity(0.2) } else { theme().muted }))
}

/// A chip for each filter: the groups, those that filter, then the unfinished ones.
fn chips(of: Of, listed: bool) -> impl IntoElement {
    let (view_of, relations) = (of.view, of.relations);
    // The filter being changed: its chip and the menu under it stay where they are meanwhile.
    let busy = signal(None::<usize>);
    let was = Rc::new(RefCell::new(Vec::<usize>::new()));
    let order = computed(move || {
        let held = was.borrow().clone();
        if busy.get().is_some() && held.len() == view_of.with(|v| v.filters.len()) {
            return held;
        }
        let order = relations.with(|r| {
            view_of.with(|v| {
                let mut order: Vec<usize> = (0..v.filters.len()).collect();
                order.sort_by_key(|at| {
                    let f = &v.filters[*at];
                    (!f.is_group(), !f.is_active(r))
                });
                order
            })
        });
        was.replace(order.clone());
        order
    });
    each(move || order.get(), |at| *at, move |at, _| chip(of.clone(), at.get_untracked(), listed, busy))
}

fn chip(of: Of, at: usize, listed: bool, busy: Signal<Option<usize>>) -> impl IntoElement {
    let path: Path = Rc::from([at]);
    let (rule, relations, fixed) = (of.rule(&path), of.relations, of.fixed);
    let open = signal(false);
    let (fresh, id) = (global::<Fresh>(), of.id.clone());
    effect(move || {
        let mine = fresh.with(|f| f.0.as_ref().is_some_and(|f| (f.0.as_str(), f.1, f.2) == (&*id, listed, at)));
        if mine {
            spawn(async move {
                fresh.set(Fresh::default());
                open.set(true);
            });
        }
    });
    effect(move || {
        let now = open.get();
        spawn(async move {
            if now {
                busy.set(Some(at));
            } else if busy.get_untracked() == Some(at) {
                busy.set(None);
            }
        });
    });
    // Deleted on another device while it was open here.
    cleanup(move || {
        if busy.try_get() == Some(Some(at)) {
            busy.try_set(None);
        }
    });
    let on = computed(move || relations.with(|r| rule.with(|f| f.is_active(r))));
    let words = computed(move || relations.with(|r| rule.with(|f| read(|s| said(f, r, |v| name_of(f, v, s))))));
    let icon = computed(move || relations.with(|r| rule.with(|f| (!f.is_group()).then(|| prop(&f.key, r, false).icon))));
    let look = move || {
        let part = move |of: fn(&(String, String, String)) -> &String| {
            plain(move || SharedString::from(words.with(|w| of(w).clone()))).number_of_lines(1).text_color(move || ink(on.get()))
        };
        let some = move |of: fn(&(String, String, String)) -> &String| move || words.with(|w| !of(w).is_empty());
        let line = view()
            .flex_row()
            .items_center()
            .gap(px(4.0))
            .max_w(|| px(if is_phone() { 270.0 } else { 180.0 }))
            .overflow_hidden()
            .child(part(|w| &w.0).font_weight(FontWeight::MEDIUM).flex_shrink(1.0))
            .child(when(some(|w| &w.1), move || part(|w| &w.1).flex_shrink(0.0)))
            .child(when(some(|w| &w.2), move || part(|w| &w.2).flex_shrink(6.0)));
        tinted(tag().pl(px(8.0)).pr(px(10.0)), move || on.get())
            .child(dynamic(move || {
                Some(match icon.get() {
                    Some(icon) => view().w(px(20.0)).items_center().child(mark(&icon)).into_element(),
                    None => sign(Sign::Filter, 20.0, move || ink(on.get())).into_element(),
                })
            }))
            .child(line)
            .child(when(move || icon.with(Option::is_some), move || sign(Sign::Down, 12.0, move || ink(on.get()))))
    };
    dynamic(move || {
        if fixed.get() {
            // What the chip has no room for.
            let full = move || words.with(|(name, how, what)| format!("{name} {how} {what}"));
            return Some(finger(look()).tooltip(crate::tips::says(full)).into_element());
        }
        let (of, path) = (of.clone(), path.clone());
        let (clear, gone) = ((of.clone(), path.clone()), (of.clone(), path.clone()));
        let chip = context_menu()
            .popup_class(MENU)
        .popup_starting_class(AWAY)
        .popup_ending_class(AWAY)
            .trigger(finger(look()).cursor_pointer())
            .child(item("Clear", move || cleared(&clear.0, &clear.1)))
            .child(item("Delete", move || gone.0.take(&gone.1)));
        let menu = move || {
            let (of, path) = (of.clone(), path.clone());
            if rule.with_untracked(FilterRule::is_group) {
                advanced(of, path, open).into_element()
            } else {
                editor(of, path, open).into_element()
            }
        };
        Some(popped(open, chip, menu).into_element())
    })
}

/// The name of what `rule` compares with by its id.
fn name_of(rule: &FilterRule, value: &str, s: &State) -> String {
    if rule.key == "type" {
        return s.store.types.iter().find(|t| t.key == value).map_or_else(|| value.to_owned(), |t| t.name.clone());
    }
    link_name(&s.store, value)
}

/// Makes the rule at `path` as new.
fn cleared(of: &Of, path: &Path) {
    let relations = of.relations.get_untracked();
    of.change(path, move |f| *f = if f.is_group() { FilterRule::fresh_group() } else { FilterRule::of(&relations, std::mem::take(&mut f.key)) });
}

/// What one filter asks: its condition over its value.
fn editor(of: Of, path: Path, open: Signal<bool>) -> impl IntoElement {
    let (rule, relations) = (of.rule(&path), of.relations);
    let asked = computed(move || relations.with(|r| rule.with(|f| (f.key.clone(), asks(f, r)))));
    let (choosing, more) = (signal(false), signal(false));
    let (head_of, head_path) = (of.clone(), path.clone());
    let (clear, gone) = ((of.clone(), path.clone()), (of.clone(), path.clone()));
    let name = move || SharedString::from(relations.with(|r| rule.with(|f| label_of(r, &f.key))));
    let how = move || SharedString::from(relations.with(|r| rule.with(|f| condition_of(r, f).map(|c| c.name.to_lowercase()))).unwrap_or_default());
    let title = move || plain(name).font_weight(FontWeight::MEDIUM).number_of_lines(1).flex_shrink(1.0);
    let head = view()
        .flex_row()
        .items_center()
        .justify_between()
        .gap(px(4.0))
        .min_h(|| px(if touch() { 40.0 } else { 28.0 }))
        .child(when(move || asked.with(|a| a.1 == Asks::States), move || view().px(px(8.0)).child(title())).otherwise(move || {
            let (of, path) = (head_of.clone(), head_path.clone());
            let sign = view()
                .flex_row()
                .items_center()
                .gap(px(4.0))
                .min_h(|| px(if touch() { 40.0 } else { 28.0 }))
                .px(px(8.0))
                .rounded(px(6.0))
                .hover(|s| s.bg(|| theme().muted))
                .child(title())
                .child(plain(how).text_color(|| theme().muted_foreground))
                .child(sign(Sign::Down, 12.0, || theme().muted_foreground));
            popped(choosing, sign, move || conditions(of.clone(), path.clone(), choosing))
        }))
        .child(popped_at(more, Align::End, more_sign("More for this filter"), move || {
            let (clear, gone) = (clear.clone(), gone.clone());
            view()
                .child(does(Sign::Cross, "Clear", move || {
                    more.set(false);
                    cleared(&clear.0, &clear.1);
                }))
                .child(does(Sign::Bin, "Delete", move || {
                    more.set(false);
                    open.set(false);
                    gone.0.take(&gone.1);
                }))
        }));
    view().w(|| wide(288.0)).gap(px(4.0)).child(head).child(dynamic(move || {
        let (_, asks) = asked.get();
        let (of, path) = (of.clone(), path.clone());
        untracked(|| match asks {
            Asks::Nothing => None,
            Asks::States => Some(conditions(of, path, signal(false)).into_element()),
            Asks::Options | Asks::Types | Asks::Objects => Some(picking(of, path, asks).into_element()),
            Asks::Dated => Some(dated(of, path).into_element()),
            Asks::Typed(typing) => Some(view().px(px(6.0)).pb(px(4.0)).child(typed(of, path, typing, Some(open))).into_element()),
        })
    }))
}

fn more_sign(name: &'static str) -> View {
    view()
        .label(name)
        .size(|| px(if touch() { 40.0 } else { 28.0 }))
        .items_center()
        .justify_center()
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().muted))
        .child(sign(Sign::More, 18.0, || theme().muted_foreground))
}

/// The conditions of the rule at `path`, the one it has ticked.
fn conditions(of: Of, path: Path, open: Signal<bool>) -> impl IntoElement {
    let rule = of.rule(&path);
    let relations = of.relations;
    let of_key = computed(move || rule.with(|f| f.key.clone()));
    view().min_w(px(200.0)).child(dynamic(move || {
        let all = relations.with(|r| conditions_for(r, &of_key.get()));
        let rows = all.iter().map(|c| {
            let (of, path) = (of.clone(), path.clone());
            choice(c.name, move || rule.with(|f| f.condition == c.id), move || {
                open.set(false);
                let relations = of.relations.get_untracked();
                of.change(&path, move |f| ask(f, c, &relations));
            })
            .into_element()
        });
        Some(view().child(rows.collect::<Vec<_>>()))
    }))
}

/// Puts `value` among those the rule at `path` compares with, or takes it out.
fn flip(of: &Of, path: &Path, value: String) {
    of.change(path, move |f| match f.value.iter().position(|v| *v == value) {
        Some(at) => drop(f.value.remove(at)),
        None if multi_value(&f.condition) => f.value.push(value),
        None => f.value = vec![value],
    });
}

/// The options, types or objects to compare with, the chosen ticked.
fn picking(of: Of, path: Path, asks: Asks) -> AnyElement {
    let (rule, relations) = (of.rule(&path), of.relations);
    let key = rule.with_untracked(|f| f.key.clone());
    let chosen = computed(move || rule.with(|f| f.value.clone()));
    let space = views_bar::space(&of.id);
    let choose: Rc<dyn Fn(String)> = Rc::new(move |value| flip(&of, &path, value));
    let selects = relations.with_untracked(|r| r.iter().find(|r| r.key == key && asks == Asks::Options).cloned());
    if let Some(rel) = selects {
        let trouble = signal(String::new());
        return view().child(option_picks(Rc::new(rel), chosen, choose, trouble)).child(says(trouble, true)).into_element();
    }
    let all = move |q: &str| {
        let on = chosen.get();
        match asks {
            Asks::Types => read(|s| types_named(q, &on, s)),
            Asks::Objects => {
                let allowed = |s: &State| relations.with(|r| r.iter().find(|r| r.key == key).map(|r| allowed_type_keys(s, r)));
                read(|s| objects(q, &on, &allowed(s).unwrap_or_default(), &space, s))
            }
            _ => relations.with(|r| {
                let hits = options_for(r, &key).into_iter().filter(|o| o.to_lowercase().contains(q));
                hits.map(|o| Pick { id: o.clone(), icon: String::new(), color: Some(String::new()), chosen: on.contains(&o), name: o }).collect()
            }),
        }
    };
    picks(all, move |p| choose(p.id), None).into_element()
}

/// The objects of `space` of the types `allowed`, of any when it names none; the chosen first.
fn objects(q: &str, on: &[String], allowed: &[String], space: &str, s: &State) -> Vec<Pick> {
    let fits = |key: &str| if allowed.is_empty() { !is_system_type(key) } else { allowed.iter().any(|k| k == key) };
    let agents = s.store.agents.iter().filter(|a| a.channel == space && (allowed.is_empty() || fits("agent")));
    let agents = agents.map(|a| (&a.id, &a.icon, "agent", &a.name));
    let others = s.store.summaries.iter().filter(|o| o.channel_id == space && fits(&o.type_key));
    let others = others.map(|o| (&o.id, &o.icon, o.type_key.as_str(), &o.name));
    let mut hits: Vec<_> = agents.chain(others).filter(|o| o.3.to_lowercase().contains(q)).collect();
    hits.sort_by_key(|o| !on.contains(o.0));
    let pick = |(id, icon, kind, name): (&String, &String, &str, &String)| Pick {
        id: id.clone(),
        icon: object_icon(&s.store, icon, kind, space),
        name: if name.is_empty() { "Untitled".to_owned() } else { name.clone() },
        color: None,
        chosen: on.contains(id),
    };
    hits.into_iter().take(60).map(pick).collect()
}

/// A date's value: an exact day from a month, or a range of days.
fn dated(of: Of, path: Path) -> impl IntoElement {
    let (rule, relations) = (of.rule(&path), of.relations);
    let ranges = computed(move || relations.with(|r| rule.with(|f| quick_options(r, &f.key, &f.condition).iter().map(|q| q.id).collect::<Vec<_>>())));
    let now = computed(move || rule.with(|f| quick_of(f).map(|q| q.id)));
    let exact = move || now.get() == Some(EXACT_DATE);
    // What each side had, for going back to it.
    let left = signal(None::<(String, Vec<String>)>);
    let turn = {
        let (of, path) = (of.clone(), path.clone());
        Rc::new(move |to_exact: bool| {
            if untracked(exact) == to_exact {
                return;
            }
            let first = if to_exact { EXACT_DATE } else { ranges.with_untracked(|r| r.first().copied()).unwrap_or(EXACT_DATE) };
            let next = left.get_untracked().unwrap_or_else(|| (first.to_owned(), Vec::new()));
            left.set(Some(rule.with_untracked(|f| (f.quick_option.clone(), f.value.clone()))));
            of.change(&path, move |f| (f.quick_option, f.value) = next);
        })
    };
    let side = move |name: &'static str, is_exact: bool| {
        let turn = turn.clone();
        let on = move || exact() == is_exact;
        button()
            .flex_1()
            .h(|| px(if touch() { 40.0 } else { 28.0 }))
            .items_center()
            .justify_center()
            .rounded(px(20.0))
            .bg(move || if on() { theme().popover } else { theme().popover.opacity(0.0) })
            .accessibility_state(move || AccessibilityState { selected: on(), ..Default::default() })
            .on_press(move || turn(is_exact))
            .child(plain(name).font_weight(FontWeight::MEDIUM))
    };
    let tabs = move || view().flex_row().mx(px(8.0)).my(px(4.0)).p(px(2.0)).rounded(px(20.0)).bg(sunk).child(side("Exact", true)).child(side("Relative", false));
    view().child(when(move || ranges.with(|r| r.contains(&EXACT_DATE)), tabs)).child(dynamic(move || {
        let (of, path) = (of.clone(), path.clone());
        if exact() {
            let at = day_of(rule);
            let day = month(at, move |ms| of.change(&path, move |f| f.value = vec![ms.to_string()]));
            return Some(view().items_center().child(day).into_element());
        }
        let (rows_of, rows_path) = (of.clone(), path.clone());
        Some(
            view()
                .child(days(rows_of, rows_path, false, signal(false)))
                .child(when(move || now.get().is_some_and(quick_counts), move || {
                    view().px(px(6.0)).py(px(4.0)).child(typed(of.clone(), path.clone(), Typing::Days, None))
                }))
                .into_element(),
        )
    }))
}

/// The day a rule compares with.
fn day_of(rule: Memo<FilterRule>) -> Memo<Option<i64>> {
    computed(move || rule.with(|f| f.value.first()?.parse::<i64>().ok()).filter(|ms| *ms != 0))
}

/// The ranges of days the rule at `path` can compare with; `exact`: and a day itself.
fn days(of: Of, path: Path, exact: bool, open: Signal<bool>) -> impl IntoElement {
    let (rule, relations) = (of.rule(&path), of.relations);
    let condition = computed(move || rule.with(|f| (f.key.clone(), f.condition.clone())));
    dynamic(move || {
        let all = condition.with(|(key, condition)| relations.with(|r| quick_options(r, key, condition)));
        let rows = all.into_iter().filter(|q| exact || q.id != EXACT_DATE).map(|q| {
            let (of, path) = (of.clone(), path.clone());
            choice(q.name, move || rule.with(|f| quick_of(f) == Some(q)), move || {
                open.set(false);
                of.change(&path, move |f| {
                    if quick_of(f) != Some(q) {
                        f.quick_option = q.id.into();
                        f.value.clear();
                    }
                });
            })
            .into_element()
        });
        Some(view().child(rows.collect::<Vec<_>>()))
    })
}

/// The frame of a field or a choice.
fn boxed() -> View {
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .h(|| px(if touch() { 40.0 } else { 36.0 }))
        .px(px(12.0))
        .rounded(px(12.0))
        .overflow_hidden()
        .bg(sunk)
}

/// The ground of a field: a dark menu is as dark as `muted`.
fn sunk() -> AdaptiveColor {
    theme().foreground.opacity(0.06)
}

/// A value that is typed. It is kept as soon as the typing rests; Return closes `open`.
fn typed(of: Of, path: Path, typing: Typing, open: Option<Signal<bool>>) -> impl IntoElement {
    let rule = of.rule(&path);
    let stored = computed(move || rule.with(|f| f.value.join(", ")));
    // What is saved when the field goes can outlive what it is in.
    let (id, view_id) = (of.id.clone(), of.view_id());
    let typed = Typed::new(stored, move |line| {
        let Some(value) = parsed(&line, typing) else { return false };
        let changed = stored.try_get().is_none_or(|now| now != value.join(", "));
        if changed {
            let path = path.clone();
            refilter(&id, &view_id, move |rules| {
                if let (Some(list), Some(at)) = (list_of(rules, &path), path.last()) {
                    list[*at].value = value;
                }
            });
        }
        changed
    });
    let turn = signal(0u32);
    let (shown, some, rests, left, done, none) = (typed.clone(), typed.clone(), typed.clone(), typed.clone(), typed.clone(), typed.clone());
    let numbers = matches!(typing, Typing::Number | Typing::Days);
    boxed()
        .child(
            input()
                .flex_1()
                .min_w(px(0.0))
                .value(move || shown.get().unwrap_or_else(|| stored.get()))
                .on_change(move |line: &str| {
                    typed.set(line.to_owned());
                    turn.set(turn.get_untracked() + 1);
                    // A comma just typed, or a lone minus, waits for what follows.
                    if typing == Typing::List || parsed(line, typing).is_none() {
                        return;
                    }
                    let (now, rests) = (turn.get_untracked(), rests.clone());
                    spawn(async move {
                        timer(RESTS).await;
                        if turn.get_untracked() == now {
                            rests.done();
                        }
                    });
                })
                .on_submit(move |_: &str| {
                    done.done();
                    if let Some(open) = open {
                        open.set(false);
                    }
                })
                .on_blur(move || left.done())
                .auto_focus(open.is_some() && !is_phone())
                .keyboard_type(if numbers { KeyboardType::Numeric } else { KeyboardType::Default })
                .placeholder(match typing {
                    Typing::Text => "Enter text",
                    Typing::List => "Enter texts, with commas",
                    Typing::Number | Typing::Days => "Enter number",
                })
                .label("Filter value")
                .text_size(|| words(13.0))
                .text_color(|| theme().foreground)
                .h(px(30.0)),
        )
        .child(when(move || some.get().unwrap_or_else(|| stored.get()) != "", move || {
            let none = none.clone();
            button()
                .accessibility_label("Clear value")
                .min_h(|| px(if touch() { 40.0 } else { 20.0 }))
                .justify_center()
                .on_press(move || {
                    none.set(String::new());
                    none.done();
                })
                .child(sign(Sign::Cross, 14.0, || theme().muted_foreground))
        }))
}

/// A group of rules, changed as a whole: a filter of the view.
fn advanced(of: Of, path: Path, open: Signal<bool>) -> impl IntoElement {
    let (gone, at) = (of.clone(), path.clone());
    let body = view().w(|| wide(580.0)).pt(px(8.0)).px(px(8.0)).child(group(of, path, open)).child(divider()).child(does(Sign::Bin, "Delete filter", move || {
        open.set(false);
        gone.take(&at);
    }));
    match is_phone() {
        true => body.into_element(),
        false => scroll().flex_grow(0.0).max_h(|| px(window().height.0 * 0.7)).child(body).into_element(),
    }
}

fn inner(path: &Path, at: usize) -> Path {
    path.iter().copied().chain([at]).collect()
}

/// The rules of the group at `path`, and what adds one.
fn group(of: Of, path: Path, open: Signal<bool>) -> AnyElement {
    let rule = of.rule(&path);
    let count = computed(move || rule.with(|f| f.nested.len()));
    let (rows, rows_path) = (of.clone(), path.clone());
    let add = move |new: fn(&[RelationDef]) -> FilterRule| {
        let (of, path) = (of.clone(), path.clone());
        move || {
            let new = of.relations.with_untracked(|r| new(r));
            of.change(&path, move |f| f.nested.push(new));
        }
    };
    let deeper = rows_path.len() <= DEEPEST;
    view()
        .child(each(move || (0..count.get()).collect::<Vec<_>>(), |at| *at, move |at, _| {
            nested(rows.clone(), inner(&rows_path, at.get_untracked()), open)
        }))
        .child(
            view()
                .flex_row()
                .child(does(Sign::Plus, "Add rule", add(|r| FilterRule::of(r, "name".into()))))
                .child(deeper.then(|| does(Sign::Plus, "Add group", add(|_| FilterRule::fresh_group())))),
        )
        .into_element()
}

/// A rule of a group, or a group in it, under what joins it to the one before.
fn nested(of: Of, path: Path, open: Signal<bool>) -> impl IntoElement {
    let rule = of.rule(&path);
    let grouped = computed(move || rule.with(FilterRule::is_group));
    let (head, head_path) = (of.clone(), path.clone());
    let more = move || changes(head.clone(), head_path.clone(), open);
    let joint = view()
        .flex_row()
        .items_center()
        .justify_between()
        .min_h(px(24.0))
        .pb(px(4.0))
        .child(joint(of.clone(), path.clone()))
        .child(when(move || grouped.get(), more));
    view().pb(px(8.0)).child(joint).child(dynamic(move || {
        let (of, path) = (of.clone(), path.clone());
        Some(if grouped.get() {
            view()
                .p(|| px(if is_phone() { 8.0 } else { 12.0 }))
                .rounded(px(8.0))
                .border_1()
                .border_color(|| theme().border)
                .child(untracked(|| group(of, path, open)))
                .into_element()
        } else {
            untracked(|| rule_line(of, path, open)).into_element()
        })
    }))
}

/// "Where" before a group's first rule, then how each is joined to it: chosen at the second.
fn joint(of: Of, path: Path) -> AnyElement {
    let (at, parent): (usize, Path) = (path[path.len() - 1], Rc::from(&path[..path.len() - 1]));
    if at == 0 {
        return plain("Where").into_element();
    }
    let group = of.rule(&parent);
    let is = move |o: Operator| move || group.with(|g| g.operator == Some(o));
    let name = move || if is(Operator::Or)() { "Or" } else { "And" };
    if at > 1 {
        return plain(move || SharedString::from(name())).into_element();
    }
    let open = signal(false);
    let sign = view()
        .flex_row()
        .items_center()
        .gap(px(2.0))
        .min_h(|| px(if touch() { 40.0 } else { 24.0 }))
        .px(px(6.0))
        .ml(px(-6.0))
        .rounded(px(6.0))
        .hover(|s| s.bg(|| theme().muted))
        .child(plain(move || SharedString::from(name())).font_weight(FontWeight::MEDIUM))
        .child(sign(Sign::Down, 12.0, || theme().muted_foreground));
    popped(open, sign, move || {
        let row = |name: &'static str, operator: Operator| {
            let (of, parent) = (of.clone(), parent.clone());
            choice(name, is(operator), move || {
                open.set(false);
                of.change(&parent, move |g| g.operator = Some(operator));
            })
        };
        view().child(row("And", Operator::And)).child(row("Or", Operator::Or))
    })
    .into_element()
}

/// What can be done with a rule of a group, or with a group in it.
fn changes(of: Of, path: Path, menu: Signal<bool>) -> impl IntoElement {
    let rule = of.rule(&path);
    let open = signal(false);
    popped_at(open, Align::End, more_sign("More for this rule"), move || {
        let deeper = path.len() - 1 <= DEEPEST && !rule.with_untracked(FilterRule::is_group);
        let does = |with: Sign, name: &'static str, f: fn(&mut Vec<FilterRule>, &[usize])| {
            let (of, path) = (of.clone(), path.clone());
            does(with, name, move || {
                open.set(false);
                let path = path.clone();
                of.refilter(move |rules| f(rules, &path));
            })
        };
        let (gone, gone_path) = (of.clone(), path.clone());
        view()
            .child(deeper.then(|| does(Sign::Existing, "Turn into group", into_group)))
            .child(does(Sign::Copy, "Duplicate", double))
            .child(self::does(Sign::Bin, "Delete", move || {
                open.set(false);
                // The last rule takes the filter with it.
                let last = gone.view.with_untracked(|v| {
                    (1..gone_path.len()).all(|n| rule_at(&v.filters, &gone_path[..n]).is_none_or(|g| g.nested.len() < 2))
                });
                if last {
                    menu.set(false);
                }
                gone.take(&gone_path);
            }))
    })
}

fn into_group(rules: &mut Vec<FilterRule>, path: &[usize]) {
    if let (Some(list), Some(at)) = (list_of(rules, path), path.last()) {
        let rule = std::mem::take(&mut list[*at]);
        list[*at] = FilterRule::group(Operator::And, vec![rule]);
    }
}

/// A rule of a group: its property, its condition and its value in a line; on a phone the value
/// goes under them.
fn rule_line(of: Of, path: Path, menu: Signal<bool>) -> impl IntoElement {
    let (rule, relations) = (of.rule(&path), of.relations);
    let asked = computed(move || relations.with(|r| rule.with(|f| (f.key.clone(), asks(f, r)))));
    let (naming, choosing) = (signal(false), signal(false));
    let down = || sign(Sign::Down, 12.0, || theme().muted_foreground);
    let property = {
        let of = of.clone();
        let path = path.clone();
        let picked = computed(move || relations.with(|r| rule.with(|f| prop(&f.key, r, false))));
        let sign = boxed()
            .hover(|s| s.bg(|| theme().accent))
            .child(dynamic(move || Some(mark(&picked.with(|p| p.icon.clone())))))
            .child(plain(move || SharedString::from(picked.with(|p| p.name.clone()))).number_of_lines(1).flex_1())
            .child(down());
        popped(naming, sign, move || {
            let (of, choices, path) = (of.clone(), of.clone(), path.clone());
            view().w(|| wide(256.0)).child(picks(move |q| choices.props(q, true), move |p| {
                naming.set(false);
                let new = of.relations.with_untracked(|r| FilterRule::of(r, p.id));
                of.change(&path, move |f| {
                    if f.key != new.key {
                        *f = new;
                    }
                });
            }, None))
        })
    };
    let condition = {
        let (of, path) = (of.clone(), path.clone());
        let name = move || SharedString::from(relations.with(|r| rule.with(|f| condition_of(r, f).map(|c| c.name))).unwrap_or("Is"));
        let sign = boxed().hover(|s| s.bg(|| theme().accent)).child(plain(name).number_of_lines(1).flex_1()).child(down());
        popped(choosing, sign, move || conditions(of.clone(), path.clone(), choosing))
    };
    let more = changes(of.clone(), path.clone(), menu);
    let value = dynamic(move || {
        let (_, asks) = asked.get();
        let (of, path) = (of.clone(), path.clone());
        untracked(|| match asks {
            Asks::Nothing | Asks::States => None,
            Asks::Options | Asks::Types | Asks::Objects => Some(picked(of, path, asks).into_element()),
            Asks::Dated => Some(dated_line(of, path).into_element()),
            Asks::Typed(typing) => Some(typed(of, path, typing, None).into_element()),
        })
    });
    match is_phone() {
        true => view()
            .gap(px(6.0))
            .child(
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .child(view().flex_1().min_w(px(0.0)).child(property))
                    .child(view().flex_1().min_w(px(0.0)).child(condition))
                    .child(more),
            )
            .child(value),
        false => view()
            .flex_row()
            .items_center()
            .gap(px(8.0))
            .child(view().w(px(150.0)).child(property))
            .child(view().w(px(136.0)).child(condition))
            .child(view().flex_1().min_w(px(0.0)).child(value))
            .child(more),
    }
}

/// The chosen options, types or objects of a rule in a line; a press opens the rest.
fn picked(of: Of, path: Path, asks: Asks) -> impl IntoElement {
    let (rule, relations) = (of.rule(&path), of.relations);
    let shown = dynamic(move || {
        let (key, on) = rule.with(|f| (f.key.clone(), f.value.clone()));
        if on.is_empty() {
            return Some(faint(if asks == Asks::Objects { "Select objects…" } else { "Select options…" }).into_element());
        }
        let room = if asks == Asks::Options { 2 } else { 1 };
        let first = on.iter().take(room).map(|v| match asks {
            Asks::Options => pill(v.clone(), &relations.with(|r| option_color(r, &key, v))),
            _ => plain(rule.with(|f| read(|s| name_of(f, v, s)))).number_of_lines(1).flex_shrink(1.0).into_element(),
        });
        let first: Vec<AnyElement> = first.collect();
        let rest = on.len().saturating_sub(room);
        let rest = (rest > 0).then(|| plain(format!("+{rest}")).text_color(|| theme().muted_foreground));
        Some(view().flex_row().items_center().gap(px(6.0)).flex_1().min_w(px(0.0)).child(first).child(rest).into_element())
    });
    popped(signal(false), boxed().hover(|s| s.bg(|| theme().accent)).child(shown), move || {
        view().w(|| wide(288.0)).child(picking(of.clone(), path.clone(), asks))
    })
}

/// A date's value in a line: the range of days, and beside it the day or their number.
fn dated_line(of: Of, path: Path) -> impl IntoElement {
    let rule = of.rule(&path);
    let now = computed(move || rule.with(quick_of));
    let open = signal(false);
    let name = move || SharedString::from(now.get().map_or("Exact date", |q| q.name));
    let sign = boxed()
        .hover(|s| s.bg(|| theme().accent))
        .child(plain(name).number_of_lines(1).flex_1())
        .child(sign(Sign::Down, 12.0, || theme().muted_foreground));
    let (range_of, range_path) = (of.clone(), path.clone());
    let range = popped(open, sign, move || days(range_of.clone(), range_path.clone(), true, open));
    view().flex_row().items_center().gap(px(6.0)).child(view().flex_1().min_w(px(0.0)).child(range)).child(dynamic(move || {
        let (of, path) = (of.clone(), path.clone());
        let beside = match now.get()?.id {
            EXACT_DATE => {
                let at = untracked(|| day_of(rule));
                let open = signal(false);
                let day = dynamic(move || {
                    Some(match at.get() {
                        Some(ms) => plain(date_label(ms)).number_of_lines(1).into_element(),
                        None => faint("Select date").into_element(),
                    })
                });
                popped(open, boxed().hover(|s| s.bg(|| theme().accent)).child(day), move || {
                    let (of, path) = (of.clone(), path.clone());
                    view().items_center().child(month(at, move |ms| {
                        open.set(false);
                        of.change(&path, move |f| f.value = vec![ms.to_string()]);
                    }))
                })
                .into_element()
            }
            id if quick_counts(id) => untracked(|| typed(of, path, Typing::Days, None)).into_element(),
            _ => return None,
        };
        Some(view().flex_1().min_w(px(0.0)).child(beside))
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rule(key: &str, condition: &str, quick: &str, value: &[&str]) -> FilterRule {
        let value = value.iter().map(|v| (*v).to_owned()).collect();
        FilterRule { key: key.into(), condition: condition.into(), quick_option: quick.into(), value, ..FilterRule::default() }
    }

    fn relations() -> Vec<RelationDef> {
        let rel = |key: &str, format: &str, name: &str| RelationDef { key: key.into(), format: format.into(), name: name.into(), ..Default::default() };
        vec![rel("due", "date", "Due"), rel("tag", "tag", "Tag"), rel("done", "checkbox", "Done"), rel("cost", "number", "Cost"), rel("by", "object", "By")]
    }

    #[test]
    fn a_group_left_empty_goes_with_its_last_rule() {
        let one = |n: &str| rule("name", "like", "", &[n]);
        let start = vec![one("a"), FilterRule::group(Operator::And, vec![FilterRule::group(Operator::Or, vec![one("b"), one("c")])])];
        let mut rules = start.clone();
        take(&mut rules, &[1, 0, 0]);
        assert_eq!(rule_at(&rules, &[1, 0, 0]), Some(&one("c")));
        take(&mut rules, &[1, 0, 0]);
        assert_eq!(rules, [one("a")]);

        let mut rules = start.clone();
        double(&mut rules, &[1, 0]);
        assert_eq!(rules[1].nested[0], rules[1].nested[1]);
        into_group(&mut rules, &[1, 1, 0]);
        assert_eq!(rule_at(&rules, &[1, 1, 0, 0]), Some(&one("b")));
        // What changed meanwhile on another device is left alone.
        let mut rules = start.clone();
        for gone in [&[5][..], &[1, 3], &[0, 0], &[]] {
            take(&mut rules, gone);
            double(&mut rules, gone);
            into_group(&mut rules, gone);
        }
        assert_eq!(rules, start);
    }

    #[test]
    fn a_chip_says_how_it_filters_once_it_does() {
        let says = |f: FilterRule| {
            let (name, how, what) = said(&f, &relations(), |id| format!("<{id}>"));
            [name, how, what].into_iter().filter(|w| !w.is_empty()).collect::<Vec<_>>().join(" ")
        };
        assert_eq!(says(rule("name", "like", "", &["tea"])), "Name: “tea”");
        assert_eq!(says(rule("name", "notEqual", "", &["tea"])), "Name is not “tea”");
        assert_eq!(says(rule("name", "like", "", &[])), "Name");
        assert_eq!(says(rule("due", "less", "today", &[])), "Due: before today");
        assert_eq!(says(rule("due", "less", DAYS_AGO, &["1"])), "Due: before 1 day ago");
        assert_eq!(says(rule("due", "equal", "numberOfDaysNow", &["3"])), "Due: 3 days from now");
        assert_eq!(says(rule("due", "less", EXACT_DATE, &[])), "Due");
        assert_eq!(says(rule("tag", "notIn", "", &["a", "b"])), "Tag: not a, b");
        assert_eq!(says(rule("tag", "notEmpty", "", &[])), "Tag isn't empty");
        assert_eq!(says(rule("done", "equal", "", &[])), "Done is checked");
        assert_eq!(says(rule("cost", "greaterOrEqual", "", &["3"])), "Cost ≥ 3");
        assert_eq!(says(rule("by", "in", "", &["x"])), "By: <x>");
        assert_eq!(says(FilterRule::fresh_group()), "1 rule");
        // Roostr's own.
        assert_eq!(says(rule("serving", "notEqual", "", &["ok"])), "Served by: not ok");
        assert_eq!(says(rule("repeat", "notEmpty", "", &[])), "Repeat is recurring");
    }

    /// A date saved without a range is a day, and stays as it was saved while it can.
    #[test]
    fn a_rule_asked_otherwise_keeps_what_fits() {
        let asked = |mut f: FilterRule, id: &str| {
            let all = relations();
            let condition = conditions_for(&all, &f.key).iter().find(|c| c.id == id).unwrap();
            ask(&mut f, condition, &all);
            f
        };
        assert_eq!(asked(rule("due", "less", "", &["5"]), "greater"), rule("due", "greater", "", &["5"]));
        assert_eq!(asked(rule("due", "less", "lastWeek", &[]), "in"), rule("due", "in", "lastWeek", &[]));
        assert_eq!(asked(rule("due", "less", "lastWeek", &[]), "equal"), rule("due", "equal", "today", &[]));
        assert_eq!(asked(rule("due", "less", "", &["5"]), "in"), rule("due", "in", "today", &[]));
        assert_eq!(asked(rule("tag", "in", "", &["a", "b"]), "allIn"), rule("tag", "allIn", "", &["a", "b"]));
        assert_eq!(asked(rule("tag", "in", "", &["a", "b"]), "empty"), rule("tag", "empty", "", &[]));
    }

    #[test]
    fn a_number_half_typed_is_not_kept() {
        assert_eq!(parsed("-", Typing::Number), None);
        assert_eq!(parsed(" 2.5 ", Typing::Number), Some(vec!["2.5".to_owned()]));
        assert_eq!(parsed("", Typing::Number), Some(vec![]));
        assert_eq!(parsed("a, ,b", Typing::List), Some(vec!["a".to_owned(), "b".to_owned()]));
    }
}
