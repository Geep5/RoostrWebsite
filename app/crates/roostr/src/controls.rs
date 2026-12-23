//! A view's controls: its layout, its filters, its sorts, the properties it shows, and New.

use std::rc::Rc;

use nsh_base::{button, input, theme};
use nsh_core::prelude::*;
use roostr_core::objects::{object_icon, relation_emoji, type_icon};
use roostr_core::relations::{create_relation, object_space_id};
use roostr_core::types::{ObjectSummary, RelationDef, Value, is_system_type};
use roostr_core::{State, api};
use roostr_props::rows::allowed_type_keys;
use roostr_views::bulk;
use roostr_views::config::{
    self, EXACT_DATE, FilterRule, SortRule, filter_format, flat_condition_of, flat_conditions_for,
    filter_keys, label_of, multi_value, needs_value, option_color, options_for,
};
use roostr_views::create::add_to_view;
use roostr_views::query::{DataViewKind, addable, link_name, scoped_relations, type_name};

use crate::live::{act, peek, read};
use crate::props::{Pick, day_picker, faint, formats, menu_row, picks, plain, popped};
use crate::rows::finished;
use crate::settings::{hint, says};
use crate::table::{Entry, Spec, getting, mark, open, pill};
use crate::templates;
use crate::shell::words;

const LAYOUTS: [(&str, &str, &str); 4] =
    [("table", "▤", "Table"), ("kanban", "▥", "Board"), ("calendar", "🗓️", "Calendar"), ("gallery", "▦", "Gallery")];

/// As wide as a menu wants to be, or as the window leaves it.
pub(crate) fn room(width: f32) -> Length {
    px(width.min(window().width.0 - 24.0)).into()
}

/// The view whose controls these are.
#[derive(Clone)]
struct Of {
    id: Rc<str>,
    spec: Memo<Option<Spec>>,
    relations: Memo<Vec<RelationDef>>,
}

impl Of {
    fn new(id: Rc<str>, spec: Memo<Option<Spec>>) -> Self {
        let of = id.clone();
        let relations = computed(move || read(|s| s.store.object(&of).map(|o| scoped_relations(s, &o)).unwrap_or_default()));
        Self { id, spec, relations }
    }

    /// The space it is in; a type Roostr brings is in whichever is open.
    fn space(&self) -> String {
        peek(|s| {
            let own = s.store.object(&self.id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default();
            if own.is_empty() { s.nav.space().to_owned() } else { own }
        })
    }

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

    /// Shows the property `key` or, `on` saying so, hides it; `None` turns it round.
    fn show(&self, key: String, on: Option<bool>) {
        let Some(object) = peek(|s| s.store.object(&self.id)) else { return };
        let cols = config::all_columns(&object.fields);
        let now = cols.iter().any(|c| c.key == key && c.visible);
        let on = on.unwrap_or(!now);
        if on != now {
            let cols = config::with_shown(cols, &key, on);
            self.set("viewRelations", config::columns_value(&cols, &config::name_column(&object.fields)));
        }
    }

    /// What can be sorted by.
    fn sortable(&self, q: &str) -> Vec<Pick> {
        let mut out = self.choices(q);
        if "name".contains(q) {
            out.insert(0, Pick { id: "name".into(), icon: String::new(), name: "Name".into(), color: None, chosen: false });
        }
        out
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
    // They stand in one line, which a phone has just the width for.
    text(line)
        .text_size(px(13.0))
        .px(px(7.0))
        .text_color(move || if on() { theme().primary } else { theme().muted_foreground })
}

pub(crate) fn controls(id: String, kind: DataViewKind, spec: Memo<Option<Spec>>, entry: Entry) -> impl IntoElement {
    let id: Rc<str> = id.into();
    let of = Of::new(id.clone(), spec);
    let (layout, filter, sort, fields) = (signal(false), signal(false), signal(false), signal(false));
    let (a, b, c, d) = (of.clone(), of.clone(), of.clone(), of.clone());
    let (nf, ns) = (of.clone(), of.clone());
    let filters = computed(move || nf.filters().len());
    let sorts = computed(move || ns.sorts().len());
    let counted = |name: &'static str, n: Memo<usize>| {
        move || SharedString::from(if n.get() == 0 { name.to_owned() } else { format!("{name} {}", n.get()) })
    };
    let first = match kind {
        DataViewKind::Query => Some(kinds(id.clone()).into_element()),
        DataViewKind::Collection => Some(adding(id.clone()).into_element()),
        DataViewKind::Type => Some(templates::gallery(id.clone()).into_element()),
    };
    let new = id.clone();
    view()
        .flex_row()
        .flex_wrap()
        // Beside open columns the page is narrow: what has no room goes under the rest.
        .flex_shrink(1.0)
        .items_center()
        .child(first)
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
                .on_press(move || {
                    // A table takes the name in place; cards have no line to type it in.
                    if spec.with_untracked(|s| s.as_ref().is_some_and(|s| s.layout == "table")) {
                        entry.begin();
                    } else {
                        make_and_open(&new, kind, None, entry.trouble);
                    }
                })
                .child(text("New").text_size(px(13.0)).font_weight(FontWeight::SEMIBOLD).text_color(|| theme().primary_foreground)),
        )
        .child(templates::choice(id.clone(), kind, move |template| make_and_open(&id, kind, Some(template), entry.trouble)))
}

