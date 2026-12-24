//! A table's columns: their titles, how wide they are and in what order, the menu of each, and
//! what is counted under them.

use std::cell::Cell;
use std::collections::HashMap;
use std::rc::Rc;

use nsh_base::{ButtonElement, HandleEdge, resize_handle, theme};
use nsh_core::prelude::*;
use nsh_core::{AccessibilityRole, MouseEvent};
use roostr_core::types::RelationDef;
use roostr_views::config::{Align as Side, Col, FilterRule, Formula, SortRule, rule_keys};
use roostr_views::rows::col_name;
use roostr_views::total::{Section, Total, formula_of, formulas_for};
use roostr_views::view::{Change, View as Shape};

use crate::controls::prop;
use crate::filters::{self, choice, does, wide};
use crate::live::{computed, later};
use crate::props::{self, Pick, formats, picks, popped, written};
use crate::shell::{is_phone, margin, touch, words};
use crate::sidebar::{ghost, landing};
use crate::signs::{Sign, sign};
use crate::table::open;
use crate::views_bar::{self, back, rule};

/// How narrow and how wide a column can be drawn.
const NARROW: f32 = 60.0;
const WIDEST: f32 = 1000.0;
/// One as narrow as this shows the icon of its property alone.
const SMALL: f32 = 70.0;
/// A phone's columns are all as wide.
const ON_PHONE: f32 = 144.0;
/// The room of the "+" after the last.
pub(crate) const PLUS: f32 = 48.0;

/// How tall the titles are.
pub(crate) fn head_line() -> f32 {
    if is_phone() { 40.0 } else { 36.0 }
}

/// The title being dragged: its column.
#[derive(Clone, Debug, PartialEq)]
struct Dragged(String);

/// The columns of the open view: Name, then the others it shows. On a phone Name stands over
/// them, in each row.
#[derive(Clone, Copy)]
pub(crate) struct Columns {
    id: Stored<Rc<str>>,
    view: Memo<Shape>,
    relations: Memo<Vec<RelationDef>>,
    /// The properties in columns, in order.
    pub keys: Memo<Vec<String>>,
    /// The one being made wider, and how wide it is so far.
    sizing: Signal<Option<(String, f32)>>,
    widths: Memo<HashMap<String, f32>>,
    /// The title under the pointer: its cells are marked.
    pub over: Signal<Option<String>>,
    /// Whether the view can only be looked at.
    pub fixed: Memo<bool>,
}

impl Columns {
    /// `room` is how wide the table's own view is.
    pub(crate) fn new(id: Rc<str>, view: Memo<Shape>, room: Signal<f32>) -> Self {
        let (relations, fixed) = (views_bar::relations(&id), views_bar::fixed(&id));
        let sizing = signal(None::<(String, f32)>);
        let keys = computed(move || {
            let name = (!is_phone()).then(|| "name".to_owned());
            view.with(|v| name.into_iter().chain(v.shown().map(|c| c.key.clone())).collect::<Vec<_>>())
        });
        let widths = computed(move || {
            let phone = is_phone();
            let drawn = |c: &Col| match sizing.with(|s| s.as_ref().filter(|s| s.0 == c.key).map(|s| s.1)) {
                Some(width) => width,
                None if phone => ON_PHONE,
                None => c.width,
            };
            view.with(|v| {
                let mut all: HashMap<String, f32> = v.shown().map(|c| (c.key.clone(), drawn(c))).collect();
                let name = match drawn(&v.name_column) {
                    // Of no width of its own: what the others leave, within reason.
                    0.0 => (room.get() - 2.0 * margin().0 - PLUS - all.values().sum::<f32>()).clamp(260.0, 500.0),
                    width => width,
                };
                all.insert("name".to_owned(), name);
                all
            })
        });
        Self { id: stored(id), view, relations, keys, sizing, widths, over: signal(None), fixed }
    }

    pub(crate) fn width(self, key: &str) -> f32 {
        self.widths.with(|w| w.get(key).copied().unwrap_or(ON_PHONE))
    }

    /// Where the column `key` starts, from the first one's start.
    pub(crate) fn start(self, key: &str) -> f32 {
        self.keys.with(|k| k.iter().take_while(|k| *k != key).map(|k| self.width(k)).sum())
    }

    /// How wide they are together.
    pub(crate) fn across(self) -> f32 {
        self.keys.with(|k| k.iter().map(|k| self.width(k)).sum())
    }

    pub(crate) fn side(self, key: &str) -> Side {
        self.view.with(|v| v.shown().find(|c| c.key == key).map(|c| c.align).unwrap_or_default())
    }

