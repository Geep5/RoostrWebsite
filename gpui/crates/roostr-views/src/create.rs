//! A new record of a view: what its filters ask for, it has.

use roostr_core::create::{default_template_of, default_type_key};
use roostr_core::types::field_str;
use roostr_core::{Object, State, Value, api};
use roostr_rt::Task;

use crate::bulk;
use crate::config;
use crate::query::{DataViewKind, scoped_relations};

/// Makes a record in the view `object`. `template`: `None` = the type's default, `Some(None)` =
/// blank, `Some(Some(id))` = that one. Resolves to its id; `None` for a type that opens by itself.
pub fn create_in_view(
    object: &Object,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    s: &mut State,
) -> Task<anyhow::Result<Option<String>>> {
    let relations = scoped_relations(s, object);
    let channel = field_str(&object.fields, "channel").to_string();
    let type_key = match kind {
        DataViewKind::Type => Some(field_str(&object.fields, "key").to_owned()).filter(|k| !k.is_empty()),
        DataViewKind::Query => config::sources(&object.fields).into_iter().next(),
        // What the space makes by default.
        DataViewKind::Collection => None,
    };
    let default_type = (kind == DataViewKind::Collection).then(|| default_type_key(&channel, s));
    let view_type = config::view_type(&object.fields).to_string();
    let date_key = config::date_key(&object.fields).to_string();
    let seeds = roostr_core::view_seeds::seeds_from_view(&object.fields, &relations);
    // A type's page is asked for its own default: the store's types may not have it yet.
    let own_template = (kind == DataViewKind::Type).then(|| field_str(&object.fields, "default_template_id").to_owned());
    s.rt.spawn(async move |cx| {
        let type_key = match (type_key, default_type) {
            (Some(key), _) => key,
            (None, Some(default)) => default.await,
            (None, None) => "note".to_owned(),
        };
        // An agent named in the entry row is a row like any other.
        if type_key == "agent" && !name.trim().is_empty() {
            cx.update(|s| roostr_core::create::new_agent(&channel, &name, seeds.clone(), s))
                .await?;
            return Ok(None);
        }
        // Infra types are never bare records.
        if matches!(type_key.as_str(), "machine" | "agent" | "file") {
            cx.update(|s| roostr_core::create::create_typed(&type_key, &channel, &name, s))
                .await?;
            return Ok(None);
        }
        let mut fields = seeds;
        if !channel.is_empty() {
            fields.insert("channel".into(), Value::string(&channel));
        }
        if view_type == "calendar" && !date_key.is_empty() {
            fields.insert(date_key.clone(), Value::int(config::now_ms()));
        }
        let id = cx
            .update(|s| api::note::create(&name, Some(&type_key), Some(fields), s))
            .await?;
        let tpl = match template {
            Some(explicit) => explicit.unwrap_or_default(),
            None => own_template.unwrap_or_else(|| cx.read(|s| default_template_of(&s.store, &type_key, &channel))),
        };
        if !tpl.is_empty() {
            let _ = cx
                .update(|s| roostr_core::create::apply_template(&id, &tpl, s))
                .await;
        }
        Ok(Some(id))
    })
}

/// [`create_in_view`], and puts what it made in the collection it was made in.
pub fn add_to_view(
    object: &Object,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    s: &mut State,
) -> Task<anyhow::Result<Option<String>>> {
    let made = create_in_view(object, kind, name, template, s);
    let view = object.id.clone();
    s.rt.spawn(async move |cx| {
        let made = made.await?;
        if kind == DataViewKind::Collection
            && let Some(id) = &made
        {
            cx.update(|s| bulk::add_to(view, vec![id.clone()], s)).await?;
        }
        Ok(made)
    })
}
