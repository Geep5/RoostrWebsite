//! The filters and the sorts of a view.

use roostr_views::config::{FilterRule, Operator, SortRule, filters_value, parse_filters, parse_sorts, sorts_value};

use super::*;

fn rule(key: &str, condition: &str, value: &[&str]) -> FilterRule {
    let value = value.iter().map(|v| (*v).to_owned()).collect();
    FilterRule { key: key.into(), condition: condition.into(), value, ..FilterRule::default() }
}

fn sort(key: &str) -> SortRule {
    SortRule { key: key.into(), desc: false, empty_start: false }
}

/// A collection of three tasks with these filters and sorts, the line of them with `chip` shown.
fn holding(filters: &[FilterRule], sorts: &[SortRule], chip: &str) -> (Arc<Vault>, Headless) {
    let mut objects = tasks(3);
    let fields = [("viewFilters", filters_value(filters)), ("viewSorts", sorts_value(sorts))];
    objects.push(collection(&["t0", "t1", "t2"], &fields));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Things").unwrap();
    // Whether the line shows is kept on this device, for every test here.
    if !chip.is_empty() && app.screen().count(chip).unwrap() == 0 {
        app.press(if filters.is_empty() { "label:Sorts" } else { "label:Filters" }).unwrap();
        app.wait_for(chip).unwrap();
    }
    (vault, app)
}

fn filters(vault: &Vault) -> Vec<FilterRule> {
    parse_filters(&vault.objects.lock()[3].fields)
}

fn sorts(vault: &Vault) -> Vec<SortRule> {
    parse_sorts(&vault.objects.lock()[3].fields)
}

#[test]
fn a_filter_waits_for_its_value_and_then_filters() {
    let (vault, mut app) = holding(&[], &[], "");
    app.wait_for("Task 2").unwrap();
    app.press("label:Filters").unwrap();
    app.type_text("label:Search", "Description\n").unwrap();
    // Its editor opens by itself, and until something is typed every record stays.
    app.wait_for("label:Filter value").unwrap();
    assert_eq!(filters(&vault), [rule("description", "like", &[])]);
    assert!(app.shows("Task 0") && app.shows("Task 2"));
    app.type_text("label:Filter value", "about 1").unwrap();
    app.wait_for_gone("text:Task 0", Duration::from_secs(5)).unwrap();
    assert!(app.shows("Task 1"));
    assert_eq!(filters(&vault), [rule("description", "like", &["about 1"])]);
    app.press_key("return").unwrap();
    app.wait_for_gone("label:Filter value", Duration::from_secs(5)).unwrap();
    app.wait_for("“about 1”").unwrap();

    // Asked otherwise it keeps what it compares with.
    app.press("text:“about 1”").unwrap();
    app.press("text:contains").unwrap();
    app.press("text:Is empty").unwrap();
    until(&mut app, "asked otherwise", |_| filters(&vault) == [rule("description", "empty", &[])]);
    app.press_key("escape").unwrap();
    app.press("text:Clear").unwrap();
    until(&mut app, "cleared", |_| filters(&vault).is_empty());
    app.wait_for("Task 0").unwrap();
}

#[test]
fn a_filter_offers_what_its_property_links() {
    let mut objects = tasks(2);
    objects.push(object("n", "note", "A note", &[]));
    objects.push(object("type-note", "type", "Note", &[("key", words("note"))]));
    objects.push(collection(&["t0"], &[]));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = app(&vault, "view");
    app.wait_for("Task 0").unwrap();
    app.press("label:Filters").unwrap();
    app.type_text("label:Search", "About\n").unwrap();
    app.wait_for("A note").unwrap();
    let seen = |app: &Headless, what: &str| app.screen().texts().iter().filter(|t| **t == what).count();
    assert_eq!(seen(&app, "Task 1"), 0, "a task can't be linked there");
    app.press("text:A note").unwrap();
    until(&mut app, "chosen", |_| parse_filters(&vault.objects.lock()[4].fields) == [rule("about", "in", &["n"])]);
}

