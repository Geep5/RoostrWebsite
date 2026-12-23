//! A view's controls: its layout, its filters, its sorts, the properties it shows, and New.

use std::rc::Rc;

use nsh_base::{button, input, theme};
use nsh_core::prelude::*;
use roostr_core::objects::{object_icon, relation_emoji};
use roostr_core::types::{RelationDef, Value, is_system_type};
use roostr_core::{State, api};
use roostr_views::config::{
    self, Col, DEFAULT_WIDTH, FilterRule, SortRule, condition_of, conditions_for, filter_format,
    filter_keys, label_of, multi_value, needs_value, option_color, options_for,
};
use roostr_views::query::{DataViewKind, link_name, scoped_relations};

use crate::live::{act, peek, read};
use crate::props::{Pick, day_picker, faint, menu_row, picks, plain, popped};
use crate::table::{Spec, open, pill};

const LAYOUTS: [(&str, &str, &str); 4] =
    [("table", "▤", "Table"), ("kanban", "▥", "Board"), ("calendar", "🗓️", "Calendar"), ("gallery", "▦", "Gallery")];

/// The view whose controls these are.
#[derive(Clone)]
struct Of {
    id: Rc<str>,
    spec: Memo<Option<Spec>>,
    relations: Memo<Vec<RelationDef>>,
}

impl Of {
    fn set(&self, key: &str, value: Value) {
        act(|s| api::note::set_field(&self.id, key, value, s).detach_and_log_err(&s.rt));
    }

    fn filters(&self) -> Vec<FilterRule> {
        self.spec.with(|s| s.as_ref().map(|s| s.filters.clone()).unwrap_or_default())
    }

    fn sorts(&self) -> Vec<SortRule> {
        self.spec.with(|s| s.as_ref().map(|s| s.sorts.clone()).unwrap_or_default())
    }

    /// Changes one filter; `None` takes it away.
    fn refilter(&self, at: usize, f: impl FnOnce(FilterRule) -> Option<FilterRule>) {
        let mut rules = untracked(|| self.filters());
        if at < rules.len() {
            let rule = rules.remove(at);
            if let Some(rule) = f(rule) {
                rules.insert(at, rule);
            }
            self.set("viewFilters", config::filters_value(&rules));
        }
    }

    fn resort(&self, f: impl FnOnce(&mut Vec<SortRule>)) {
        let mut rules = untracked(|| self.sorts());
        f(&mut rules);
        self.set("viewSorts", config::sorts_value(&rules));
    }

    /// What can be filtered and sorted by, as a menu.
    fn choices(&self, q: &str) -> Vec<Pick> {
        self.relations.with(|relations| {
            let all = filter_keys(relations).into_iter().map(|key| prop(&key, relations, false));
            all.filter(|p| p.name.to_lowercase().contains(q)).collect()
        })
    }
}

fn prop(key: &str, relations: &[RelationDef], chosen: bool) -> Pick {
    let icon = match relations.iter().find(|r| r.key == key) {
        Some(rel) => peek(|s| relation_emoji(&s.store, rel, None, s.nav.space())).unwrap_or_default(),
        None => String::new(),
    };
    Pick { id: key.to_owned(), icon, name: label_of(relations, key), color: None, chosen }
}

fn label(line: impl IntoReactive<SharedString>, on: impl Fn() -> bool + 'static) -> impl IntoElement {
    text(line)
        .text_size(px(12.5))
        .px(px(7.0))
        .text_color(move || if on() { theme().primary } else { theme().muted_foreground })
}

pub(crate) fn controls(id: String, kind: DataViewKind, spec: Memo<Option<Spec>>) -> impl IntoElement {
    let of = id.clone();
    let relations = computed(move || read(|s| s.store.object(&of).map(|o| scoped_relations(s, &o)).unwrap_or_default()));
    let of = Of { id: id.clone().into(), spec, relations };
    let (layout, filter, sort, fields) = (signal(false), signal(false), signal(false), signal(false));
    let (a, b, c, d) = (of.clone(), of.clone(), of.clone(), of.clone());
    let (nf, ns) = (of.clone(), of.clone());
    let filters = computed(move || nf.filters().len());
    let sorts = computed(move || ns.sorts().len());
    let counted = |name: &'static str, n: Memo<usize>| {
        move || SharedString::from(if n.get() == 0 { name.to_owned() } else { format!("{name} {}", n.get()) })
    };
    view()
        .flex_row()
        .items_center()
        .child(popped(layout, label("Layout", || false), move || layouts(a.clone())))
        .child(popped(filter, label(counted("Filter", filters), move || filters.get() > 0), move || filter_rules(b.clone())))
        .child(popped(sort, label(counted("Sort", sorts), move || sorts.get() > 0), move || sort_rules(c.clone())))
        .child(popped(fields, label("Properties", || false), move || shown_props(d.clone())))
        .child(
            button()
                .ml(px(6.0))
                .px(px(12.0))
                .h(px(26.0))
                .justify_center()
                .rounded(px(7.0))
                .bg(|| theme().primary)
                .on_press(move || new_record(&id, kind))
                .child(text("New").text_size(px(12.5)).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().primary_foreground)),
        )
}

