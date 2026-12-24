//! The board, the calendar, the timeline and the graph: where each puts a record, and what a drag
//! of it writes.

use chrono::{Duration as Days, Local, NaiveDate, TimeZone as _};
use roostr_core::types::RelationOption;
use roostr_views::board::Group;
use roostr_views::view::{self as model, Change, Layout, View as Shape};

use nsh_testing::{TouchAction, TouchPointer};

use super::*;

/// `objects` and a collection of them all, its one view as `changes` make it.
fn vault(mut objects: Vec<Object>, changes: &[Change]) -> Arc<Vault> {
    let ids: Vec<String> = objects.iter().map(|o| o.id.clone()).collect();
    let mut view = collection(&ids.iter().map(String::as_str).collect::<Vec<_>>(), &[]);
    let writes = model::change(&view.fields, model::MAIN, changes);
    view.fields.extend(writes);
    objects.push(view);
    let mut vault = Vault::holding(objects);
    let option = |text: &str, color: &str| RelationOption { id: text.to_lowercase(), text: text.into(), color: color.into(), ..RelationOption::default() };
    let options = vec![option("Todo", "red"), option("Doing", "blue")];
    vault.relations.push(RelationDef { options, ..relation("stage", "status", "Stage") });
    vault.relations.push(relation("until", "date", "Until"));
    Arc::new(vault)
}

/// The view in `vault` as the object `id`: what a device keeps of one, its timeline's scale say,
/// the tests here share.
fn called(vault: &Arc<Vault>, id: &str) {
    vault.objects.lock().iter_mut().find(|o| o.id == "view").unwrap().id = id.into();
}

fn staged(stages: &[&str]) -> Vec<Object> {
    let mut all = tasks(stages.len());
    for (o, stage) in all.iter_mut().zip(stages) {
        if !stage.is_empty() {
            o.fields.insert("stage".into(), list(&[stage]));
        }
    }
    all
}

fn board(more: &[Change]) -> Vec<Change> {
    [Change::Layout(Layout::Kanban), Change::Group("stage".into())].into_iter().chain(more.iter().cloned()).collect()
}

fn stored(vault: &Vault) -> Shape {
    model::view(&vault.objects.lock().iter().find(|o| o.id == "view").unwrap().fields, model::MAIN)
}

fn order(vault: &Vault, column: &str) -> Vec<String> {
    stored(vault).card_order.into_iter().find(|o| o.group == column).map(|o| o.ids).unwrap_or_default()
}

fn place(app: &Headless, what: &str) -> Bounds<Points> {
    app.screen().layout(what).unwrap().unwrap_or_else(|| panic!("no {what}; on screen: {:?}", app.screen().texts())).bounds
}

/// Lets go of `what` over the point `at` of `onto`, from its top left corner.
fn onto(app: &mut Headless, what: &str, onto: &str, at: (f32, f32)) {
    let (from, to) = (place(app, what), place(app, onto));
    let x = to.origin.x.0 + at.0 - from.origin.x.0;
    let y = to.origin.y.0 + at.1 - from.origin.y.0;
    app.drag(what, Point::new(px(x), px(y)), DragOptions::default()).unwrap();
}

#[test]
fn a_card_takes_the_value_of_the_column_it_is_let_go_in() {
    let vault = vault(staged(&["Todo", "Todo", "Doing", ""]), &board(&[]));
    let mut app = app(&vault, "view");
    app.wait_for("Task 3").unwrap();
    app.wait_for("Uncategorized").unwrap();
    // Above the card there: that column is in an order by hand from now on, and no other.
    onto(&mut app, "text:Task 0", "text:Task 2", (20.0, -8.0));
    until(&mut app, "moved", |_| vault.field("t0", "stage") == Some(list(&["Doing"])));
    until(&mut app, "put first", |_| order(&vault, "Doing") == ["t0"]);
    assert_eq!(stored(&vault).card_order.len(), 1);
    until(&mut app, "shown there", |app| place(app, "text:Task 0").origin.y < place(app, "text:Task 2").origin.y);
    // Into the column with no value, on none of its cards: the value goes and no order is made.
    onto(&mut app, "text:Task 1", "text:Uncategorized", (30.0, 10.0));
    until(&mut app, "without a value", |_| vault.field("t1", "stage").is_none());
    app.wait(Duration::from_millis(600)).unwrap();
    assert!(order(&vault, "").is_empty());
}