    fn formula(self, key: &str) -> Formula {
        let of = |v: &Shape| if key == "name" { Some(v.name_column.formula) } else { v.shown().find(|c| c.key == key).map(|c| c.formula) };
        self.view.with(of).unwrap_or(Formula::None)
    }

    fn id(self) -> Rc<str> {
        self.id.with(|id| id.clone())
    }

    fn change(self, f: impl FnOnce(&Shape) -> Vec<Change> + 'static) {
        views_bar::change(&self.id(), &self.view.with_untracked(|v| v.id.clone()), f);
    }

    /// Changes the column `key`.
    fn set(self, key: String, f: impl FnOnce(&mut Col) + 'static) {
        self.change(move |v| {
            let (mut cols, mut name) = (v.columns.clone(), v.name_column.clone());
            match key.as_str() {
                "name" => f(&mut name),
                key => {
                    if let Some(col) = cols.iter_mut().find(|c| c.key == key) {
                        f(col);
                    }
                }
            }
            vec![Change::Columns(cols, name)]
        });
    }

    /// Shows the property `key` beside the column `by`, wherever it was.
    fn place(self, key: String, by: String, after: bool) {
        self.change(move |v| vec![Change::Columns(placed(v.columns.clone(), &key, &by, after), v.name_column.clone())]);
    }

    /// The titles, and the "+" that adds one.
    pub(crate) fn head(self) -> impl IntoElement {
        let plus = signal(false);
        let id = self.id();
        let add = view()
            .w(px(PLUS))
            .h(|| px(head_line()))
            .items_center()
            .justify_center()
            .role(AccessibilityRole::Button)
            .label("Add column")
            .hover(|s| s.bg(|| theme().muted))
            .child(sign(Sign::Plus, 18.0, || theme().muted_foreground));
        view()
            .flex_row()
            .h(|| px(head_line()))
            .flex_shrink(0.0)
            .child(each(move || self.keys.get(), Clone::clone, move |key, _| self.title(key.get_untracked())))
            .child(when(move || !self.fixed.get(), move || {
                let (id, add) = (id.clone(), add.clone());
                popped(plus, add, move || crate::view_settings::properties(id.clone()))
            }))
    }

    fn title(self, key: String) -> AnyElement {
        let menu = signal(false);
        let fixed = key == "name";
        let named = key.clone();
        let name = computed(move || SharedString::from(self.relations.with(|r| title_of(&named, r))));
        let of = key.clone();
        let icon = computed(move || SharedString::from(self.relations.with(|r| if fixed { "Aa".to_owned() } else { prop(&of, r, false).icon })));
        let of = key.clone();
        let label = dynamic(move || {
            let words_shown = when(
                {
                    let of = of.clone();
                    move || self.width(&of) > SMALL
                },
                move || {
                    text(move || name.get())
                        .text_size(|| words(12.0))
                        .line_height(px(20.0))
                        .number_of_lines(1)
                        .flex_shrink(1.0)
                        .min_w(px(0.0))
                        .text_color(|| theme().muted_foreground)
                },
            );
            let line = padded(view().flex_row().items_center().gap(px(6.0)).overflow_hidden(), fixed).h(px(head_line()));
            let icon = text(move || icon.get()).text_size(px(12.0)).number_of_lines(1).flex_shrink(0.0).text_color(|| theme().muted_foreground);
            Some(sided(line, self.side(&of)).child(icon).child(words_shown))
        });
        let shown = view().label(move || SharedString::from(format!("{} column", name.get()))).child(label);
        let (wide, marked, hovered, target, carried, of) =
            (key.clone(), key.clone(), key.clone(), key.clone(), key.clone(), key.clone());
        let cell = view()
            .w(move || px(self.width(&wide)))
            .bg(move || {
                let on = menu.get() || self.over.with(|o| o.as_ref() == Some(&marked));
                theme().muted.opacity(if on { 1.0 } else { 0.0 })
            })
            .on_mouse_enter(move |_: &MouseEvent| self.over.set(Some(hovered.clone())))
            .on_mouse_leave(move |_: &MouseEvent| self.over.set(None));
        if untracked(|| self.fixed.get()) {
            return cell.child(shown).into_element();
        }
        let (sign, named) = untracked(|| (icon.get().to_string(), name.get().to_string()));
        let held = view()
            .when(!fixed, |v| v.drag_value(DragValue::new(Dragged(carried))).drag_preview(ghost(sign, named)))
            .child(popped(menu, shown, move || {
                self.menu(of.clone(), move || {
                    menu.try_set(false);
                })
            }));
        // Beside what is dragged, not in it: its own drag makes the column wider.
        let cell = cell.child(held).child(when(|| !touch(), move || self.edge(key.clone(), name.get_untracked())));
        let own = target.clone();
        // Name stays the first.
        landing(cell, true, move |d: &Dragged| d.0 != own, move |d: Dragged, after| self.place(d.0, target.clone(), after || fixed)).into_element()
    }

