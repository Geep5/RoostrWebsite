//! Asking for a view's rows: in its own order or one the reader chose, a page at a time
//! wherever the engine can order and filter them itself.

use std::cmp::Ordering;
use std::collections::HashMap;

use roostr_core::serving::{MachineRow, fetch_machines};
use roostr_core::{QueryRow, RelationDef, State, api, repeat_of};
use roostr_rt::Task;
use serde_json::{Value as Json, json};

use crate::config::{Col, Formula, SortRule};
use crate::input::ViewInput;
use crate::query::{body_serving_rules, engine_body, view_sorts_json};
use crate::rows::{ROW_FIELDS, ServingInfo, serving_match, serving_of, serving_rank};
use crate::total::{self, Total};

/// What a table asks for.
#[derive(Clone, Debug, PartialEq)]
pub struct Ask {
    query: Json,
    /// A collection in its own order.
    members: Option<Vec<String>>,
    /// Sorted by when it repeats next; `true` is the latest first.
    repeat: Option<bool>,
    /// Sorted by who serves it; `true` turns it round.
    serving: Option<bool>,
    serving_rules: Vec<(String, String)>,
    shows_serving: bool,
}

/// The rows an [`Ask`] got, of `total`, and who serves each where the view tells.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Loaded {
    pub rows: Vec<QueryRow>,
    pub total: usize,
    pub serving: HashMap<String, ServingInfo>,
    pub machines: Vec<MachineRow>,
}

impl Ask {
    /// `columns` are the properties shown, `chosen` the sort a reader picked over the view's
    /// (its property, and whether it is descending). `None` when the view has nothing to ask.
    pub fn new(input: &ViewInput, columns: &[String], chosen: Option<(&str, bool)>) -> Option<Self> {
        let body = input.body.as_ref()?;
        let first = chosen.or_else(|| input.sorts.first().map(|s| (s.key.as_str(), s.desc)));
        let by = |key: &str| first.filter(|(k, _)| *k == key).map(|(_, desc)| desc);
        let (repeat, serving) = (by("repeat"), by("serving"));
        let sorts = match chosen {
            // The engine can't order by these two: the rows are put in order here.
            _ if repeat.is_some() || serving.is_some() => view_sorts_json(&[], &input.orders),
            Some((key, desc)) => {
                view_sorts_json(&[SortRule { key: key.to_owned(), desc, empty_start: false }], &input.orders)
            }
            None => view_sorts_json(&input.sorts, &input.orders),
        };
        let mut fields: Vec<&str> = ROW_FIELDS.to_vec();
        for key in columns.iter().map(String::as_str).chain(repeat.map(|_| "repeat")) {
            if !fields.contains(&key) {
                fields.push(key);
            }
        }
        Some(Self {
            query: engine_body(body, json!({"sorts": sorts, "fields": fields})),
            members: input.members.clone().filter(|_| chosen.is_none()),
            repeat,
            serving,
            serving_rules: body_serving_rules(body),
            shows_serving: columns.iter().any(|c| c == "serving"),
        })
    }

    fn needs_serving(&self) -> bool {
        self.shows_serving || self.serving.is_some() || !self.serving_rules.is_empty()
    }

    /// Whether the engine can hand the rows over a page at a time.
    pub fn paged(&self) -> bool {
        self.members.is_none() && self.repeat.is_none() && !self.needs_serving()
    }

    /// The rows from `offset` on, `limit` of them; every row where the view isn't [`paged`](Self::paged).
    pub fn load(&self, offset: usize, limit: usize, s: &mut State) -> Task<anyhow::Result<Loaded>> {
        if self.paged() {
            let page = engine_body(&self.query, json!({"offset": offset, "limit": limit}));
            let asked = api::query(page, s);
            return s.rt.spawn(async move |_| {
                let got = asked.await?;
                Ok(Loaded { rows: got.records, total: got.total as usize, ..Loaded::default() })
            });
        }
        let ask = self.clone();
        let asked = api::query(self.query.clone(), s);
        let machines = self.needs_serving().then(|| fetch_machines(s));
        s.rt.spawn(async move |cx| {
            let mut rows = asked.await?.records;
            if let Some(members) = &ask.members {
                roostr_core::collection::sort_by_members(&mut rows, members);
            }
            if let Some(desc) = ask.repeat {
                rows.sort_by(|a, b| by_repeat(a, b, desc));
            }
            let mut out = Loaded::default();
            if let Some(machines) = machines {
                let ids: Vec<String> = rows.iter().map(|r| r.id.clone()).collect();
                if let Some((serving, machines)) = serving_of(&cx, machines, &ids).await {
                    (out.serving, out.machines) = (serving, machines);
                }
                let of = |r: &QueryRow| out.serving.get(&r.id);
                rows.retain(|r| ask.serving_rules.iter().all(|(c, v)| serving_match(c, v, of(r))));
                if let Some(desc) = ask.serving {
                    rows.sort_by(|a, b| {
                        let order = serving_rank(of(a)).cmp(&serving_rank(of(b)));
                        let order = if desc { order.reverse() } else { order };
                        order.then(b.updated_at.cmp(&a.updated_at))
                    });
                }
            }
            out.total = rows.len();
            out.rows = rows;
            Ok(out)
        })
    }