#[test]
fn cards_are_put_in_an_order_by_hand() {
    let vault = vault(staged(&["Todo", "Todo", "Todo"]), &board(&[]));
    let mut app = app(&vault, "view");
    app.wait_for("Task 2").unwrap();
    onto(&mut app, "text:Task 2", "text:Task 0", (20.0, -8.0));
    until(&mut app, "first", |_| order(&vault, "Todo") == ["t2"]);
    let top = |app: &Headless, i: usize| place(app, &format!("text:Task {i}")).origin.y.0;
    until(&mut app, "shown so", |app| top(app, 2) < top(app, 0) && top(app, 0) < top(app, 1));
    assert_eq!(vault.field("t2", "stage"), Some(list(&["Todo"])), "it was in the column already");
}

#[test]
fn columns_are_hidden_moved_and_brought_back() {
    let vault = vault(staged(&["Todo", "Doing", ""]), &board(&[]));
    let mut app = app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    onto(&mut app, "role:button[Todo]", "role:button[Doing]", (150.0, 8.0));
    let ids = |vault: &Vault| stored(vault).groups.into_iter().map(|g| (g.id, g.hidden)).collect::<Vec<_>>();
    let is = |groups: &[(&str, bool)]| groups.iter().map(|(id, hidden)| ((*id).to_owned(), *hidden)).collect::<Vec<_>>();
    until(&mut app, "moved", |_| ids(&vault) == is(&[("Doing", false), ("Todo", false), ("", false)]));
    app.press("role:button[Doing]").unwrap();
    app.press("text:Hide Column").unwrap();
    until(&mut app, "hidden", |app| ids(&vault)[0] == ("Doing".to_owned(), true) && !app.shows("Task 1"));
    app.press("text:1 hidden column").unwrap();
    app.press("label:Show column Doing").unwrap();
    until(&mut app, "back", |app| !ids(&vault)[0].1 && app.shows("Task 1"));
}

/// The colour of a column of an option is the option's; another's is the view's.
#[test]
fn a_column_is_coloured() {
    let vault = vault(staged(&["Todo", ""]), &board(&[]));
    let mut app = app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    app.press("role:button[Uncategorized]").unwrap();
    app.press("label:teal").unwrap();
    until(&mut app, "coloured", |_| {
        let view = stored(&vault);
        view.group_colors && view.groups.contains(&Group { id: String::new(), hidden: false, color: "teal".into() })
    });
}

#[test]
fn a_card_is_made_in_its_column() {
    let vault = vault(staged(&["Todo", "Doing"]), &board(&[]));
    let mut app = app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    app.press("label:New Object in Doing").unwrap();
    app.wait_for("label:New object's name").unwrap();
    app.type_text("label:New object's name", "Fresh").unwrap();
    app.press_key("enter").unwrap();
    until(&mut app, "made there", |app| {
        let made = vault.objects.lock().last().cloned().unwrap();
        made.fields.get("stage") == Some(&list(&["Doing"])) && made.field_str("name") == "Fresh" && app.shows("Fresh")
    });
}

/// A property that links objects has a column for each one linked.
#[test]
fn a_card_is_linked_by_the_column_it_goes_to() {
    let mut objects = tasks(3);
    let link = Value::values(vec![Value::link("t9", "about")]);
    objects[0].fields.insert("about".into(), link.clone());
    let vault = vault(objects, &[Change::Layout(Layout::Kanban), Change::Group("about".into())]);
    vault.objects.lock().push(object("t9", "note", "Plan", &[]));
    let mut app = app(&vault, "view");
    app.wait_for("Plan").unwrap();
    app.wait_for("Task 2").unwrap();
    onto(&mut app, "text:Task 2", "text:Plan", (5.0, 5.0));
    until(&mut app, "linked", |_| vault.field("t2", "about") == Some(link.clone()));
    onto(&mut app, "text:Task 0", "text:Uncategorized", (5.0, 5.0));
    until(&mut app, "unlinked", |_| vault.field("t0", "about").is_none());
}

