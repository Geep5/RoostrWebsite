//! The table, the list and the gallery: columns, totals, cells changed in place, pages of rows.

use roostr_views::config::{Align, Col, Formula, SortRule};
use roostr_views::view::{self as model, Change, Cover, View as Shape};

use super::*;

/// `objects`, and a collection of them all whose one view is as `changes` make it.
fn shaped(mut objects: Vec<Object>, changes: &[Change]) -> Arc<Vault> {
    let ids: Vec<String> = objects.iter().map(|o| o.id.clone()).collect();
    let mut view = collection(&ids.iter().map(String::as_str).collect::<Vec<_>>(), &[]);
    // What a device keeps of an object is shared by the tests: this one is theirs alone.
    view.id = "grid".into();
    let writes = model::change(&view.fields, model::MAIN, changes);
    view.fields.extend(writes);
    objects.push(view);
    let mut vault = Vault::holding(objects);
    vault.relations.extend([relation("cost", "number", "Cost"), relation("site", "url", "Site")]);
    Arc::new(vault)
}

fn columns(cols: Vec<Col>) -> Change {
    Change::Columns(cols, Col { width: 0.0, ..Col::new("name") })
}

fn cols(keys: &[&str]) -> Change {
    columns(keys.iter().map(|k| Col::new(*k)).collect())
}

fn stored(vault: &Vault) -> Shape {
    let objects = vault.objects.lock();
    model::view(&objects.iter().find(|o| o.id == "grid").unwrap().fields, model::MAIN)
}

fn shown(vault: &Vault) -> Vec<String> {
    stored(vault).shown().map(|c| c.key.clone()).collect()
}

fn place(app: &Headless, what: &str) -> Bounds<Points> {
    app.screen().layout(what).unwrap().unwrap_or_else(|| panic!("no {what}")).bounds
}

fn priced(n: usize) -> Vec<Object> {
    let mut all = tasks(n);
    for (i, o) in all.iter_mut().enumerate() {
        o.fields.insert("cost".into(), Value::int(i as i64));
    }
    all
}