/// Makes a record the view would show: named, and from a template (`None`: the usual one,
/// `Some(None)`: none). `done` gets its id, or none for one that opens by itself.
pub(crate) fn make(
    id: &str,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    done: impl Fn(anyhow::Result<Option<String>>) + 'static,
) {
    let made = act(|s| {
        let object = s.store.object(id)?;
        Some(add_to_view(&object, kind, name, template, s))
    });
    if let Some(made) = made {
        let made = finished(made);
        spawn(async move { done(made.await) });
    }
}

fn make_and_open(id: &str, kind: DataViewKind, template: Option<Option<String>>, trouble: Signal<String>) {
    make(id, kind, String::new(), template, move |made| match made {
        Ok(Some(record)) => open(record),
        Ok(None) => {}
        Err(why) => trouble.set(why.to_string()),
    });
}

/// The types a query shows: each opens on a press and can be taken away, others can be added.
fn kinds(id: Rc<str>) -> impl IntoElement {
    let of = id.clone();
    // Each type's key, its object where the space has it, its icon and its name.
    let shown = computed(move || {
        read(|s| {
            let Some(object) = s.store.object(&of) else { return Vec::new() };
            let space = object_space_id(&s.store, &object.fields);
            let kind = |key: String| {
                let own = s.store.types.iter().find(|t| t.key == key && t.space == space);
                let icon = type_icon(&s.store, &key, &space);
                (own.map(|t| t.id.clone()), icon, type_name(s, &key), key)
            };
            config::sources(&object.fields).into_iter().map(kind).collect()
        })
    });
    let opened = signal(false);
    let named = move || {
        SharedString::from(shown.with(|all| match all.len() {
            0 => "All objects".to_owned(),
            _ => all.iter().map(|k| k.2.as_str()).collect::<Vec<_>>().join(", "),
        }))
    };
    popped(opened, label(named, move || shown.with(|k| !k.is_empty())), move || {
        let id = id.clone();
        let save = move |keys: Vec<String>| {
            act(|s| api::note::set_field(&id, "setOf", config::sources_value(&keys), s).detach_and_log_err(&s.rt));
        };
        let without = save.clone();
        let keys = move || shown.with_untracked(|all| all.iter().map(|k| k.3.clone()).collect::<Vec<_>>());
        view()
            .child(view().px(px(8.0)).py(px(4.0)).child(hint("What this query shows")))
            .child(each(move || shown.get(), |k| k.3.clone(), move |kind, _| {
                let (object, icon, name, key) = kind.get_untracked();
                let without = without.clone();
                view()
                    .flex_row()
                    .items_center()
                    .child(
                        menu_row(move || {
                            if let Some(object) = object.clone() {
                                opened.set(false);
                                open(object);
                            }
                        })
                        .flex_1()
                        .gap(px(6.0))
                        .child(mark(&icon))
                        .child(plain(name.clone())),
                    )
                    .child(cross(format!("Stop showing {name}"), move || {
                        without(keys().into_iter().filter(|k| *k != key).collect());
                    }))
            }))
            .child(picks(
                move |q| read(|s| shown.with(|on| types_named(q, &[], s).into_iter().filter(|p| !on.iter().any(|k| k.3 == p.id)).collect())),
                move |p| save(keys().into_iter().chain([p.id]).collect()),
                None,
            ))
    })
}