/// Neither a board that Roostr locks nor a record it does can be changed by dragging.
#[test]
fn what_is_locked_stays_where_it_is() {
    for locked in ["view", "t0"] {
        let vault = vault(staged(&["Todo", "Doing"]), &board(&[]));
        {
            let mut objects = vault.objects.lock();
            let object = objects.iter_mut().find(|o| o.id == locked).unwrap();
            object.fields.insert("tool_builtin".into(), Value::bool(true));
            object.fields.insert("tool_runtime".into(), words("shell"));
        }
        let mut app = app(&vault, "view");
        app.wait_for("Task 1").unwrap();
        onto(&mut app, "text:Task 0", "text:Task 1", (20.0, 5.0));
        app.wait(Duration::from_millis(300)).unwrap();
        assert!(vault.changes.lock().is_empty(), "{locked}");
        assert_eq!(app.screen().count("label:New Object in Doing").unwrap(), usize::from(locked == "t0"));
    }
}

fn today() -> NaiveDate {
    Local::now().date_naive()
}

fn noon(day: NaiveDate) -> i64 {
    Local.from_local_datetime(&day.and_hms_opt(12, 0, 0).unwrap()).unwrap().timestamp_millis()
}

fn due(days: &[Option<NaiveDate>]) -> Vec<Object> {
    let mut all = tasks(days.len());
    for (o, day) in all.iter_mut().zip(days) {
        if let Some(day) = day {
            o.fields.insert("due".into(), Value::int(noon(*day)));
        }
    }
    all
}

#[test]
fn a_record_goes_to_the_day_it_is_let_go_on() {
    // A day with one beside it in the same week, whatever today is.
    let monday = today() - Days::days(i64::from(chrono::Datelike::weekday(&today()).num_days_from_monday()));
    let vault = vault(due(&[Some(monday), Some(monday), Some(monday), Some(monday), Some(monday), Some(monday)]), &[
        Change::Layout(Layout::Calendar),
        Change::Date("due".into()),
    ]);
    let mut app = app(&vault, "view");
    app.wait_for("Task 0").unwrap();
    // Four show; the rest are a press away.
    app.wait_for("+2 More objects").unwrap();
    assert!(!app.shows("Task 5"));
    let wide = {
        let day = |d: NaiveDate| place(&app, &format!("label:New Object on {}", d.format("%-d %B"))).origin.x.0;
        day(monday + Days::days(1)) - day(monday)
    };
    app.drag("text:Task 0", Point::new(px(2.0 * wide + 10.0), px(5.0)), DragOptions::default()).unwrap();
    until(&mut app, "moved", |_| vault.field("t0", "due") == Some(Value::int(noon(monday + Days::days(2)))));
    app.wait_for("+1 More object").unwrap();
    app.press("text:+1 More object").unwrap();
    app.wait_for("Task 5").unwrap();
    app.press_key("escape").unwrap();
    // One made on a day has it.
    app.press(&format!("label:New Object on {}", (monday + Days::days(1)).format("%-d %B"))).unwrap();
    until(&mut app, "made", |_| {
        vault.objects.lock().last().unwrap().fields.get("due") == Some(&Value::int(noon(monday + Days::days(1))))
    });
}

/// When a record was made is not to be set: nothing drags it.
#[test]
fn a_calendar_of_when_things_were_made_moves_nothing() {
    let mut objects = tasks(1);
    objects[0].created_at = noon(today());
    let vault = vault(objects, &[Change::Layout(Layout::Calendar)]);
    let mut app = app(&vault, "view");
    app.wait_for("Task 0").unwrap();
    app.drag("text:Task 0", Point::new(px(200.0), px(5.0)), DragOptions::default()).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    assert!(vault.changes.lock().iter().all(|(_, p)| p.get("object_id") != Some(&json!("t0"))));
}

