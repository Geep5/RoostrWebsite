//! The line over a view: its views, their settings, and what New makes.

use roostr_views::view::{self as model, CardSize, Cover, Layout, View as Shown};

use super::*;

/// A collection of `n` tasks with these views after its own one, and the vault it is in.
fn with_views(id: &str, n: usize, fields: &[(&str, Value)], more: &[(&str, &str, &str)]) -> Arc<Vault> {
    let mut objects = tasks(n);
    let ids: Vec<String> = (0..n).map(|i| format!("t{i}")).collect();
    let ids: Vec<&str> = ids.iter().map(String::as_str).collect();
    let entry = |(id, name, layout): &(&str, &str, &str)| {
        let by = [("viewGroupKey", "done"), ("viewDateKey", "due"), ("viewEndKey", "due")];
        Value::map([("id", *id), ("name", *name), ("viewType", *layout)].into_iter().chain(by).map(|(k, v)| (k.to_owned(), words(v))).collect())
    };
    let first = ("main", "First", "table");
    let views = std::iter::once(&first).chain(more).map(entry).collect();
    let mut all = vec![("collectionIds", list(&ids)), ("views", Value::values(views))];
    all.extend(fields.iter().cloned());
    objects.push(object(id, "collection", "Things", &all));
    Arc::new(Vault::holding(objects))
}

fn views(vault: &Vault, id: &str) -> Vec<Shown> {
    model::views(&vault.objects.lock().iter().find(|o| o.id == id).unwrap().fields)
}

fn names(vault: &Vault, id: &str) -> Vec<String> {
    views(vault, id).into_iter().map(|v| v.name).collect()
}

#[test]
fn each_view_has_its_own_look() {
    let vault = with_views("own", 2, &[("viewRelations", list(&["description"]))], &[("two", "Second", "table")]);
    let mut app = app(&vault, "own");
    app.wait_for("about 1").unwrap();
    app.press("role:tab[Second]").unwrap();
    until(&mut app, "its own columns", |app| !app.shows("about 1") && app.shows("Task 1"));
    // What is changed now is this view, not the first.
    app.press("label:View settings").unwrap();
    app.press("text:Properties").unwrap();
    app.press("role:switch[Due]").unwrap();
    until(&mut app, "shown", |_| views(&vault, "own")[1].shown().any(|c| c.key == "due"));
    assert!(!views(&vault, "own")[0].shown().any(|c| c.key == "due"));
}

#[test]
fn views_are_made_named_copied_and_deleted_but_for_the_last() {
    let vault = with_views("made", 1, &[], &[]);
    let mut app = app(&vault, "made");
    app.wait_for("First").unwrap();
    app.press("label:Create new view").unwrap();
    app.press("text:Gallery").unwrap();
    // Its settings show, ready to name it.
    app.type_text("label:View name", "Pictures\n").unwrap();
    until(&mut app, "named", |_| names(&vault, "made") == ["First", "Pictures"]);
    assert_eq!(views(&vault, "made")[1].layout, Layout::Gallery);

    app.right_click("role:tab[Pictures]").unwrap();
    app.press("text:Duplicate").unwrap();
    until(&mut app, "copied", |_| names(&vault, "made") == ["First", "Pictures", "Pictures"]);
    app.wait_for("Remove view").unwrap();
    app.press("text:Remove view").unwrap();
    until(&mut app, "the copy gone", |_| names(&vault, "made") == ["First", "Pictures"]);

    app.right_click("role:tab[First]").unwrap();
    app.press("text:Delete").unwrap();
    until(&mut app, "the first gone", |_| names(&vault, "made") == ["Pictures"]);
    // Its settings are the object's own now: what older apps show.
    assert_eq!(vault.field("made", "viewType"), Some(words("gallery")));
    until(&mut app, "one name", |app| !app.shows("First"));
    app.right_click("role:tab[Pictures]").unwrap();
    app.wait_for("Rename").unwrap();
    assert!(!app.shows("Delete"), "the last view stays");
}

#[test]
fn views_are_put_in_order_by_dragging_and_by_keys() {
    let vault = with_views("order", 1, &[], &[("b", "Second", "list"), ("c", "Third", "gallery")]);
    let mut app = app(&vault, "order");
    app.wait_for("Third").unwrap();
    let x = |app: &Headless, name: &str| app.screen().layout(&format!("role:tab[{name}]")).unwrap().unwrap().bounds.origin.x.0;
    let by = x(&app, "First") - x(&app, "Third") - 10.0;
    app.drag("role:tab[Third]", Point::new(px(by), px(0.0)), DragOptions::default()).unwrap();
    until(&mut app, "first", |_| names(&vault, "order") == ["Third", "First", "Second"]);
    // The first name the keyboard gets to that has another before it.
    until(&mut app, "one back", |app| {
        app.press_key("tab").unwrap();
        app.press_key("alt+left").unwrap();
        names(&vault, "order") != ["Third", "First", "Second"]
    });
    assert_eq!(names(&vault, "order"), ["First", "Third", "Second"]);
    // The one looked at stays open though another is first now.
    app.drag("role:tab[First]", Point::new(px(400.0), px(0.0)), DragOptions::default()).unwrap();
    app.wait(Duration::from_secs(1)).unwrap();
    let picked = |app: &Headless| app.screen().accessibility_state("role:tab[First]").unwrap().selected;
    assert!(picked(&app), "still the one shown");
}