/// A record the view would show, opened.
fn new_record(id: &str, kind: DataViewKind) {
    let made = act(|s| {
        let object = s.store.object(id)?;
        Some((roostr_views::create::create_in_view(&object, kind, String::new(), None, s), object))
    });
    let Some((made, view)) = made else { return };
    spawn(async move {
        match made.await {
            Ok(Some(record)) => {
                if kind == DataViewKind::Collection {
                    let mut members = config::member_ids(&view.fields);
                    members.push(record.clone());
                    act(|s| roostr_views::query::set_members(&view.id, &members, s).detach_and_log_err(&s.rt));
                }
                open(record);
            }
            Ok(None) => {}
            Err(why) => log::error!("new record: {why:#}"),
        }
    });
}

fn layouts(of: Of) -> impl IntoElement {
    let spec = of.spec;
    let now = computed(move || spec.with(|s| s.as_ref().map(|s| s.layout.clone()).unwrap_or_default()));
    let rows = LAYOUTS.map(|(key, sign, name)| {
        let of = of.clone();
        menu_row(move || {
            of.set("viewType", Value::string(key));
            // A board needs something to group by.
            let grouped = of.spec.with_untracked(|s| s.as_ref().is_some_and(|s| !s.group.is_empty()));
            if key == "kanban" && !grouped {
                let first = of.relations.with_untracked(|r| groupings(r).into_iter().next().map(|r| r.key.clone()));
                if let Some(first) = first {
                    of.set("viewGroupKey", Value::string(first));
                }
            }
        })
        .child(plain(format!("{sign}  {name}")).flex_1())
        .child(when(move || now.with(|n| n == key), || plain("✓")))
        .into_element()
    });
    let by = of.clone();
    view().child(rows.into_iter().collect::<Vec<_>>()).child(dynamic(move || {
        let (field, title) = match now.get().as_str() {
            "kanban" => ("viewGroupKey", "Group by"),
            "calendar" => ("viewDateKey", "Show by"),
            _ => return None,
        };
        let of = by.clone();
        let choices = by.clone();
        let board = field == "viewGroupKey";
        let all = move |q: &str| {
            let on = choices.spec.with(|s| s.as_ref().map(|s| if board { s.group.clone() } else { s.date.clone() }).unwrap_or_default());
            choices.relations.with(|relations| {
                let mut out: Vec<Pick> = if board {
                    groupings(relations).into_iter().map(|r| prop(&r.key, relations, r.key == on)).collect()
                } else {
                    let dates = relations.iter().filter(|r| !r.hidden && r.format == "date" && !r.key.ends_with("edDate"));
                    dates.map(|r| prop(&r.key, relations, r.key == on)).collect()
                };
                if !board {
                    for (key, name) in [("createdDate", "Created date"), ("modifiedDate", "Modified date")] {
                        out.push(Pick { id: key.into(), icon: "🗓️".into(), name: name.into(), color: None, chosen: on == key });
                    }
                }
                out.retain(|p| p.name.to_lowercase().contains(q));
                out
            })
        };
        Some(
            view()
                .child(text(title).text_size(px(11.0)).px(px(8.0)).pt(px(8.0)).text_color(|| theme().muted_foreground))
                .child(picks(all, move |p| of.set(field, Value::string(p.id)), None)),
        )
    }))
}

/// Properties a board can have a column per value of: a status first, then tags, then boxes.
fn groupings(relations: &[RelationDef]) -> Vec<&RelationDef> {
    let rank = |r: &&RelationDef| ["status", "tag", "checkbox"].iter().position(|f| *f == r.format);
    let mut out: Vec<&RelationDef> = relations.iter().filter(|r| !r.hidden && rank(r).is_some()).collect();
    out.sort_by_key(|r| (rank(r), r.name.to_lowercase()));
    out
}