#[test]
fn a_title_s_menu_sorts_hides_lines_up_and_puts_a_column_beside() {
    let vault = shaped(tasks(2), &[cols(&["description", "due"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("about 1").unwrap();
    app.press("label:Description column").unwrap();
    app.press("text:Sort descending").unwrap();
    let sorted = [SortRule { key: "description".into(), desc: true, empty_start: false }];
    until(&mut app, "sorted", |_| stored(&vault).sorts == sorted);
    until(&mut app, "asked so", |_| vault.queries.lock().iter().any(|q| q["sorts"][0]["key"] == "description" && q["sorts"][0]["type"] == "desc"));

    app.wait_for_gone("text:Insert left", Duration::from_secs(2)).unwrap();
    app.press("label:Due column").unwrap();
    app.press("text:Insert left").unwrap();
    app.wait_for("Done").unwrap();
    app.press("text:Done").unwrap();
    until(&mut app, "between them", |_| shown(&vault) == ["description", "done", "due"]);

    app.wait_for_gone("text:Insert left", Duration::from_secs(2)).unwrap();
    app.press("label:Due column").unwrap();
    app.press("text:Align").unwrap();
    app.press("text:Right").unwrap();
    until(&mut app, "lined up", |_| stored(&vault).shown().any(|c| c.key == "due" && c.align == Align::Right));

    app.press("label:Description column").unwrap();
    app.press("text:Hide property").unwrap();
    until(&mut app, "hidden", |app| shown(&vault) == ["done", "due"] && !app.shows("about 1"));

    app.press("label:Due column").unwrap();
    app.press("text:Add filter").unwrap();
    until(&mut app, "filtered", |_| stored(&vault).filters.iter().any(|f| f.key == "due"));
}

#[test]
fn a_column_is_dragged_wider_and_to_another_place() {
    let vault = shaped(tasks(2), &[cols(&["description", "due", "done"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("about 1").unwrap();
    let head = place(&app, "label:Description column");
    app.drag("label:Width of Description", Point::new(px(90.0), px(0.0)), DragOptions::default()).unwrap();
    until(&mut app, "wider", |_| stored(&vault).shown().next().is_some_and(|c| (c.width - 240.0).abs() < 12.0));
    let next = place(&app, "label:Due column").origin.x.0;
    assert!((next - head.origin.x.0 - 240.0).abs() < 14.0, "{next} after {head:?}");

    app.drag("label:Done column", Point::new(px(-420.0), px(0.0)), DragOptions::default()).unwrap();
    until(&mut app, "moved", |_| shown(&vault) == ["done", "description", "due"]);
}

/// The table holds a page of the rows; what is counted is all of them.
#[test]
fn totals_are_of_every_record_and_not_of_one_page() {
    let cost = Col { formula: Formula::Sum, ..Col::new("cost") };
    let name = Col { formula: Formula::Count, width: 0.0, ..Col::new("name") };
    let mut objects = priced(230);
    let mut view = object("grid", "query", "Things", &[("setOf", list(&["task"]))]);
    view.fields.extend(model::change(&view.fields, model::MAIN, &[Change::Columns(vec![cost, Col::new("due")], name), Change::PageLimit(20)]));
    objects.push(view);
    let mut vault = Vault::holding(objects);
    vault.relations.push(relation("cost", "number", "Cost"));
    let vault = Arc::new(vault);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 1").unwrap();
    // The whole of 0..230, and how many there are.
    let total = (0..230).sum::<i64>().to_string();
    assert!(!app.shows("Task 200"));
    until(&mut app, "asked for every cost", |_| vault.queries.lock().iter().any(|q| q["fields"] == json!(["cost", "name"]) || q["fields"] == json!(["cost"])));
    // They stand under the last row: every page comes on the way there.
    for _ in 0..40 {
        let seen = |n: &i32| {
            let at = app.screen().layout(&format!("text:Task {n}")).ok().flatten().map(|l| l.bounds.origin.y.0);
            at.is_some_and(|y| (300.0..700.0).contains(&y))
        };
        let row = (0..230).find(seen).unwrap();
        app.wheel(&format!("text:Task {row}"), Point::new(px(0.0), px(1200.0))).unwrap();
        app.wait(Duration::from_millis(60)).unwrap();
    }
    until(&mut app, "the last row", |app| app.shows("Task 229"));
    until(&mut app, "the sum", |app| app.shows(&format!("{} {}", &total[..2], &total[2..])) || app.shows(&total));
    app.wait_for("230").unwrap();
    let asked: Vec<u64> = vault.queries.lock().iter().filter_map(|q| q["limit"].as_u64()).collect();
    assert!(asked.iter().filter(|l| **l == 20).count() > 5, "a page at a time: {asked:?}");
}

#[test]
fn rows_slide_when_some_change_and_not_for_others_altogether() {
    let ids = |names: &str| names.chars().map(String::from).collect::<Vec<_>>();
    let slides = |old: &str, new: &str| crate::table::slides(&ids(old), &ids(new));
    assert!(slides("abcd", "dabc") && slides("abcd", "abd") && slides("abcd", "xabcd"));
    assert!(slides("abcdefgh", "bg"), "searched down to two");
    assert!(!slides("", "abc") && !slides("abc", "abc") && !slides("abcd", "wxyz") && !slides("abcdef", "awxyzv"));
}

/// The object's name goes as the page scrolls; the views' line and the titles stay, one under the
/// other, and still work there.
#[test]
fn a_tables_top_stays_as_the_page_scrolls() {
    for (os, size) in [(Os::MacOs, (1200.0, 800.0)), (Os::Ios, (390.0, 844.0))] {
        let vault = shaped(priced(60), &[cols(&["cost"])]);
        let mut app = app_on(os, size, &vault, "grid");
        app.wait_for("Task 0").unwrap();
        let top = |app: &Headless, what: &str| app.screen().layout(what).unwrap().map(|l| l.bounds.origin.y.0);
        let (settings, title) = ("label:View settings", "label:Cost column");
        let (line, under) = (top(&app, settings).unwrap(), top(&app, title).unwrap());
        app.wheel("text:Task 2", Point::new(px(0.0), px(900.0))).unwrap();
        until(&mut app, "the rows moved", |app| app.screen().layout("text:Task 0").unwrap().is_none_or(|l| l.bounds.origin.y.0 < 0.0));
        let (now, below) = (top(&app, settings).unwrap(), top(&app, title).unwrap());
        assert!(now < line - 40.0 && now >= 0.0, "{os:?}: the views' line went from {line} to {now}");
        assert_eq!(below - now, under - line, "{os:?}: the titles stay right under it");
        if os == Os::MacOs {
            // The wheel over them scrolls the page as well.
            app.wheel(title, Point::new(px(0.0), px(-5000.0))).unwrap();
            until(&mut app, "back at the top", |app| top(app, settings) == Some(line));
        }
        app.press(title).unwrap();
        app.wait_for("Calculate").unwrap();
    }
}

#[test]
fn a_formula_is_chosen_under_a_column() {
    let vault = shaped(priced(4), &[cols(&["cost"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 3").unwrap();
    app.press("label:Calculate Cost").unwrap();
    app.press("text:Average").unwrap();
    app.wait_for("1.5").unwrap();
    assert_eq!(stored(&vault).shown().next().unwrap().formula, Formula::Average);
    app.press("label:Calculate Cost").unwrap();
    app.press("text:None").unwrap();
    until(&mut app, "none", |app| !app.shows("1.5"));
}

/// A field over a narrow cell has the room to type in, and shows what is in it.
#[test]
fn a_narrow_cell_is_changed_in_a_wide_box() {
    let vault = shaped(priced(3), &[columns(vec![Col { width: 60.0, ..Col::new("cost") }])]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 2").unwrap();
    app.press("label:Cost of Task 2").unwrap();
    app.wait_for("label:Cost").unwrap();
    let field = place(&app, "label:Cost");
    assert!(field.size.width.0 >= 200.0 && field.size.height.0 >= 20.0, "{field:?}");
    app.type_text("label:Cost", "4\n").unwrap();
    until(&mut app, "saved", |_| vault.field("t2", "cost") == Some(Value::int(24)));
    until(&mut app, "closed", |app| app.screen().layout("label:Cost").unwrap().is_none());
    app.wait_for("24").unwrap();
    // Left with Escape, it stays as it was.
    app.press("label:Cost of Task 1").unwrap();
    app.press_key("escape").unwrap();
    until(&mut app, "closed", |app| app.screen().layout("label:Cost").unwrap().is_none());
    assert_eq!(vault.field("t1", "cost"), Some(Value::int(1)));
}

#[test]
fn a_name_is_changed_in_place_and_a_press_on_it_opens() {
    let vault = shaped(tasks(2), &[cols(&["description"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 1").unwrap();
    app.press("label:Name of Task 1").unwrap();
    app.type_text("label:Name >> nth=1", " again\n").unwrap();
    until(&mut app, "renamed", |_| vault.field("t1", "name") == Some(words("Task 1 again")));
    app.press("text:Task 0").unwrap();
    app.wait_for("/app/object/t0 of 1 tabs").unwrap();
}

#[test]
fn wrapped_rows_are_as_tall_as_what_they_say() {
    let long = "a long line that goes on and on, ".repeat(8);
    let mut objects = tasks(3);
    objects[1].fields.insert("description".into(), words(&long));
    let vault = shaped(objects, &[cols(&["description"]), Change::Wrap(true)]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 2").unwrap();
    let y = |app: &Headless, n: usize| place(app, &format!("text:Task {n}")).origin.y.0;
    until(&mut app, "laid out", |app| y(app, 2) - y(app, 0) > 150.0);
    // A box dragged over them goes by where they are.
    app.drag("text:about 0", Point::new(px(20.0), px(60.0)), DragOptions::default()).unwrap();
    app.wait_for("2 picked").unwrap();
}

#[test]
fn the_arrows_go_through_the_rows_and_return_opens_one() {
    let vault = shaped(tasks(4), &[]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 3").unwrap();
    app.hover("text:Task 0").unwrap();
    for _ in 0..3 {
        app.press_key("down").unwrap();
    }
    app.press_key("space").unwrap();
    app.wait_for("1 picked").unwrap();
    app.press_key("enter").unwrap();
    app.wait_for("/app/object/t2 of 1 tabs").unwrap();
}

#[test]
fn a_list_says_what_the_view_shows_and_takes_a_name() {
    let mut objects = priced(2);
    objects[0].fields.insert("site".into(), words("https://www.example.com/articles/2026/longest"));
    let vault = shaped(objects, &[Change::Layout(model::Layout::List), cols(&["cost", "site", "due"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("example.com/art…ongest").unwrap();
    assert!(!app.shows("about 0"), "a compact list has one line");
    app.press("label:Cost of Task 1").unwrap();
    app.type_text("label:Cost", "0\n").unwrap();
    until(&mut app, "changed", |_| vault.field("t1", "cost") == Some(Value::int(10)));
    app.press("text:New object").unwrap();
    app.type_text("label:New object's name", "Third\n").unwrap();
    app.wait_for("3 objects").unwrap();

    let mut writes = vault.objects.lock();
    let view = writes.iter_mut().find(|o| o.id == "grid").unwrap();
    let regular = model::change(&view.fields, model::MAIN, &[Change::ListSize(model::ListSize::Regular)]);
    view.fields.extend(regular);
    view.updated_at += 1;
    drop(writes);
    vault.tell.lock().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed("grid".into()))).unwrap();
    // What describes it has its own line.
    app.wait_for("about 0").unwrap();
}

#[test]
fn a_gallery_s_cards_are_as_big_as_asked_and_their_properties_change() {
    let vault = shaped(priced(5), &[Change::Layout(model::Layout::Gallery), cols(&["cost"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 4").unwrap();
    let across = |app: &Headless| {
        let top = place(app, "text:Task 0").origin.y.0;
        (0..5).filter(|n| place(app, &format!("text:Task {n}")).origin.y.0 == top).count()
    };
    let small = across(&app);
    app.press("label:Cost of Task 0").unwrap();
    app.type_text("label:Cost", "7\n").unwrap();
    until(&mut app, "changed", |_| vault.field("t0", "cost") == Some(Value::int(7)) || vault.field("t0", "cost") == Some(Value::int(70)));
    let mut objects = vault.objects.lock();
    let view = objects.iter_mut().find(|o| o.id == "grid").unwrap();
    let large = model::change(&view.fields, model::MAIN, &[Change::CardSize(model::CardSize::Large)]);
    view.fields.extend(large);
    view.updated_at += 1;
    drop(objects);
    vault.tell.lock().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed("grid".into()))).unwrap();
    until(&mut app, "fewer beside each other", |app| across(app) < small);
    app.press("label:New object").unwrap();
    until(&mut app, "made", |_| vault.objects.lock().iter().any(|o| o.id.starts_with("made-")));
}

/// A card's picture is the record's own cover, or the first of a property's files that is one.
#[test]
fn a_card_shows_the_picture_the_view_says() {
    let mut objects = tasks(2);
    objects[0].fields.insert("cover".into(), Value::link("pic", "cover"));
    objects[1].fields.insert("about".into(), Value::values(vec![Value::link("pic", "about")]));
    let picture = object("pic", "file", "sea.png", &[("file_mime", words("image/png")), ("file_hash", words("d07"))]);
    let shows = |cover: Cover| {
        let mut held = objects.clone();
        held.push(picture.clone());
        let vault = shaped(held, &[Change::Layout(model::Layout::Gallery), Change::Cover(cover), cols(&["description"])]);
        vault.objects.lock().iter_mut().find(|o| o.id == "grid").unwrap().fields.insert("collectionIds".into(), list(&["t0", "t1"]));
        let mut app = app(&vault, "grid");
        app.wait_for("Task 1").unwrap();
        app.wait(Duration::from_millis(600)).unwrap();
        // The name of a card with a picture stands under it.
        let top = place(&app, "text:Task 0").origin.y.0;
        top - place(&app, "text:Task 1").origin.y.0
    };
    assert!(shows(Cover::Object) > 60.0, "over the first alone");
    assert!(shows(Cover::Property("about".into())) < -60.0, "over the second alone");
    assert_eq!(shows(Cover::None), 0.0);
}

#[test]
fn on_a_phone_names_stay_over_the_cells_that_move() {
    let vault = shaped(priced(3), &[cols(&["cost", "description", "due", "done"])]);
    let mut app = app(&vault, "grid");
    app.wait_for("Task 2").unwrap();
    app.set_viewport(size(px(390.0), px(800.0))).unwrap();
    app.wait(Duration::from_millis(400)).unwrap();
    let (name, cell) = (place(&app, "text:Task 1"), place(&app, "label:Cost of Task 1"));
    assert!(cell.origin.y.0 >= name.origin.y.0 + name.size.height.0, "a cell is under the name: {cell:?} {name:?}");
    assert!(cell.size.height.0 >= 40.0, "a finger's: {cell:?}");
    app.press("label:Cost of Task 1").unwrap();
    app.wait_for("label:Cost").unwrap();
    app.type_text("label:Cost", "1\n").unwrap();
    until(&mut app, "changed", |_| vault.field("t1", "cost") == Some(Value::int(11)));
    app.press("label:Description column").unwrap();
    app.wait_for("Hide property").unwrap();
    assert!(place(&app, "text:Hide property").origin.x.0 < 80.0, "a sheet");
    app.press("text:Hide property").unwrap();
    until(&mut app, "hidden", |_| !shown(&vault).contains(&"description".to_owned()));
}

/// A finger that rests on a row has its menu; with rows picked, each has its box to press.
#[test]
fn a_finger_picks_rows_in_a_table_and_in_a_list() {
    for layout in [model::Layout::Table, model::Layout::List] {
        let vault = shaped(tasks(3), &[Change::Layout(layout), cols(&["description"])]);
        let mut app = app_on(Os::Ios, (390.0, 844.0), &vault, "grid");
        app.wait_for("Task 2").unwrap();
        assert!(app.screen().layout("label:Pick Task 1").unwrap().is_none(), "no room is taken by boxes");
        app.long_press("text:Task 1").unwrap();
        app.wait_for("Open in new tab").unwrap();
        assert!(place(&app, "text:Open in new tab").origin.x.0 < 80.0, "a sheet");
        app.back().unwrap();
        until(&mut app, "closed", |app| !app.shows("Open in new tab"));
        app.press("label:Pick Task 2").unwrap();
        app.wait_for("2 picked").unwrap();
        // Any part of the row will do.
        app.long_press("text:about 0").unwrap();
        app.wait_for("Open in new tab").unwrap();
    }
}

/// A long name stays in its card, on as many lines as it may have.
#[test]
fn a_card_s_name_stays_in_the_card() {
    let mut objects = tasks(2);
    objects[0].fields.insert("name".into(), words("A name that is longer than a small card on a phone is wide"));
    let vault = shaped(objects, &[Change::Layout(model::Layout::Gallery)]);
    let mut app = app_on(Os::Ios, (390.0, 844.0), &vault, "grid");
    app.wait_for("Task 1").unwrap();
    let name = place(&app, "text:/^A name that/");
    assert!(name.right().0 < place(&app, "text:Task 1").origin.x.0, "{name:?}");
}

/// What a view of a tool that Roostr locks shows can be read, not changed.
#[test]
fn a_view_that_is_locked_offers_no_change() {
    let vault = shaped(tasks(1), &[cols(&["description"])]);
    {
        let mut objects = vault.objects.lock();
        let view = objects.iter_mut().find(|o| o.id == "grid").unwrap();
        view.fields.insert("tool_builtin".into(), Value::bool(true));
        view.fields.insert("tool_runtime".into(), words("shell"));
    }
    let mut app = app(&vault, "grid");
    app.wait_for("about 0").unwrap();
    app.press("label:Description column").ok();
    app.wait(Duration::from_millis(200)).unwrap();
    assert!(!app.shows("Hide property") && !app.shows("New object"));
}

/// [`shaped`] over two tasks, one with a stage and an area, and columns of both.
fn sorted_out() -> Arc<Vault> {
    let mut objects = tasks(2);
    objects[1].fields.insert("stage".into(), list(&["Old"]));
    objects[1].fields.insert("area".into(), list(&["Old"]));
    let mut vault = shaped(objects, &[cols(&["stage", "area"])]);
    let own = Arc::get_mut(&mut vault).unwrap();
    own.relations.extend([relation("stage", "status", "Stage"), relation("area", "tag", "Area")]);
    vault
}

/// Makes the option `name` from the menu that is open.
fn make_option(app: &mut Headless, name: &str) {
    app.wait_for("label:Search").unwrap();
    app.type_text("label:Search", name).unwrap();
    app.press(&format!("text:+ New option “{name}”")).unwrap();
}

#[test]
fn a_new_option_is_chosen_too() {
    for (os, size) in [(Os::MacOs, (1200.0, 800.0)), (Os::Ios, (390.0, 844.0))] {
        let vault = sorted_out();
        let mut app = app_on(os, size, &vault, "grid");
        app.wait_for("Task 1").unwrap();
        app.press("label:Stage of Task 0").unwrap();
        make_option(&mut app, "First");
        until(&mut app, "chosen", |_| vault.field("t0", "stage") == Some(list(&["First"])));
        until(&mut app, "closed", |app| app.screen().layout("id:editing").unwrap().is_none());
        // One in the place of another; among several, beside them.
        app.press("label:Stage of Task 1").unwrap();
        make_option(&mut app, "Second");
        until(&mut app, "replaced", |_| vault.field("t1", "stage") == Some(list(&["Second"])));
        until(&mut app, "closed", |app| app.screen().layout("id:editing").unwrap().is_none());
        app.press("label:Area of Task 1").unwrap();
        make_option(&mut app, "Third");
        until(&mut app, "added", |_| vault.field("t1", "area") == Some(list(&["Old", "Third"])));
        app.type_text("label:Search", " again\n").unwrap();
        until(&mut app, "with Return", |_| vault.field("t1", "area") == Some(list(&["Old", "Third", "Third again"])));
    }
}

#[test]
fn a_new_option_is_what_a_filter_compares_with() {
    let vault = sorted_out();
    let mut app = app(&vault, "grid");
    app.wait_for("Task 1").unwrap();
    app.press("label:Stage column").unwrap();
    app.press("text:Add filter").unwrap();
    make_option(&mut app, "First");
    until(&mut app, "compared with", |_| stored(&vault).filters.iter().any(|f| f.value == ["First"]));
}

#[test]
fn an_option_made_and_not_kept_as_the_value_says_so() {
    for (os, size) in [(Os::MacOs, (1200.0, 800.0)), (Os::Ios, (390.0, 844.0))] {
        let vault = sorted_out();
        *vault.refuses.lock() = "stage".into();
        let mut app = app_on(os, size, &vault, "grid");
        app.wait_for("Task 1").unwrap();
        app.press("label:Stage of Task 1").unwrap();
        make_option(&mut app, "First");
        app.wait_for("The store said no").unwrap();
        assert!(vault.changes.lock().iter().any(|(_, p)| p.get("key") == Some(&json!("options"))), "the option is made");
        assert_eq!(vault.field("t1", "stage"), Some(list(&["Old"])));
    }
}