#[test]
fn settings_copied_to_another_view_leave_its_name_and_layout() {
    let sort = json!({ "valuesValue": { "items": [{ "mapValue": { "entries": {
        "key": { "stringValue": "due" }, "type": { "stringValue": "desc" }, "empty": { "stringValue": "end" } } } }] } });
    let sort: Value = serde_json::from_value(sort).unwrap();
    let vault = with_views("copy", 1, &[("viewSorts", sort), ("viewRelations", list(&["due"]))], &[("b", "Other", "list")]);
    let mut app = app(&vault, "copy");
    app.wait_for("Other").unwrap();
    app.right_click("role:tab[First]").unwrap();
    app.press("text:Copy settings to…").unwrap();
    // The menu is drawn last.
    let last = app.screen().count("text:Other").unwrap() - 1;
    app.press(&format!("text:Other >> nth={last}")).unwrap();
    until(&mut app, "copied", |_| views(&vault, "copy")[1].sorts.len() == 1);
    let other = &views(&vault, "copy")[1];
    assert_eq!((other.name.as_str(), other.layout), ("Other", Layout::List));
    assert!(other.shown().any(|c| c.key == "due"));
}

/// Renaming starts typing over the name, whatever the menu it was asked for in.
#[test]
fn a_view_is_renamed_by_typing() {
    let vault = with_views("renamed", 1, &[], &[("b", "Second", "list")]);
    let mut app = app(&vault, "renamed");
    app.wait_for("Second").unwrap();
    app.right_click("role:tab[Second]").unwrap();
    app.press("text:Rename").unwrap();
    app.wait_for("label:View name").unwrap();
    assert_eq!(app.screen().input_text("label:View name").unwrap(), Some("Second"));
    // Typed without a press on the field: it has the caret, and what it said is selected.
    app.press_keys(&["m", "i", "n", "e", "enter"]).unwrap();
    until(&mut app, "named", |_| names(&vault, "renamed") == ["First", "mine"]);

    app.set_viewport(size(px(390.0), px(800.0))).unwrap();
    app.wait_for("label:View: mine").unwrap();
    app.press("label:View: mine").unwrap();
    app.press("label:More >> nth=1").unwrap();
    app.press("text:Rename").unwrap();
    app.wait_for("label:View name").unwrap();
    assert!(!app.shows("Add a view"), "the settings wait until the list is gone");
    app.press_keys(&["o", "u", "r", "s", "enter"]).unwrap();
    until(&mut app, "named again", |_| names(&vault, "renamed") == ["First", "ours"]);
}

/// The space's first select has nothing to do with these: a board of it would be empty.
#[test]
fn a_new_board_and_calendar_go_by_what_the_records_have() {
    let vault = with_views("goes", 3, &[], &[]);
    let mut vault = Arc::into_inner(vault).unwrap();
    vault.relations.insert(0, relation("voice", "status", "Voice"));
    vault.relations.insert(0, relation("expires", "date", "Expires"));
    vault.relations.push(relation("stage", "status", "Stage"));
    for o in vault.objects.lock().iter_mut().take(2) {
        o.fields.insert("stage".into(), words("doing"));
        o.fields.insert("due".into(), Value::int(1_700_000_000_000));
    }
    let vault = Arc::new(vault);
    let mut app = app(&vault, "goes");
    app.wait_for("Task 0").unwrap();
    app.press("label:Create new view").unwrap();
    app.press("text:Kanban").unwrap();
    until(&mut app, "made", |_| views(&vault, "goes").len() == 2);
    assert_eq!(views(&vault, "goes")[1].group, "stage");
    app.wait_for("label:View name").unwrap();
    app.press("text:Layout").unwrap();
    app.press("role:radio[Calendar]").unwrap();
    until(&mut app, "a calendar", |_| views(&vault, "goes")[1].layout == Layout::Calendar);
    assert_eq!(views(&vault, "goes")[1].date, "due");
}