/// Dates are compared with a day or with a range of days, and going from one to the other and
/// back loses nothing.
#[test]
fn a_date_is_filtered_by_a_day_or_by_a_range() {
    let exact = FilterRule { quick_option: "exactDate".into(), ..rule("due", "less", &["1760000000000"]) };
    let (vault, mut app) = holding(std::slice::from_ref(&exact), &[], "text:Due:");
    app.press("text:Due:").unwrap();
    app.press("text:Relative").unwrap();
    let ranged = |quick: &str, value: &[&str]| FilterRule { quick_option: quick.into(), ..rule("due", "less", value) };
    until(&mut app, "a range", |_| filters(&vault) == [ranged("today", &[])]);
    app.press("text:Number of days ago").unwrap();
    app.type_text("label:Filter value", "3").unwrap();
    until(&mut app, "days ago", |_| filters(&vault) == [ranged("numberOfDaysAgo", &["3"])]);
    app.wait_for("3 days ago").unwrap();
    app.press("text:Exact").unwrap();
    until(&mut app, "the day again", |_| filters(&vault) == [exact.clone()]);
}

#[test]
fn rules_are_grouped() {
    let (vault, mut app) = holding(&[], &[], "");
    app.wait_for("Task 2").unwrap();
    app.press("label:Filters").unwrap();
    app.press("text:Add advanced filter").unwrap();
    app.wait_for("Where").unwrap();
    app.type_text("label:Filter value", "Task 0").unwrap();
    app.wait_for_gone("label:Pick Task 2", Duration::from_secs(5)).unwrap();
    app.press("label:More for this rule").unwrap();
    app.press("text:Duplicate").unwrap();
    app.wait_for("And").unwrap();
    app.press("label:Clear value >> nth=1").unwrap();
    app.type_text("label:Filter value >> nth=1", "Task 2").unwrap();
    app.wait_for_gone("label:Pick Task 0", Duration::from_secs(5)).unwrap();
    app.press("text:And").unwrap();
    app.press("text:Or").unwrap();
    app.wait_for("label:Pick Task 2").unwrap();
    app.wait_for("label:Pick Task 0").unwrap();
    assert_eq!(app.screen().count("label:Pick Task 1").unwrap(), 0);

    app.press("label:More for this rule >> nth=1").unwrap();
    app.press("text:Turn into group").unwrap();
    let inner = FilterRule::group(Operator::And, vec![rule("name", "like", &["Task 2"])]);
    let first = rule("name", "like", &["Task 0"]);
    until(&mut app, "grouped", |_| filters(&vault) == [FilterRule::group(Operator::Or, vec![first.clone(), inner.clone()])]);
    // The last rule of a group takes the group with it.
    app.press("label:More for this rule >> nth=2").unwrap();
    app.press("text:Delete").unwrap();
    until(&mut app, "ungrouped", |_| filters(&vault) == [FilterRule::group(Operator::Or, vec![first.clone()])]);
    app.press("text:Delete filter").unwrap();
    until(&mut app, "none", |_| filters(&vault).is_empty());
}

#[test]
fn sorts_are_turned_and_put_in_order() {
    let (vault, mut app) = holding(&[], &[sort("description"), sort("due"), sort("name")], "text:3 sorts");
    app.press("text:3 sorts").unwrap();
    app.press("label:Ascending >> nth=0").unwrap();
    until(&mut app, "turned", |_| sorts(&vault)[0].desc);
    app.press("label:More for this sort >> nth=0").unwrap();
    app.press("text:On top").unwrap();
    until(&mut app, "empty ones first", |_| sorts(&vault)[0].empty_start);
    let keys = |vault: &Vault| sorts(vault).into_iter().map(|s| s.key).collect::<Vec<_>>();
    // By hand, and by the menu.
    let last = app.screen().count("text:Name").unwrap() - 1;
    app.drag(&format!("text:Name >> nth={last}"), Point::new(px(0.0), px(-110.0)), DragOptions::default()).unwrap();
    until(&mut app, "dragged", |_| keys(&vault) == ["name", "description", "due"]);
    app.press("label:More for this sort >> nth=1").unwrap();
    app.press("text:Move down").unwrap();
    until(&mut app, "moved", |_| keys(&vault) == ["name", "due", "description"]);
    app.press("label:Remove sort >> nth=0").unwrap();
    until(&mut app, "removed", |_| keys(&vault) == ["due", "description"]);
    app.press("text:Delete sort").unwrap();
    until(&mut app, "none", |_| sorts(&vault).is_empty());
}

