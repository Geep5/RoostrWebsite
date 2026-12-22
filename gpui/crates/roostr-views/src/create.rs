//! A new record of a view: what its filters ask for, it has.

use roostr_core::types::field_str;
use roostr_core::{Object, State, Value, api};
use roostr_rt::Task;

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
    let sources = config::sources(&object.fields);
    let type_key = if kind == DataViewKind::Type {
        Some(field_str(&object.fields, "key"))
            .filter(|k| !k.is_empty())
            .unwrap_or("note")
            .to_string()
    } else {
        sources.first().cloned().unwrap_or_else(|| "note".into())
    };
    let view_type = config::view_type(&object.fields).to_string();
    let date_key = config::date_key(&object.fields).to_string();
    let seeds = roostr_core::view_seeds::seeds_from_view(&object.fields, &relations);
    let default_tpl = if kind == DataViewKind::Type {
        field_str(&object.fields, "default_template_id").to_string()
    } else {
        s.store
            .types
            .iter()
            .find(|t| t.key == type_key)
            .map(|t| t.default_template_id.clone())
            .unwrap_or_default()
    };
    s.rt.spawn(async move |cx| {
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
            None => default_tpl,
        };
        if !tpl.is_empty() {
            let _ = cx
                .update(|s| roostr_core::create::apply_template(&id, &tpl, s))
                .await;
        }
        Ok(Some(id))
    })
}