fn cross(name: &'static str, press: impl Fn() + 'static) -> impl IntoElement {
    button().px(px(6.0)).accessibility_label(name).on_press(press).child(text("×").text_color(|| theme().muted_foreground))
}

fn filter_rules(of: Of) -> impl IntoElement {
    let rules = of.clone();
    let count = computed(move || rules.filters().len());
    let adding = signal(false);
    let (rows, add, choices) = (of.clone(), of.clone(), of);
    view()
        .w(px(430.0))
        .gap(px(4.0))
        .child(each(move || (0..count.get()).collect::<Vec<_>>(), |i| *i, move |i, _| filter_row(rows.clone(), i.get_untracked())))
        .child(popped(adding, text("+ Add filter").text_size(px(12.5)).p(px(6.0)).text_color(|| theme().muted_foreground), move || {
            let (add, choices) = (add.clone(), choices.clone());
            picks(move |q| choices.choices(q), move |p| {
                adding.set(false);
                let first = add.relations.with_untracked(|r| &conditions_for(r, &p.id)[0]);
                let mut rules = untracked(|| add.filters());
                rules.push(FilterRule { key: p.id, condition: first.id.into(), quick_option: first.quick.into(), value: Vec::new() });
                add.set("viewFilters", config::filters_value(&rules));
            }, None)
        }))
}

fn filter_row(of: Of, at: usize) -> impl IntoElement {
    let rules = of.clone();
    let rule = computed(move || rules.filters().get(at).cloned().unwrap_or_default());
    let relations = of.relations;
    let choosing = signal(false);
    let (gone, change) = (of.clone(), of.clone());
    let name = move || SharedString::from(relations.with(|r| label_of(r, &rule.get().key)));
    let says = move || {
        let chip = relations.with(|r| condition_of(r, &rule.get()).map(|c| c.chip));
        SharedString::from(chip.unwrap_or("is").to_owned())
    };
    // The editor is made again only when what is edited changes, not at each value.
    let editing = computed(move || {
        let rule = rule.get();
        let needs = relations.with(|r| needs_value(r, &rule));
        needs.then_some((rule.key, rule.condition, rule.quick_option))
    });
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .min_h(px(32.0))
        .px(px(6.0))
        .child(plain(name).number_of_lines(1))
        .child(popped(choosing, text(says).text_size(px(12.5)).text_color(|| theme().primary), move || {
            let change = change.clone();
            let conditions = relations.with_untracked(|r| conditions_for(r, &rule.get_untracked().key));
            let rows: Vec<AnyElement> = conditions
                .iter()
                .map(|c| {
                    let change = change.clone();
                    menu_row(move || {
                        choosing.set(false);
                        change.refilter(at, |mut f| {
                            // A number of days and a date don't translate.
                            if f.quick_option != c.quick {
                                f.value.clear();
                            }
                            if !multi_value(c.id) {
                                f.value.truncate(1);
                            }
                            (f.condition, f.quick_option) = (c.id.into(), c.quick.into());
                            Some(f)
                        });
                    })
                    .child(plain(c.label))
                    .into_element()
                })
                .collect();
            view().child(rows)
        }))
        .child(view().flex_1().min_w(px(0.0)).child(dynamic({
            let of = of.clone();
            move || {
                editing.with(Option::is_some).then(|| {
                    let (of, _) = (of.clone(), editing.get());
                    untracked(|| filter_value(of, at, rule))
                })
            }
        })))
        .child(cross("Remove filter", move || gone.refilter(at, |_| None)))
}