    /// The edge a drag makes the column wider or narrower by.
    fn edge(self, key: String, name: SharedString) -> impl IntoElement {
        let from = Rc::new(Cell::new(0.0));
        let (start, moving) = (key.clone(), key.clone());
        let began = from.clone();
        let width = move |by: &Points| (from.get() + by.0).round().clamp(NARROW, WIDEST);
        let last = width.clone();
        resize_handle()
            .edge(HandleEdge::Trailing)
            .accessibility_label(format!("Width of {name}"))
            .on_drag_start(move || began.set(untracked(|| self.width(&start))))
            .on_drag_move(move |by: &Points| self.sizing.set(Some((moving.clone(), width(by)))))
            .on_drag_end(move |by: &Points| {
                let width = last(by);
                // Drawn so until the view says so itself.
                self.sizing.set(Some((key.clone(), width)));
                self.set(key.clone(), move |c| c.width = width);
            })
            .child(view().w(px(2.0)).h_full().hover(|s| s.bg(|| theme().primary.opacity(0.6))))
    }

    /// What is counted under the columns; `totals` is what each came to.
    pub(crate) fn foot(self, totals: Signal<HashMap<String, Total>>) -> impl IntoElement {
        let cells = each(move || self.keys.get(), Clone::clone, move |key, _| self.counted(key.get_untracked(), totals));
        view().flex_row().min_h(px(48.0)).child(cells)
    }

    fn counted(self, key: String, totals: Signal<HashMap<String, Total>>) -> AnyElement {
        let menu = signal(false);
        let fixed = key == "name";
        let (of, by) = (key.clone(), key.clone());
        let chosen = computed(move || self.relations.with(|r| formula_of(r, &of, self.formula(&of))).map(|f| f.short));
        let total = computed(move || SharedString::from(totals.with(|t| t.get(&by).map(Total::text)).unwrap_or_default()));
        let line = |words: Text| words.text_size(px(14.0)).line_height(px(20.0)).number_of_lines(1);
        let (of, by) = (key.clone(), key.clone());
        let said = dynamic(move || {
            let cell = padded(view().flex_row().items_center().gap(px(4.0)).h(px(48.0)).overflow_hidden(), fixed);
            let cell = sided(cell, self.side(&of));
            Some(match chosen.get() {
                Some(name) => cell
                    .child(line(text(name)).flex_shrink(1.0).min_w(px(0.0)).text_color(|| theme().muted_foreground))
                    .child(line(text(move || total.get())).flex_shrink(0.0).max_w(relative(1.0)).text_color(|| theme().foreground)),
                None if self.fixed.get() => cell,
                // Only a pointer can rest on it; a finger has it in the title's menu.
                None => cell.child(
                    line(text("Calculate"))
                        .text_color(|| theme().muted_foreground)
                        .opacity(move || if menu.get() { 1.0_f32 } else { 0.0 })
                        .group_hover(|s| s.opacity(1.0)),
                ),
            })
        });
        let label = move || SharedString::from(format!("Calculate {}", self.relations.with(|r| title_of(&by, r))));
        let shown = view().group().label(label).hover(|s| s.bg(|| theme().muted)).child(said);
        let wide = key.clone();
        let cell = view().w(move || px(self.width(&wide))).flex_shrink(0.0);
        if untracked(|| self.fixed.get()) {
            return cell.child(shown).into_element();
        }
        cell.child(popped(menu, shown, move || {
            self.formulas(key.clone(), move || {
                menu.try_set(false);
            })
        }))
        .into_element()
    }