    /// What each of `columns` with a formula says of every record of the view, however many of
    /// them are loaded; by the column's property. The Name column can be among them.
    pub fn totals(
        &self,
        columns: &[&Col],
        relations: &[RelationDef],
        s: &mut State,
    ) -> Task<anyhow::Result<HashMap<String, Total>>> {
        let asked: Vec<(String, Formula)> = columns
            .iter()
            .filter(|c| c.formula != Formula::None)
            .map(|c| (c.key.clone(), c.formula))
            .collect();
        if asked.is_empty() {
            return Task::ready(Ok(HashMap::new()));
        }
        let relations: Vec<RelationDef> =
            relations.iter().filter(|r| asked.iter().any(|(key, _)| *key == r.key)).cloned().collect();
        // How many there are, the engine says without sending any.
        if self.serving_rules.is_empty() && asked.iter().all(|(_, f)| *f == Formula::Count) {
            let count = api::query(engine_body(&self.query, json!({"offset": 0, "limit": 0})), s);
            return s.rt.spawn(async move |_| {
                let total = Total::Number(count.await?.total as f64);
                Ok(asked.into_iter().map(|(key, _)| (key, total.clone())).collect())
            });
        }
        let rows = if self.serving_rules.is_empty() {
            let keys: Vec<&str> = asked.iter().map(|(key, _)| key.as_str()).collect();
            api::query_all(engine_body(&self.query, json!({"sorts": [], "fields": keys})), s)
        } else {
            let fields: Vec<&str> =
                ROW_FIELDS.iter().copied().chain(asked.iter().map(|(key, _)| key.as_str())).collect();
            // Who serves each is told here: every row comes, and only those that match stay.
            let query = engine_body(&self.query, json!({"sorts": [], "fields": fields}));
            let all = Self { query, members: None, repeat: None, serving: None, ..self.clone() }.load(0, 0, s);
            s.rt.spawn(async move |_| all.await.map(|l| l.rows))
        };
        s.rt.spawn(async move |_| {
            let rows = rows.await?;
            let total = |(key, formula): (String, Formula)| {
                let total = total::total(formula, &key, &relations, &rows);
                (key, total)
            };
            Ok(asked.into_iter().map(total).collect())
        })
    }
}

/// By the next run; an object that never repeats comes last either way.
fn by_repeat(a: &QueryRow, b: &QueryRow, desc: bool) -> Ordering {
    let next = |r: &QueryRow| repeat_of(&r.fields).map(|rule| rule.next);
    match (next(a), next(b)) {
        (Some(x), Some(y)) if desc => y.cmp(&x),
        (Some(x), Some(y)) => x.cmp(&y),
        (x, y) => y.is_some().cmp(&x.is_some()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn input() -> ViewInput {
        let sort = SortRule { key: "due".into(), desc: true, empty_start: false };
        ViewInput {
            body: Some(json!({"filters": [], "servingFilters": []})),
            sorts: vec![sort],
            orders: [("stage".to_owned(), vec!["Todo".to_owned(), "Done".to_owned()])].into(),
            ..ViewInput::default()
        }
    }

    #[test]
    fn a_chosen_sort_replaces_the_view_s() {
        let own = Ask::new(&input(), &["status".into()], None).unwrap();
        assert_eq!(own.query["sorts"][0]["key"], "due");
        assert!(own.query["fields"].as_array().unwrap().contains(&json!("status")));
        assert!(own.query.get("servingFilters").is_none());
        let chosen = Ask::new(&input(), &[], Some(("name", false))).unwrap();
        assert_eq!(chosen.query["sorts"], json!([{"key": "name", "type": "asc", "emptyPlacement": "end"}]));
        let stage = Ask::new(&input(), &[], Some(("stage", true))).unwrap();
        assert_eq!(stage.query["sorts"][0]["customOrder"], json!(["Todo", "Done"]), "a select goes by its options");
    }

    /// What the engine can't order or filter has to come whole.
    #[test]
    fn only_what_the_engine_orders_comes_in_pages() {
        let ask = |input: &ViewInput, columns: &[String], chosen| Ask::new(input, columns, chosen).unwrap();
        assert!(ask(&input(), &["status".into()], None).paged());
        assert!(!ask(&input(), &["serving".into()], None).paged());
        assert!(!ask(&input(), &[], Some(("repeat", false))).paged());
        let collection = ViewInput { sorts: Vec::new(), members: Some(vec!["a".into()]), ..input() };
        assert!(!ask(&collection, &[], None).paged());
        assert!(ask(&collection, &[], Some(("name", false))).paged());
    }
}