/// What a filter compares with: options, objects, a day, or what is typed.
fn filter_value(of: Of, at: usize, rule: Memo<FilterRule>) -> AnyElement {
    let relations = of.relations;
    let f = rule.get_untracked();
    let format = relations.with_untracked(|r| filter_format(r, &f.key));
    let toggle = {
        let of = of.clone();
        move |value: String| {
            of.refilter(at, |mut f| {
                match f.value.iter().position(|v| *v == value) {
                    Some(i) => drop(f.value.remove(i)),
                    None if multi_value(&f.condition) => f.value.push(value),
                    None => f.value = vec![value],
                }
                Some(f)
            });
        }
    };
    let options = relations.with_untracked(|r| options_for(r, &f.key));
    let open = signal(false);
    if !options.is_empty() {
        let key = f.key.clone();
        let colors = key.clone();
        let sign = dynamic(move || {
            let on = rule.get().value;
            let pills = |v: &String| pill(v.clone(), &relations.with(|r| option_color(r, &colors, v)));
            let pills: Vec<AnyElement> = on.iter().map(pills).collect();
            if pills.is_empty() { faint("Choose…").into_element() } else { view().flex_row().flex_wrap().gap(px(4.0)).child(pills).into_element() }
        });
        return popped(open, sign, move || {
            let key = key.clone();
            let all = move |q: &str| {
                let on = rule.get().value;
                relations.with(|r| {
                    let hits = options_for(r, &key).into_iter().filter(|o| o.to_lowercase().contains(q));
                    hits.map(|o| Pick { id: o.clone(), icon: String::new(), color: Some(option_color(r, &key, &o)), chosen: on.contains(&o), name: o }).collect()
                })
            };
            let toggle = toggle.clone();
            picks(all, move |p| toggle(p.id), None)
        })
        .into_element();
    }
    if format == "object" || f.key == "type" {
        let types = f.key == "type";
        let named = move |v: &str, s: &State| match types {
            true => s.store.types.iter().find(|t| t.key == v).map_or_else(|| v.to_owned(), |t| t.name.clone()),
            false => link_name(&s.store, v),
        };
        let sign = dynamic(move || {
            let names: Vec<String> = read(|s| rule.get().value.iter().map(|v| named(v, s)).collect());
            Some(if names.is_empty() { faint("Choose…").into_element() } else { plain(names.join(", ")).number_of_lines(1).into_element() })
        });
        return popped(open, sign, move || {
            let toggle = toggle.clone();
            picks(move |q| read(|s| objects(q, types, &rule.get().value, s)), move |p| toggle(p.id), None)
        })
        .into_element();
    }
    let dated = (format == "date" || matches!(f.key.as_str(), "createdAt" | "updatedAt")) && f.quick_option.is_empty();
    if dated {
        let day = computed(move || rule.get().value.first().and_then(|v| v.parse::<i64>().ok()).filter(|ms| *ms != 0));
        return day_picker(signal(false), day, move |ms| of.refilter(at, |f| Some(FilterRule { value: vec![ms.to_string()], ..f })), None).into_element();
    }
    let many = multi_value(&f.condition);
    let relative = !f.quick_option.is_empty();
    let stored = move || rule.get().value.join(", ");
    let typed = signal(None::<String>);
    let keep = Rc::new(move || {
        let Some(line) = typed.get_untracked() else { return };
        typed.set(None);
        let value: Vec<String> = match (many, relative) {
            (true, _) => line.split(',').map(|v| v.trim().to_owned()).filter(|v| !v.is_empty()).collect(),
            (false, true) => vec![line.chars().filter(char::is_ascii_digit).collect()],
            (false, false) => vec![line],
        };
        let value = value.into_iter().filter(|v| !v.is_empty()).collect();
        of.refilter(at, |f| Some(FilterRule { value, ..f }));
    });
    let left = keep.clone();
    let unit = relations.with_untracked(|r| condition_of(r, &f).map(|c| c.unit)).unwrap_or_default();
    view()
        .flex_row()
        .items_center()
        .gap(px(6.0))
        .child(
            input()
                .value(move || typed.get().unwrap_or_else(stored))
                .on_change(move |t: &str| typed.set(Some(t.to_owned())))
                .on_submit(move |_: &str| keep())
                .on_blur(move || left())
                .placeholder(if many { "values, with commas" } else { "value" })
                .label("Filter value")
                .text_size(px(13.0))
                .text_color(|| theme().foreground)
                .flex_1()
                .h(px(24.0)),
        )
        .child((!unit.is_empty()).then(|| plain(unit)))
        .into_element()
}