    fn formulas(self, key: String, close: impl Fn() + Copy + 'static) -> impl IntoElement {
        let now = untracked(|| self.formula(&key));
        let all = self.relations.with_untracked(|r| formulas_for(r, &key));
        let row = |name: &'static str, formula: Formula| {
            let key = key.clone();
            choice(name, move || formula == now, move || {
                close();
                self.set(key.clone(), move |c| c.formula = formula);
            })
            .into_element()
        };
        let mut rows = vec![row("None", Formula::None)];
        for section in [Section::Count, Section::Percent, Section::Math, Section::Date] {
            let own: Vec<AnyElement> = all.iter().filter(|f| f.section == section).map(|f| row(f.name, f.formula)).collect();
            if !own.is_empty() {
                rows.push(views_bar::title(section.name()).into_element());
                rows.extend(own);
            }
        }
        long(view().w(|| wide(230.0)).children(rows))
    }

    fn menu(self, key: String, close: impl Fn() + Copy + 'static) -> impl IntoElement {
        let at = signal(At::Top);
        dynamic(move || {
            let (now, key) = (at.get(), key.clone());
            let back = |name: &'static str| back(name, move || at.set(At::Top));
            Some(untracked(|| match now {
                At::Top => self.top(key, at, close).into_element(),
                At::Side => view().child(back("Align")).child(self.sides(key, close)).into_element(),
                At::Formula => view().child(back("Calculate")).child(self.formulas(key, close)).into_element(),
                At::Beside(after) => {
                    let title = if after { "Insert right" } else { "Insert left" };
                    view().child(back(title)).child(self.beside(key, after, at, close)).into_element()
                }
                At::Naming(name, after) => {
                    let made = move |rel: RelationDef| {
                        close();
                        self.place(rel.key, key.clone(), after);
                    };
                    formats(name, views_bar::space(&self.id()), made).into_element()
                }
            }))
        })
    }

    fn top(self, key: String, at: Signal<At>, close: impl Fn() + Copy + 'static) -> impl IntoElement {
        let rel = self.relations.with_untracked(|r| r.iter().find(|r| r.key == key).cloned()).filter(|r| !r.id.is_empty());
        let fixed = key == "name";
        let own = rel.map(|rel| {
            let id = rel.id.clone();
            // Its name changes here, for every view and object that has it. In a sheet the field would
            // bring the keyboard up over the rest.
            let name = (!rel.read_only && !touch()).then(|| {
                let of = id.clone();
                later(move |s| s.store.ensure_object(&of));
                let named = props::Cell { object: id.as_str().into(), rel: Rc::new(name_property()), locked: false, opened: None, bulk: None };
                let field = view().px(px(8.0)).h(px(30.0)).justify_center().rounded(px(6.0)).bg(|| theme().muted);
                field.child(written(named, "Property name"))
            });
            view().child(name).child(does(Sign::Settings, "Edit property", move || {
                close();
                open(id.clone());
            })).child(rule())
        });
        let rules = filters::Of::new(self.id());
        let sort = |desc: bool| {
            let (key, rules) = (key.clone(), rules.clone());
            move || {
                rules.show_line(true);
                close();
                let rule = SortRule { key: key.clone(), desc, empty_start: false };
                self.change(move |_| vec![Change::Sorts(vec![rule])]);
            }
        };
        let filter = {
            let (key, rules) = (key.clone(), rules.clone());
            move || {
                // Its value is asked for in the line of filters.
                rules.start(self.relations.with_untracked(|r| FilterRule::of(r, key.clone())), false);
                close();
            }
        };
        let hide = {
            let key = key.clone();
            move || {
                close();
                self.set(key.clone(), |c| c.visible = false);
            }
        };
        view()
            .w(|| wide(230.0))
            .child(own)
            .child(does(Sign::Filter, "Add filter", filter))
            .child(does(Sign::Ascending, "Sort ascending", sort(false)))
            .child(does(Sign::Descending, "Sort descending", sort(true)))
            .child((!fixed).then(|| does(Sign::Before, "Insert left", move || at.set(At::Beside(false)))))
            .child(does(Sign::After, "Insert right", move || at.set(At::Beside(true))))
            .child((!fixed).then(|| does(Sign::Hidden, "Hide property", hide)))
            .child(rule())
            .child((!fixed).then(|| leads(side_sign(untracked(|| self.side(&key))), "Align", move || at.set(At::Side))))
            .child(leads(Sign::Sum, "Calculate", move || at.set(At::Formula)))
    }

    fn sides(self, key: String, close: impl Fn() + Copy + 'static) -> impl IntoElement {
        let now = untracked(|| self.side(&key));
        let row = |(side, name): (Side, &'static str)| {
            let key = key.clone();
            let press = move || {
                close();
                self.set(key.clone(), move |c| c.align = side);
            };
            does(side_sign(side), name, press).child(view().flex_1()).child((side == now).then(|| sign(Sign::Check, 18.0, || theme().foreground))).into_element()
        };
        view().children([(Side::Left, "Left"), (Side::Center, "Center"), (Side::Right, "Right")].map(row))
    }

    /// The properties not shown, one of which goes beside the column `key`, and a new one by its
    /// name.
    fn beside(self, key: String, after: bool, at: Signal<At>, close: impl Fn() + Copy + 'static) -> impl IntoElement {
        let all = move |q: &str| -> Vec<Pick> {
            let shown = self.view.with(|v| v.shown().map(|c| c.key.clone()).collect::<Vec<_>>());
            self.relations.with(|r| {
                let rest = rule_keys(r, false).into_iter().filter(|k| k != "name" && !shown.contains(k));
                rest.map(|k| prop(&k, r, false)).filter(|p| p.name.to_lowercase().contains(q)).collect()
            })
        };
        let new: Rc<dyn Fn(String)> = Rc::new(move |name| at.set(At::Naming(name, after)));
        let pick = move |p: Pick| {
            close();
            self.place(p.id, key.clone(), after);
        };
        picks(all, pick, Some(("property".to_owned(), new)))
    }
}