#[test]
fn a_bar_is_moved_and_stretched() {
    let (from, to) = (today(), today() + Days::days(4));
    let mut objects = due(&[Some(from), None]);
    objects[0].fields.insert("until".into(), Value::int(noon(to)));
    let vault = vault(objects, &[Change::Layout(Layout::Timeline), Change::Date("due".into()), Change::End("until".into())]);
    called(&vault, "scales");
    let mut app = app(&vault, "scales");
    app.wait_for("Task 0").unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    let dates = |vault: &Vault| ["due", "until"].map(|k| vault.field("t0", k).and_then(|v| v.int_value).unwrap());
    let on = |days: [i64; 2]| [noon(from + Days::days(days[0])), noon(from + Days::days(days[1]))];
    app.drag("text:Task 0", Point::new(px(85.0), px(4.0)), DragOptions::default()).unwrap();
    until(&mut app, "moved", |_| dates(&vault) == on([2, 6]));
    app.wait(Duration::from_millis(600)).unwrap();
    // The end is taken by its last points.
    app.drag("label:Task 0, end", Point::new(px(-75.0), px(8.0)), DragOptions::default()).unwrap();
    until(&mut app, "shorter", |_| dates(&vault) == on([2, 4]));
    app.wait(Duration::from_millis(600)).unwrap();
    app.drag("label:Task 0, start", Point::new(px(-115.0), px(8.0)), DragOptions::default()).unwrap();
    until(&mut app, "sooner", |_| dates(&vault) == on([-1, 4]));

    // At any scale it is under its days, and they are still the ones that show.
    let start = today() - Days::days(1);
    let monday = start - Days::days(i64::from(chrono::Datelike::weekday(&start).num_days_from_monday()));
    let (d, week) = (|d: NaiveDate| chrono::Datelike::day(&d), monday + Days::days(6));
    for (now, next, head) in [("Day", "Week", format!("text:{}–{}", d(monday), d(week))), ("Week", "Month", format!("text:{}", start.format("%B")))] {
        app.press(&format!("text:{now}")).unwrap();
        app.press(&format!("text:{next}")).unwrap();
        app.wait(Duration::from_millis(500)).unwrap();
        let bar = place(&app, "label:Task 0, start").origin.x.0;
        // The same days of another month can be laid out too.
        let heads = (0..app.screen().count(&head).unwrap()).map(|n| place(&app, &format!("{head} >> nth={n}")).origin.x.0);
        let near = heads.map(|x| (x - bar).abs()).fold(f32::MAX, f32::min);
        assert!(near < if next == "Week" { 98.0 } else { 155.0 }, "{next}: {near} from {head}");
        assert!((450.0..750.0).contains(&bar), "{next}: {bar}");
    }

    // One without dates is a press away, and gets them.
    app.press("text:No date: 1").unwrap();
    app.press("text:Set to today").unwrap();
    until(&mut app, "dated", |_| vault.field("t1", "due") == Some(Value::int(noon(today()))) && vault.field("t1", "until").is_some());
}

#[test]
fn a_graph_opens_what_is_pressed() {
    let mut objects = tasks(3);
    objects[0].fields.insert("about".into(), Value::values(vec![Value::link("t1", "about")]));
    let vault = vault(objects, &[Change::Layout(Layout::Graph)]);
    let mut app = app(&vault, "view");
    app.wait_for("label:Task 1").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    let dot = place(&app, "label:Task 1");
    let page = place(&app, "label:Records and their links");
    let at = Point::new(dot.origin.x + dot.size.width / 2.0 - page.origin.x, dot.origin.y + dot.size.height / 2.0 - page.origin.y);
    let down = TouchAction::Down { target: "label:Records and their links".into(), position: Some(at) };
    app.touch(&[TouchPointer::new(1, vec![down, TouchAction::Up])]).unwrap();
    app.wait_for("/app/object/t1 of 1 tabs").unwrap();
}

/// A day is narrower than most names: on any device and at any scale the name shows whole beside
/// its bar, on what shows, and on no other bar.
#[test]
fn a_bar_of_a_day_says_its_name() {
    let days = [0, 1, 4].map(|n| Some(today() + Days::days(n)));
    for (os, wide) in [(Os::Ios, 390.0), (Os::MacOs, 1200.0)] {
        let mut objects = due(&days);
        for o in &mut objects {
            let day = o.fields["due"].clone();
            o.fields.insert("until".into(), day);
        }
        let changes = [Change::Layout(Layout::Timeline), Change::Date("due".into()), Change::End("until".into())];
        let vault = vault(objects, &changes);
        let id = format!("days-{wide}");
        called(&vault, &id);
        let mut app = app_on(os, (wide, 800.0), &vault, &id);
        app.wait_for("Task 2").unwrap();
        for scale in ["Day", "Week", "Month"] {
            if scale != "Day" {
                let now = if scale == "Week" { "Day" } else { "Week" };
                app.press(&format!("text:{now}")).unwrap();
                app.wait(Duration::from_millis(400)).unwrap();
                app.press(&format!("text:{scale}")).unwrap();
            }
            app.wait(Duration::from_millis(700)).unwrap();
            let ends = |x: Bounds<Points>| (x.origin.x.0, x.origin.x.0 + x.size.width.0);
            for i in 0..3 {
                let name = place(&app, &format!("text:Task {i}"));
                let (left, right) = ends(name);
                assert!(left >= 0.0 && right <= wide && right - left > 35.0, "{os:?} {scale} {i}: {name:?}");
                for bar in 0..3 {
                    let grips = ["start", "end"].map(|end| place(&app, &format!("label:Task {bar}, {end}")));
                    let same_line = (0.0..grips[0].size.height.0).contains(&(name.origin.y.0 - grips[0].origin.y.0));
                    assert!(same_line == (bar == i), "{os:?} {scale}: {i} is on the line of {bar}");
                    // Its own bar ends where the name begins, or the other way round.
                    if bar == i {
                        let (from, to) = (ends(grips[0]).0, ends(grips[1]).1);
                        assert!(left >= to - 30.0 || right <= from + 30.0, "{os:?} {scale}: {left}..{right} on {from}..{to}");
                    }
                }
            }
        }
        // It is the record's as its bar is.
        app.press("text:Task 0").unwrap();
        app.wait_for("/app/object/t0 of 1 tabs").unwrap();
    }
}

