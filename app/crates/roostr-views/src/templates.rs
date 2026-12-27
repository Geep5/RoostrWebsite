//! A type's templates: the objects its new ones can start as.

use std::collections::HashSet;

use anyhow::Result;
use roostr_core::create::apply_template;
use roostr_core::types::style;
use roostr_core::{Fields, Object, State, Value, api, field_str};
use roostr_rt::Task;
use serde_json::json;

use crate::config;
use crate::query::DataViewKind;

#[derive(Clone, Debug, PartialEq)]
pub struct Template {
    pub id: String,
    pub name: String,
}

/// A line of a template's small preview.
#[derive(Clone, Debug, PartialEq)]
pub enum Line {
    Divider,
    Head(String),
    Check(String),
    List(String),
    /// A block that isn't text, by its kind.
    Custom(String),
    Para(String),
}

/// The object of the type a view's New makes; `None` when it has none here, or the space says.
pub fn type_of(view: &Object, kind: DataViewKind, s: &State) -> Option<String> {
    let own = || Some(field_str(&view.fields, "viewDefaultType").to_owned()).filter(|key| !key.is_empty());
    let key = match kind {
        DataViewKind::Type => return Some(view.id.clone()),
        DataViewKind::Query => config::sources(&view.fields).into_iter().next().or_else(own)?,
        DataViewKind::Collection => own()?,
    };
    let space = field_str(&view.fields, "channel");
    let named = || s.store.types.iter().filter(|t| t.key == key);
    let own = named().find(|t| t.space == space).or_else(|| named().find(|t| t.space.is_empty()));
    own.map(|t| t.id.clone())
}

/// The templates of the type `type_id`.
pub fn of_type(type_id: &str, s: &mut State) -> Task<Result<Vec<Template>>> {
    let mine = json!({ "key": "target_type", "condition": "equal", "value": type_id });
    let asked = api::query(json!({ "type": "template", "filters": [mine], "limit": 50 }), s);
    s.rt.spawn(async move |_| {
        let named = |r: roostr_core::QueryRow| Template { name: field_str(&r.fields, "name").to_owned(), id: r.id };
        Ok(asked.await?.records.into_iter().map(named).collect())
    })
}

/// The first lines of a template's page, without its discussion.
pub fn preview(tpl: &Object) -> Vec<Line> {
    const LINES: usize = 7;
    let mut skip = HashSet::new();
    for b in &tpl.blocks {
        if b.content.custom.as_ref().is_some_and(|c| c.content_type == "discussion") {
            under(&b.id, tpl, &mut skip);
        }
    }
    let line = |b: &roostr_core::types::Block| {
        if let Some(c) = &b.content.custom {
            return Some(match c.content_type.as_str() {
                "divider" => Line::Divider,
                "" => Line::Custom("block".into()),
                kind => Line::Custom(kind.to_owned()),
            });
        }
        let t = b.content.text.as_ref()?;
        let text = t.text.clone();
        Some(match t.style {
            style::HEADER1 | style::HEADER2 | style::HEADER3 => Line::Head(text),
            style::CHECKBOX => Line::Check(text),
            style::BULLET | style::NUMBERED => Line::List(text),
            _ => Line::Para(text),
        })
    };
    tpl.blocks.iter().filter(|b| !skip.contains(&b.id)).filter_map(line).take(LINES).collect()
}

/// Puts `id` and every block under it in `found`.
fn under(id: &str, tpl: &Object, found: &mut HashSet<String>) {
    if found.insert(id.to_owned())
        && let Some(b) = tpl.block(id)
    {
        for child in &b.children_ids {
            under(child, tpl, found);
        }
    }
}

/// Makes an empty template of `of`; resolves to its id.
pub fn add(of: &Object, name: &str, s: &mut State) -> Task<Result<String>> {
    let mut fields = Fields::from([("target_type".to_owned(), Value::string(of.id.clone()))]);
    let space = of.field_str("channel");
    if !space.is_empty() {
        fields.insert("channel".into(), Value::string(space));
    }
    api::note::create(name, Some("template"), Some(fields), s)
}

/// Makes a copy of the template `t` of `of`; resolves to its id.
pub fn duplicate(of: &Object, t: &Template, s: &mut State) -> Task<Result<String>> {
    let name = if t.name.is_empty() { "Untitled" } else { &t.name };
    let made = add(of, &format!("{name} copy"), s);
    let from = t.id.clone();
    s.rt.spawn(async move |cx| {
        let id = made.await?;
        cx.update(|s| apply_template(&id, &from, s)).await?;
        Ok(id)
    })
}

/// Makes `id` what every new object of `of` starts as; the one that is already no longer.
pub fn set_default(of: &Object, id: &str, s: &mut State) -> Task<Result<()>> {
    let set = if of.field_str("default_template_id") == id {
        api::note::delete_field(&of.id, "default_template_id", s)
    } else {
        api::note::set_field(&of.id, "default_template_id", Value::string(id), s)
    };
    s.rt.spawn(async move |cx| {
        set.await?;
        // New reads the default from the store's types.
        cx.update(|s| s.store.refresh_all());
        Ok(())
    })
}

/// Moves the template `id` of `of` to the bin.
pub fn remove(of: &Object, id: &str, s: &mut State) -> Task<Result<()>> {
    let default = (of.field_str("default_template_id") == id)
        .then(|| api::note::delete_field(&of.id, "default_template_id", s));
    let id = id.to_owned();
    s.rt.spawn(async move |cx| {
        if let Some(default) = default {
            default.await?;
        }
        cx.update(|s| api::note::delete(&id, s)).await?;
        cx.update(|s| s.store.refresh_all());
        Ok(())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_preview_is_the_first_lines_without_the_talk_about_them() {
        let text = |id: &str, style: i32, text: &str| json!({ "id": id, "childrenIds": [],
            "content": { "text": { "text": text, "style": style } } });
        let custom = |id: &str, kind: &str, children: &[&str]| json!({ "id": id, "childrenIds": children,
            "content": { "custom": { "contentType": kind } } });
        let mut blocks = vec![
            custom("talk", "discussion", &["said"]),
            text("said", 0, "a comment"),
            text("h", style::HEADER1 as i32, "Title"),
            text("c", style::CHECKBOX as i32, "Todo"),
            custom("d", "divider", &[]),
        ];
        blocks.extend((0..9).map(|i| text(&format!("p{i}"), 0, "words")));
        let tpl: Object = serde_json::from_value(json!({ "id": "t", "typeKey": "template", "fields": {}, "blocks": blocks })).unwrap();
        let lines = preview(&tpl);
        assert_eq!(lines[..3], [Line::Head("Title".into()), Line::Check("Todo".into()), Line::Divider]);
        assert_eq!(lines.len(), 7);
    }
}