/// Puts objects the space has in the collection, one after another.
fn adding(id: Rc<str>) -> impl IntoElement {
    popped(signal(false), label("+ Add object", || false), move || {
        let (of, to) = (id.clone(), id.clone());
        let trouble = signal(String::new());
        let space = peek(|s| s.store.object(&id).map(|o| object_space_id(&s.store, &o.fields)).unwrap_or_default());
        let all = move |q: &str| {
            read(|s| {
                let Some(collection) = s.store.object(&of) else { return Vec::new() };
                let named = |o: &&ObjectSummary| o.name.to_lowercase().contains(q);
                let pick = |o: &ObjectSummary| Pick {
                    id: o.id.clone(),
                    icon: object_icon(&s.store, &o.icon, &o.type_key, &o.channel_id),
                    name: if o.name.is_empty() { "Untitled".to_owned() } else { o.name.clone() },
                    color: None,
                    chosen: false,
                };
                addable(&collection, s).into_iter().filter(named).map(pick).collect()
            })
        };
        let add = move |p: Pick| {
            let added = peek(|s| bulk::add_to(to.to_string(), vec![p.id], s));
            spawn(async move { trouble.set(added.await.err().map(|why| why.to_string()).unwrap_or_default()) });
        };
        view().child(picks(all, add, None)).child(getting(space)).child(says(trouble, true))
    })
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
    let trouble = signal(String::new());
    view().child(rows.into_iter().collect::<Vec<_>>()).child(says(trouble, true)).child(dynamic(move || {
        let (field, title) = match now.get().as_str() {
            "kanban" => ("viewGroupKey", "Group by"),
            "calendar" => ("viewDateKey", "Show by"),
            _ => return None,
        };
        let of = by.clone();
        let (choices, space) = (by.clone(), by.space());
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
        let (what, format) = if board { ("tag property", "tag") } else { ("date property", "date") };
        let made = of.clone();
        let new: Rc<dyn Fn(String)> = Rc::new(move |name: String| {
            let created = act(|s| create_relation(&name, format, &[], &space, s));
            let made = made.clone();
            spawn(async move {
                match created.await {
                    Ok(rel) => {
                        trouble.set(String::new());
                        made.set(field, Value::string(rel.key));
                    }
                    Err(why) => trouble.set(why.to_string()),
                }
            });
        });
        Some(
            view()
                .child(text(title).text_size(|| words(11.0)).px(px(8.0)).pt(px(8.0)).text_color(|| theme().muted_foreground))
                .child(picks(all, move |p| of.set(field, Value::string(p.id)), Some((what.to_owned(), new)))),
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

fn cross(name: impl Into<SharedString>, press: impl Fn() + 'static) -> impl IntoElement {
    let name = name.into();
    let said = name.to_string();
    button().px(px(6.0)).accessibility_label(name).tooltip(crate::tips::says(move || said.clone())).on_press(press).child(text("×").text_color(|| theme().muted_foreground))
}

fn filter_rules(of: Of) -> impl IntoElement {
    let rules = of.clone();
    let count = computed(move || rules.filters().len());
    let adding = signal(false);
    let (rows, add, choices) = (of.clone(), of.clone(), of);
    view()
        .w(move || room(430.0))
        .gap(px(4.0))
        .child(each(move || (0..count.get()).collect::<Vec<_>>(), |i| *i, move |i, _| filter_row(rows.clone(), i.get_untracked())))
        .child(popped(adding, text("+ Add filter").text_size(|| words(12.5)).p(px(6.0)).text_color(|| theme().muted_foreground), move || {
            let (add, choices) = (add.clone(), choices.clone());
            picks(move |q| choices.choices(q), move |p| {
                adding.set(false);
                let mut rules = untracked(|| add.filters());
                rules.push(add.relations.with_untracked(|r| FilterRule::of(r, p.id)));
                add.set("viewFilters", config::filters_value(&rules));
            }, None)
        }))
}

fn filter_row(of: Of, at: usize) -> impl IntoElement {
    let rules = of.clone();
    let rule = computed(move || rules.filters().get(at).cloned().unwrap_or_default());
    let relations = of.relations;
    let (choosing, naming) = (signal(false), signal(false));
    let (gone, change, other) = (of.clone(), of.clone(), of.clone());
    let name = move || SharedString::from(relations.with(|r| label_of(r, &rule.get().key)));
    let says = move || {
        let chip = relations.with(|r| flat_condition_of(r, &rule.get()).map(|c| c.chip));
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
        .flex_wrap()
        .min_h(px(32.0))
        .px(px(6.0))
        .child(popped(naming, plain(name).number_of_lines(1), move || {
            let (choices, change) = (other.clone(), other.clone());
            picks(move |q| choices.choices(q), move |p| {
                naming.set(false);
                change.refilter(at, |f| Some(if f.key == p.id { f } else { change.relations.with_untracked(|r| FilterRule::of(r, p.id)) }));
            }, None)
        }))
        .child(popped(choosing, text(says).text_size(|| words(12.5)).text_color(|| theme().primary), move || {
            let change = change.clone();
            let conditions = relations.with_untracked(|r| flat_conditions_for(r, &rule.get_untracked().key));
            let rows: Vec<AnyElement> = conditions
                .into_iter()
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
        .child(view().flex_1().min_w(px(90.0)).child(dynamic({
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
            let (toggle, limit) = (toggle.clone(), f.key.clone());
            // Only what the property can link.
            let allowed = move |s: &State| {
                relations.with(|r| r.iter().find(|r| r.key == limit).map(|r| allowed_type_keys(s, r))).unwrap_or_default()
            };
            let all = move |q: &str| {
                let on = rule.get().value;
                read(|s| if types { types_named(q, &on, s) } else { objects(q, &on, &allowed(s), s) })
            };
            picks(all, move |p| toggle(p.id), None)
        })
        .into_element();
    }
    let dated = (format == "date" || matches!(f.key.as_str(), "createdAt" | "updatedAt")) && matches!(f.quick_option.as_str(), "" | EXACT_DATE);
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
    let unit = relations.with_untracked(|r| flat_condition_of(r, &f).map(|c| c.unit)).unwrap_or_default();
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
                .text_size(|| words(13.0))
                .text_color(|| theme().foreground)
                .flex_1()
                .h(px(24.0)),
        )
        .child((!unit.is_empty()).then(|| plain(unit)))
        .into_element()
}

/// The open space's types.
fn types_named(q: &str, on: &[String], s: &State) -> Vec<Pick> {
    let space = s.nav.space();
    let here = s.store.types.iter().filter(|t| t.space == space && t.name.to_lowercase().contains(q));
    here.map(|t| Pick { id: t.key.clone(), icon: type_icon(&s.store, &t.key, space), name: t.name.clone(), color: None, chosen: on.contains(&t.key) })
        .collect()
}

/// The open space's objects of the types `allowed`, of any when it names none.
fn objects(q: &str, on: &[String], allowed: &[String], s: &State) -> Vec<Pick> {
    let space = s.nav.space();
    let fits = |key: &str| if allowed.is_empty() { !is_system_type(key) } else { allowed.iter().any(|k| k == key) };
    let agents = s.store.agents.iter().filter(|a| a.channel == space && (allowed.is_empty() || fits("agent")));
    let agents = agents.map(|a| (&a.id, object_icon(&s.store, &a.icon, "agent", space), &a.name));
    let others = s.store.summaries.iter().filter(|o| o.channel_id == space && fits(&o.type_key));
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
    let count = computed(move || rules.sorts().len());
    let adding = signal(false);
    let (rows, add, choices) = (of.clone(), of.clone(), of);
    view()
        .w(move || room(400.0))
        .gap(px(2.0))
        .child(each(move || (0..count.get()).collect::<Vec<_>>(), |i| *i, move |i, _| sort_row(rows.clone(), i.get_untracked())))
        .child(popped(adding, text("+ Add sort").text_size(|| words(12.5)).p(px(6.0)).text_color(|| theme().muted_foreground), move || {
            let (add, choices) = (add.clone(), choices.clone());
            picks(move |q| choices.sortable(q), move |p| {
                adding.set(false);
                add.resort(|r| {
                    r.retain(|r| r.key != p.id);
                    r.push(SortRule { key: p.id, desc: false, empty_start: false });
                });
            }, None)
        }))
}

fn sort_row(of: Of, at: usize) -> impl IntoElement {
    let rules = of.clone();
    let rule = computed(move || rules.sorts().get(at).cloned().unwrap_or(SortRule { key: String::new(), desc: false, empty_start: false }));
    let names = of.relations;
    let naming = signal(false);
    let (other, turn, empty, up, gone) = (of.clone(), of.clone(), of.clone(), of.clone(), of);
    let name = move || SharedString::from(names.with(|r| rule.with(|x| if x.key == "name" { "Name".to_owned() } else { label_of(r, &x.key) })));
    let choice = |says: Box<dyn Fn() -> &'static str>, press: Box<dyn Fn()>| {
        button().on_press(press).child(text(move || SharedString::from(says())).text_size(|| words(12.5)).text_color(|| theme().primary))
    };
    view()
        .flex_row()
        .items_center()
        .gap(px(10.0))
        .min_h(px(30.0))
        .px(px(6.0))
        .child(view().flex_1().min_w(px(0.0)).child(popped(naming, plain(name).number_of_lines(1), move || {
            let (choices, change) = (other.clone(), other.clone());
            picks(move |q| choices.sortable(q), move |p| {
                naming.set(false);
                change.resort(|r| if let Some(r) = r.get_mut(at) { r.key = p.id });
            }, None)
        })))
        .child(choice(
            Box::new(move || if rule.with(|r| r.desc) { "↓ Z–A" } else { "↑ A–Z" }),
            Box::new(move || turn.resort(|r| if let Some(r) = r.get_mut(at) { r.desc = !r.desc })),
        ))
        .child(choice(
            Box::new(move || if rule.with(|r| r.empty_start) { "Empty first" } else { "Empty last" }),
            Box::new(move || empty.resort(|r| if let Some(r) = r.get_mut(at) { r.empty_start = !r.empty_start })),
        ))
        .child((at > 0).then(|| {
            button()
                .accessibility_label("Sort by this first")
                .tooltip(crate::tips::tip("Sort by this first"))
                .on_press(move || up.resort(|r| if at < r.len() { r.swap(at, at - 1) }))
                .child(text("⤒").text_color(|| theme().muted_foreground))
        }))
        .child(cross("Remove sort", move || gone.resort(|r| if at < r.len() { drop(r.remove(at)) })))
}

/// The "+" over a table's last column: shows another property, or makes one.
pub(crate) fn add_column(id: Rc<str>, spec: Memo<Option<Spec>>) -> impl IntoElement {
    let of = Of::new(id, spec);
    let sign = view().label("Add column").px(px(10.0)).child(text("+").text_size(px(16.0)).text_color(|| theme().muted_foreground));
    popped(signal(false), sign, move || shown_props(of.clone()))
}

/// Which properties the view shows, in order, and a new one by its name.
fn shown_props(of: Of) -> impl IntoElement {
    let naming = signal(None::<String>);
    dynamic(move || {
        let of = of.clone();
        Some(match naming.get() {
            None => untracked(|| chosen_props(of, naming)).into_element(),
            Some(name) => formats(name, of.space(), move |rel| {
                of.show(rel.key, Some(true));
                naming.set(None);
            })
            .into_element(),
        })
    })
}

fn chosen_props(of: Of, naming: Signal<Option<String>>) -> impl IntoElement {
    let choices = of.clone();
    let all = move |q: &str| {
        let on: Vec<String> = choices.spec.with(|s| s.as_ref().map(|s| s.cols.iter().map(|c| c.key.clone()).collect()).unwrap_or_default());
        choices.relations.with(|relations| {
            let rest = filter_keys(relations).into_iter().filter(|k| !on.contains(k));
            let rows = on.iter().map(|k| prop(k, relations, true)).chain(rest.map(|k| prop(&k, relations, false)));
            rows.filter(|p| p.name.to_lowercase().contains(q)).collect()
        })
    };
    let new: Rc<dyn Fn(String)> = Rc::new(move |name| naming.set(Some(name)));
    picks(all, move |p| of.show(p.id, None), Some(("property".to_owned(), new)))
}