#[test]
fn every_layout_is_set_to_what_it_can_be() {
    let vault = with_views("set", 1, &[], &[]);
    vault.objects.lock()[0].fields.insert("due".into(), Value::int(1_700_000_000_000));
    let mut app = app(&vault, "set");
    let now = || views(&vault, "set").remove(0);
    app.wait_for("Task 0").unwrap();
    app.press("label:View settings").unwrap();
    app.press("text:Layout").unwrap();
    app.press("role:switch[Wrap content]").unwrap();
    until(&mut app, "wrapped", |_| now().wrap);
    for (layout, asked) in [
        (Layout::List, vec!["Size", "Show icon"]),
        (Layout::Gallery, vec!["Card size", "Cover", "Fit media", "Show icon", "Page limit"]),
        (Layout::Kanban, vec!["Cover", "Fit media", "Group by", "Color columns", "Show icon", "Page limit"]),
        (Layout::Calendar, vec!["Date property", "Show icon"]),
        (Layout::Timeline, vec!["Start date", "End date", "Show icon"]),
        (Layout::Graph, vec![]),
    ] {
        app.press(&format!("role:radio[{}]", layout.name())).unwrap();
        until(&mut app, layout.name(), |_| now().layout == layout);
        for line in asked {
            app.wait_for(line).unwrap();
        }
    }
    assert!(!app.shows("Show icon"), "a graph has no such setting");
    // A board and a timeline found something to go by themselves.
    assert_eq!((now().group.as_str(), now().date.as_str(), now().end.as_str()), ("done", "due", "due"));

    app.press("role:radio[Gallery]").unwrap();
    app.press("text:Card size").unwrap();
    app.press("text:Large").unwrap();
    app.press("text:Cover").unwrap();
    app.press("text:None").unwrap();
    app.press("text:Page limit").unwrap();
    app.press("text:84").unwrap();
    app.press("role:switch[Show icon]").unwrap();
    until(&mut app, "all set", |_| {
        let v = now();
        v.card_size == CardSize::Large && v.cover == Cover::None && v.page_limit == 84 && v.hide_icon
    });
}

#[test]
fn a_view_s_properties_are_found_put_in_order_and_made() {
    let vault = with_views("props", 1, &[("viewRelations", list(&["description", "due"]))], &[]);
    let mut app = app(&vault, "props");
    let shown = || views(&vault, "props")[0].shown().map(|c| c.key.clone()).collect::<Vec<_>>();
    app.wait_for("about 0").unwrap();
    app.press("label:View settings").unwrap();
    app.press("text:Properties").unwrap();
    let y = |app: &Headless, name: &str| app.screen().layout(&format!("role:switch[{name}]")).unwrap().unwrap().bounds.origin.y.0;
    let by = y(&app, "Description") - y(&app, "Due") - 8.0;
    app.drag("role:switch[Due]", Point::new(px(0.0), px(by)), DragOptions::default()).unwrap();
    until(&mut app, "first", |_| shown() == ["due", "description"]);
    app.type_text("label:Search", "Done\n").unwrap();
    until(&mut app, "found", |_| shown() == ["due", "description", "done"]);
    app.clear("label:Search").unwrap();
    app.type_text("label:Search", "Size").unwrap();
    app.press("text:New property “Size”").unwrap();
    app.press("text:Number").unwrap();
    until(&mut app, "made", |_| shown() == ["due", "description", "done", "size"]);
}

#[test]
fn names_without_room_are_one_that_lists_them() {
    let more: Vec<(String, String)> = (0..9).map(|i| (format!("v{i}"), format!("A rather long name {i}"))).collect();
    let more: Vec<(&str, &str, &str)> = more.iter().map(|(id, name)| (id.as_str(), name.as_str(), "table")).collect();
    let vault = with_views("many", 1, &[], &more);
    let mut app = app(&vault, "many");
    app.wait_for("label:View: First").unwrap();
    app.press("label:View: First").unwrap();
    app.press("text:A rather long name 3").unwrap();
    app.wait_for("label:View: A rather long name 3").unwrap();
    app.set_viewport(size(px(3000.0), px(800.0))).unwrap();
    app.wait_for("role:tab[A rather long name 8]").unwrap();
    assert!(app.shows("First"));
}