/// The space's types, or its objects, a filter can name.
fn objects(q: &str, types: bool, on: &[String], s: &State) -> Vec<Pick> {
    let space = s.nav.space();
    if types {
        let here = s.store.types.iter().filter(|t| t.space == space && t.name.to_lowercase().contains(q));
        return here
            .map(|t| Pick { id: t.key.clone(), icon: roostr_core::objects::type_icon(&s.store, &t.key, space), name: t.name.clone(), color: None, chosen: on.contains(&t.key) })
            .collect();
    }
    let agents = s.store.agents.iter().filter(|a| a.channel == space).map(|a| (&a.id, object_icon(&s.store, &a.icon, "agent", space), &a.name));
    let others = s.store.summaries.iter().filter(|o| o.channel_id == space && !is_system_type(&o.type_key));
    let others = others.map(|o| (&o.id, object_icon(&s.store, &o.icon, &o.type_key, space), &o.name));
    agents
        .chain(others)
        .filter(|(id, _, name)| on.contains(id) || name.to_lowercase().contains(q))
        .take(60)
        .map(|(id, icon, name)| Pick { id: id.clone(), icon, name: name.clone(), color: None, chosen: on.contains(id) })
        .collect()
}

fn sort_rules(of: Of) -> impl IntoElement {
    let rules = of.clone();
    let shown = computed(move || rules.sorts().into_iter().map(|s| (s.key, s.desc)).collect::<Vec<_>>());
    let adding = signal(false);
    let (rows, add, choices) = (of.clone(), of.clone(), of);
    view()
        .w(px(300.0))
        .gap(px(2.0))
        .child(each(
            move || shown.get().into_iter().enumerate().collect::<Vec<_>>(),
            |(i, (key, _))| (*i, key.clone()),
            move |rule, _| {
                let (turn, up, gone, names) = (rows.clone(), rows.clone(), rows.clone(), rows.relations);
                let at = rule.with_untracked(|r| r.0);
                view()
                    .flex_row()
                    .items_center()
                    .gap(px(6.0))
                    .min_h(px(30.0))
                    .px(px(6.0))
                    .child(plain(move || SharedString::from(names.with(|r| rule.with(|x| label_of(r, &x.1.0))))).number_of_lines(1).flex_1())
                    .child(
                        button()
                            .on_press(move || turn.resort(|r| if let Some(r) = r.get_mut(at) { r.desc = !r.desc }))
                            .child(text(move || SharedString::from(if rule.with(|x| x.1.1) { "↓ Z–A" } else { "↑ A–Z" })).text_size(px(12.5)).text_color(|| theme().primary)),
                    )
                    .child((at > 0).then(|| {
                        button()
                            .accessibility_label("Sort by this first")
                            .on_press(move || up.resort(|r| if at < r.len() { r.swap(at, at - 1) }))
                            .child(text("⤒").text_color(|| theme().muted_foreground))
                    }))
                    .child(cross("Remove sort", move || gone.resort(|r| if at < r.len() { drop(r.remove(at)) })))
            },
        ))
        .child(popped(adding, text("+ Add sort").text_size(px(12.5)).p(px(6.0)).text_color(|| theme().muted_foreground), move || {
            let (add, choices) = (add.clone(), choices.clone());
            let all = move |q: &str| {
                let mut out = choices.choices(q);
                if "name".contains(q) {
                    out.insert(0, Pick { id: "name".into(), icon: String::new(), name: "Name".into(), color: None, chosen: false });
                }
                out
            };
            picks(all, move |p| {
                adding.set(false);
                add.resort(|r| {
                    r.retain(|r| r.key != p.id);
                    r.push(SortRule { key: p.id, desc: false, empty_start: false });
                });
            }, None)
        }))
}

/// Which properties the view shows, in order.
fn shown_props(of: Of) -> impl IntoElement {
    let choices = of.clone();
    let all = move |q: &str| {
        let on: Vec<String> = choices.spec.with(|s| s.as_ref().map(|s| s.cols.iter().map(|c| c.key.clone()).collect()).unwrap_or_default());
        choices.relations.with(|relations| {
            let rest = filter_keys(relations).into_iter().filter(|k| !on.contains(k));
            let rows = on.iter().map(|k| prop(k, relations, true)).chain(rest.map(|k| prop(&k, relations, false)));
            rows.filter(|p| p.name.to_lowercase().contains(q)).collect()
        })
    };
    picks(all, move |p| {
        let Some(spec) = of.spec.get_untracked() else { return };
        let mut cols = spec.cols;
        match cols.iter().position(|c| c.key == p.id) {
            Some(at) => drop(cols.remove(at)),
            None => cols.push(Col { key: p.id, width: DEFAULT_WIDTH }),
        }
        of.set("viewRelations", config::columns_value(&cols, spec.name_width));
    }, None)
}
