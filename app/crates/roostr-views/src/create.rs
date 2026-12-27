//! A new record of a view: what its filters ask for, it has.

use roostr_core::create::{default_template_of, default_type_key};
use roostr_core::types::field_str;
use roostr_core::{Fields, Object, State, Value, api};
use roostr_rt::Task;

use crate::bulk;
use crate::config;
use crate::query::{DataViewKind, scoped_relations};
use crate::view::Layout;

const DAY_MS: i64 = 86_400_000;
/// How long a record made in a timeline is, as in Anytype.
const TIMELINE_DAYS: i64 = 5;

/// Makes a record in the view `object` shows ([`crate::view::shown`]). `template`: `None` = the type's default, `Some(None)` =
/// blank, `Some(Some(id))` = that one. Resolves to its id; `None` for a type that opens by itself.
pub fn create_in_view(
    object: &Object,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    s: &mut State,
) -> Task<anyhow::Result<Option<String>>> {
    create_with(object, kind, name, template, Fields::new(), s)
}

/// [`create_in_view`], with `own` for where in the view it is made: a board's column, a day.
fn create_with(
    object: &Object,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    own: Fields,
    s: &mut State,
) -> Task<anyhow::Result<Option<String>>> {
    let relations = scoped_relations(s, object);
    let channel = field_str(&object.fields, "channel").to_string();
    // The view's own type, where nothing says what a record of it is.
    let view_type = || Some(field_str(&object.fields, "viewDefaultType").to_owned()).filter(|k| !k.is_empty());
    let type_key = match kind {
        DataViewKind::Type => Some(field_str(&object.fields, "key").to_owned()).filter(|k| !k.is_empty()),
        DataViewKind::Query => config::sources(&object.fields).into_iter().next().or_else(view_type),
        // Else what the space makes by default.
        DataViewKind::Collection => view_type(),
    };
    let default_type = (kind == DataViewKind::Collection && type_key.is_none()).then(|| default_type_key(&channel, s));
    let layout = Layout::of(config::view_type(&object.fields));
    let date_key = config::date_key(&object.fields).to_string();
    let end_key = field_str(&object.fields, "viewEndKey").to_owned();
    let view_template = Some(field_str(&object.fields, "viewDefaultTemplate").to_owned()).filter(|id| !id.is_empty());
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
        if matches!(layout, Layout::Calendar | Layout::Timeline) {
            // When a record was made and changed isn't a property to set.
            let settable = |key: &str| !matches!(key, "" | "createdDate" | "modifiedDate");
            let now = config::now_ms();
            if layout == Layout::Timeline && settable(&end_key) {
                fields.insert(end_key, Value::int(now + TIMELINE_DAYS * DAY_MS));
            }
            if settable(&date_key) {
                fields.insert(date_key, Value::int(now));
            }
        }
        fields.extend(own);
        let id = cx
            .update(|s| api::note::create(&name, Some(&type_key), Some(fields), s))
            .await?;
        let tpl = match template {
            Some(explicit) => explicit.unwrap_or_default(),
            None => view_template.or(own_template).unwrap_or_else(|| cx.read(|s| default_template_of(&s.store, &type_key, &channel))),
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
    add_with(object, kind, name, template, Fields::new(), s)
}

/// [`add_to_view`], with `own` for where in the view it is made: a board's column, a day.
pub fn add_with(
    object: &Object,
    kind: DataViewKind,
    name: String,
    template: Option<Option<String>>,
    own: Fields,
    s: &mut State,
) -> Task<anyhow::Result<Option<String>>> {
    let made = create_with(object, kind, name, template, own, s);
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