#[test]
fn on_a_phone_every_button_has_room_for_a_finger() {
    let vault = with_views("phone", 1, &[], &[("b", "Second", "list")]);
    let mut app = app(&vault, "phone");
    app.wait_for("Task 0").unwrap();
    app.set_viewport(size(px(390.0), px(800.0))).unwrap();
    app.wait_for("label:View: First").unwrap();
    let fits = |app: &Headless, what: &str| {
        let b = app.screen().layout(what).unwrap().unwrap().bounds;
        assert!(b.origin.x.0 >= 0.0 && b.origin.x.0 + b.size.width.0 <= 390.0, "{what}: {b:?}");
        assert!(b.size.height.0 >= 40.0, "{what}: {b:?}");
    };
    for what in ["label:View: First", "label:Search this view", "label:View settings", "label:New from a template"] {
        fits(&app, what);
    }
    app.press("label:Search this view").unwrap();
    app.wait_for("label:Stop searching").unwrap();
    fits(&app, "label:Stop searching");
    fits(&app, "label:New from a template");
    app.press("label:Stop searching").unwrap();
    app.press("label:View settings").unwrap();
    app.press("text:Layout").unwrap();
    app.press("role:radio[List]").unwrap();
    until(&mut app, "a list", |_| views(&vault, "phone")[0].layout == Layout::List);
    fits(&app, "role:switch[Show icon]");
    app.press("label:Back from Layout").unwrap();
    app.press("text:Properties").unwrap();
    app.press("role:switch[Due]").unwrap();
    until(&mut app, "shown", |_| views(&vault, "phone")[0].shown().any(|c| c.key == "due"));
}

#[test]
fn new_starts_as_the_view_says() {
    let mut objects = tasks(1);
    objects.push(object("type-note", "type", "Note", &[("key", words("note"))]));
    objects.push(object("tpl", "template", "Weekly", &[("target_type", words("type-note"))]));
    objects.push(object("starts", "collection", "Things", &[("collectionIds", list(&["t0"])), ("viewType", words("gallery"))]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "starts");
    app.wait_for("Task 0").unwrap();
    app.press("label:New from a template").unwrap();
    app.press("text:Default type").unwrap();
    app.press("text:Note").unwrap();
    until(&mut app, "its type", |_| views(&vault, "starts")[0].default_type == "note");
    app.press("text:Default template").unwrap();
    app.press("text:Weekly").unwrap();
    until(&mut app, "its template", |_| views(&vault, "starts")[0].default_template == "tpl");
    app.press_key("escape").unwrap();
    app.press("text:New").unwrap();
    until(&mut app, "made", |_| vault.objects.lock().iter().any(|o| o.id.starts_with("made") && o.type_key == "note"));
}

#[test]
fn a_view_is_searched_and_the_search_goes_with_escape() {
    let vault = with_views("find", 2, &[], &[]);
    let mut app = app(&vault, "find");
    app.wait_for("Task 1").unwrap();
    app.press("label:Search this view").unwrap();
    app.type_text("label:Search this view", "Task 1").unwrap();
    let asked = |vault: &Vault| vault.queries.lock().last().unwrap().to_string().contains("Task 1");
    until(&mut app, "asked", |_| asked(&vault));
    app.press_key("escape").unwrap();
    until(&mut app, "asked for all", |_| !asked(&vault));
}

/// A browser can't unwind: there a memo that stops half way ends the app, where the Mac goes on.
#[test]
fn nothing_stops_half_way_while_views_come_and_go() {
    let more = [("k", "Board", "kanban"), ("g", "Shelf", "gallery"), ("l", "Lines", "list"), ("c", "Month", "calendar"), ("t", "Time", "timeline"), ("w", "Web", "graph")];
    let vault = with_views("going", 9, &[("viewRelations", list(&["description", "due"]))], &more);
    let mut app = app(&vault, "going");
    app.wait_for("Task 8").unwrap();
    app.set_viewport(size(px(1900.0), px(900.0))).unwrap();
    let names = ["First", "Board", "Shelf", "Lines", "Month", "Time", "Web"];
    for step in 1..names.len() {
        for at in 0..names.len() {
            let name = names[at * step % names.len()];
            app.right_click(&format!("role:tab[{name}]")).unwrap();
            app.press_key("escape").unwrap();
            app.press(&format!("role:tab[{}]", names[(at + 1) * step % names.len()])).unwrap();
            // Another device changes a record as the view goes.
            let id = format!("t{at}");
            vault.objects.lock().iter_mut().find(|o| o.id == id).unwrap().updated_at += 1;
            vault.tell.lock().as_ref().unwrap().unbounded_send(Ok(BackendEvent::Committed(id))).unwrap();
        }
    }
    assert_eq!(crate::live::tests::stopped(), 0, "memos unwound");
}

#[test]
fn a_menu_closed_half_way_leaves_the_views_working() {
    let vault = with_views("half", 1, &[], &[("b", "Board", "kanban"), ("c", "Shelf", "gallery")]);
    let mut app = app(&vault, "half");
    app.wait_for("Shelf").unwrap();
    app.right_click("role:tab[Shelf]").unwrap();
    app.press("text:Copy settings to…").unwrap();
    app.press_key("escape").unwrap();
    app.press("role:tab[Board]").unwrap();
    app.press("label:View settings").unwrap();
    app.press("text:Layout").unwrap();
    app.wait_for("Group by").unwrap();
}