/// Which list of a column's menu shows.
#[derive(Clone, PartialEq)]
enum At {
    Top,
    Side,
    Formula,
    /// A property to put beside it: after it, or before.
    Beside(bool),
    /// A new one of this name.
    Naming(String, bool),
}

/// `cols` with the column `key` shown beside `by`: after it, or before. Nothing stands before
/// Name, which is not among them.
fn placed(mut cols: Vec<Col>, key: &str, by: &str, after: bool) -> Vec<Col> {
    let own = cols.iter().position(|c| c.key == key).map(|at| cols.remove(at));
    let at = cols.iter().position(|c| c.key == by).map_or(0, |at| at + usize::from(after));
    cols.insert(at, Col { visible: true, ..own.unwrap_or_else(|| Col::new(key)) });
    cols
}

/// The Name of anything, as a property that can be changed.
pub(crate) fn name_property() -> RelationDef {
    RelationDef { key: "name".into(), name: "Name".into(), format: "shorttext".into(), ..RelationDef::default() }
}

fn title_of(key: &str, relations: &[RelationDef]) -> String {
    if key == "name" { "Name".to_owned() } else { col_name(key, relations) }
}

/// The room at a cell's sides; the first of a line starts further in.
pub(crate) fn padded(cell: View, first: bool) -> View {
    let side = if is_phone() { 16.0 } else { 14.0 };
    cell.pl(px(if first { 20.0 } else { side })).pr(px(side))
}

pub(crate) fn sided(cell: View, side: Side) -> View {
    match side {
        Side::Left => cell.justify_start(),
        Side::Center => cell.justify_center(),
        Side::Right => cell.justify_end(),
    }
}

fn side_sign(side: Side) -> Sign {
    match side {
        Side::Left => Sign::AtLeft,
        Side::Center => Sign::AtCenter,
        Side::Right => Sign::AtRight,
    }
}

/// A line of a menu that opens another list.
fn leads(icon: Sign, name: &'static str, press: impl Fn() + 'static) -> ButtonElement {
    does(icon, name, press).child(view().flex_1()).child(sign(Sign::Right, 16.0, || theme().muted_foreground))
}

/// A menu that can be taller than the window has room for; a phone's sheet scrolls by itself.
fn long(rows: View) -> AnyElement {
    if untracked(is_phone) {
        return rows.into_element();
    }
    scroll().max_h(|| px((window().height.0 - 140.0).clamp(160.0, 460.0))).child(rows).into_element()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_property_goes_where_it_is_put() {
        let cols = || {
            let hidden = Col { visible: false, width: 90.0, ..Col::new("cost") };
            vec![Col::new("due"), hidden, Col::new("stage")]
        };
        let keys = |cols: Vec<Col>| cols.iter().map(|c| c.key.clone()).collect::<Vec<_>>();
        assert_eq!(keys(placed(cols(), "due", "stage", true)), ["cost", "stage", "due"]);
        assert_eq!(keys(placed(cols(), "stage", "due", false)), ["stage", "due", "cost"]);
        assert_eq!(keys(placed(cols(), "stage", "name", true)), ["stage", "due", "cost"]);
        assert_eq!(keys(placed(cols(), "new", "due", true)), ["due", "new", "cost", "stage"]);
        // One that was hidden is shown, as wide as it was.
        let shown = placed(cols(), "cost", "stage", true).pop().unwrap();
        assert!(shown.visible && shown.width == 90.0);
    }
}