/// A finger that rests on `what` and then drags it `by`.
fn finger(app: &mut Headless, what: &str, by: (f32, f32)) {
    let at = |k: f32| Point::new(px(12.0 + by.0 * k), px(10.0 + by.1 * k));
    let rest = |ms| TouchAction::Pause { duration: Some(Duration::from_millis(ms)) };
    let mut actions = vec![TouchAction::Down { target: what.to_owned(), position: Some(at(0.0)) }, rest(700)];
    actions.extend((1..=10).map(|k| TouchAction::Move { position: at(k as f32 / 10.0) }));
    actions.extend([rest(50), TouchAction::Up]);
    app.touch(&[TouchPointer::new(1, actions)]).unwrap();
}

#[test]
fn a_finger_drags_cards_days_and_bars() {
    let phone = |vault: &Arc<Vault>| app_on(Os::Ios, (390.0, 800.0), vault, "view");
    let cards = vault(staged(&["Todo", "Todo"]), &board(&[]));
    let mut app = phone(&cards);
    app.wait_for("Task 1").unwrap();
    for button in ["label:Column settings >> nth=0", "label:New Object in Todo"] {
        assert!(place(&app, button).size.height.0 >= 40.0, "{button}");
    }
    // The next column begins at the right of a phone.
    finger(&mut app, "text:Task 0", (290.0, 0.0));
    until(&mut app, "moved", |_| cards.field("t0", "stage") == Some(list(&["Doing"])));
    app.wait(Duration::from_millis(300)).unwrap();
    assert!(!app.shows("Move to bin"), "the menu of a rest is gone once it drags");

    let days = vault(due(&[Some(today())]), &[Change::Layout(Layout::Calendar), Change::Date("due".into())]);
    let mut app = phone(&days);
    // Under the month is the day pressed, today at first.
    app.wait_for("Task 0").unwrap();
    let to = if chrono::Datelike::day(&today()) > 14 { today() - Days::days(7) } else { today() + Days::days(7) };
    let (from, day) = (place(&app, "text:Task 0"), place(&app, &format!("label:{}, 0", to.format("%-d %B"))));
    assert!(day.size.width.0 >= 40.0 && day.size.height.0 >= 40.0);
    let by = (day.origin.x.0 + 10.0 - from.origin.x.0, day.origin.y.0 + 10.0 - from.origin.y.0);
    finger(&mut app, "text:Task 0", by);
    until(&mut app, "another day", |_| days.field("t0", "due") == Some(Value::int(noon(to))));
    app.wait_for_gone("text:Task 0", Duration::from_secs(5)).unwrap();
    app.press(&format!("label:{}, 1", to.format("%-d %B"))).unwrap();
    app.wait_for("Task 0").unwrap();

    let mut objects = due(&[Some(today())]);
    objects[0].fields.insert("until".into(), Value::int(noon(today() + Days::days(1))));
    let bars = vault(objects, &[Change::Layout(Layout::Timeline), Change::Date("due".into()), Change::End("until".into())]);
    let mut app = phone(&bars);
    app.wait_for("Task 0").unwrap();
    app.wait(Duration::from_millis(500)).unwrap();
    assert!(place(&app, "label:Task 0, end").size.width.0 >= 40.0);
    finger(&mut app, "label:Task 0, end", (42.0, 0.0));
    until(&mut app, "longer", |_| bars.field("t0", "until") == Some(Value::int(noon(today() + Days::days(2)))));
    assert_eq!(bars.field("t0", "due"), Some(Value::int(noon(today()))));
}