/// On a phone the menus are sheets with room for a finger.
#[test]
fn filters_fit_a_phone() {
    let group = FilterRule::group(Operator::Or, vec![rule("name", "like", &["Task"]), FilterRule::fresh_group()]);
    let (_, mut app) = holding(&[group, rule("description", "like", &["about"])], &[sort("name")], "text:2 rules");
    app.set_viewport(size(px(390.0), px(800.0))).unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    let fits = |app: &Headless, what: &str| {
        let b = app.screen().layout(what).unwrap().unwrap().bounds;
        assert!(b.origin.x.0 >= 0.0 && b.origin.x.0 + b.size.width.0 <= 390.0, "{what}: {b:?}");
        b
    };
    for chip in ["text:Description:", "text:2 rules", "text:Clear"] {
        fits(&app, chip);
    }
    app.press("text:2 rules").unwrap();
    app.wait_for("Delete filter").unwrap();
    app.wait(Duration::from_millis(400)).unwrap();
    for part in ["label:Filter value >> nth=0", "label:Filter value >> nth=1", "text:Add rule >> nth=0", "text:Add rule >> nth=1", "label:More for this rule >> nth=2"] {
        fits(&app, part);
    }
    assert!(fits(&app, "label:More for this rule >> nth=0").size.height.0 >= 40.0);
}

/// Without a mouse: the arrows pick a property, and Return the condition.
#[test]
fn a_filter_is_made_with_the_keys() {
    let (vault, mut app) = holding(&[], &[], "");
    app.wait_for("Task 2").unwrap();
    app.press("label:Filters").unwrap();
    app.wait_for("Add advanced filter").unwrap();
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.press_key("down").unwrap();
    app.press_key("up").unwrap();
    app.press_key("return").unwrap();
    until(&mut app, "the second property", |_| filters(&vault).iter().map(|f| f.key.as_str()).collect::<Vec<_>>() == ["type"]);
    app.press_key("escape").unwrap();
    app.wait(Duration::from_millis(300)).unwrap();
    assert_eq!(app.screen().count("label:More for this filter").unwrap(), 0);
}

#[test]
fn a_filter_goes_with_a_right_click_and_not_from_a_locked_view() {
    let (vault, mut app) = holding(&[rule("description", "like", &["about"])], &[], "text:Description:");
    app.right_click("text:Description:").unwrap();
    app.press("text:Delete").unwrap();
    until(&mut app, "deleted", |_| filters(&vault).is_empty());

    let kept = [rule("description", "like", &["about 1"])];
    let mut objects = tasks(3);
    let locked = [("viewFilters", filters_value(&kept)), ("tool_builtin", Value::bool(true)), ("tool_runtime", words("shell"))];
    objects.push(collection(&["t0", "t1", "t2"], &locked));
    let vault = Arc::new(Vault::holding(objects));
    let mut app = super::app(&vault, "view");
    app.wait_for("Task 1").unwrap();
    if app.screen().count("text:Description:").unwrap() == 0 {
        app.press("label:Filters").unwrap();
    }
    app.wait_for("text:“about 1”").unwrap();
    assert!(app.press("text:“about 1”").is_err(), "it only says what is filtered");
    assert_eq!(app.screen().count("text:Clear").unwrap(), 0);
    assert_eq!(filters(&vault), kept);
}
