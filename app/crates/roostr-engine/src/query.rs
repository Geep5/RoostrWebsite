//! `query`: the engine's resident object cache and the queries over it.
//!
//! The engine keeps queried objects resident, so a query carries only what
//! changed since the last one; which objects those are, and when the engine's
//! cache needs a cold reload ([`Engine::generation`]), is the host's to track.

use std::io;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::values::Packed;
use crate::{Engine, EngineError};

/// Upsert batches stay well under the 16 MiB request reservation.
const PUSH_BUDGET_BYTES: usize = 6 * 1024 * 1024;
/// One cache update, optionally followed by a query (`/api/query` body).
#[derive(Debug, Clone, Copy)]
pub struct QueryUpdate<'a> {
    /// Object states that changed (packed on the way in).
    pub upserts: &'a [Value],
    /// Ids that no longer exist.
    pub removed: &'a [String],
    /// Replace the whole cache (a cold load) instead of applying a delta.
    pub reset: bool,
    /// The query to run afterwards; `None` only updates the cache (what a
    /// mutation does before it plans over it).
    pub body: Option<&'a Value>,
    /// Unix ms the query's relative dates resolve against.
    pub now_ms: i64,
}

/// `/api/query` result: the total match count and the requested page. A
/// cache update without a query body answers neither (both default empty).
#[derive(Debug, Clone, PartialEq, Deserialize)]
pub struct QueryResult {
    #[serde(default)]
    pub total: i64,
    /// `{id, typeKey, name, fields, createdAt, updatedAt, deleted?, snippet?}` rows.
    #[serde(default)]
    pub records: Vec<Value>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct QueryRequest<'a> {
    upserts: Vec<Packed<'a>>,
    removed: &'a [String],
    reset: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    body: Option<&'a Value>,
    now_ms: i64,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ObjectsQuery<'a> {
    objects: Vec<Packed<'a>>,
    body: &'a Value,
    now_ms: i64,
}

/// Counts serialised bytes without keeping them.
struct Counter(usize);

impl io::Write for Counter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.0 += bytes.len();
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn packed_len(value: &Value) -> usize {
    let mut counter = Counter(0);
    // Writing to a counter cannot fail; a Value always serialises.
    let _ = serde_json::to_writer(&mut counter, &Packed::new(value));
    counter.0
}

impl Engine {
    /// Applies a cache update and runs the query, split into batches that
    /// each fit the request reservation: removals
    /// and the reset ride on the first batch only, the query on every one,
    /// and the last batch's result is returned. A refused batch leaves the
    /// earlier ones applied: the host must then reset.
    pub async fn query(&self, update: QueryUpdate<'_>) -> Result<QueryResult, EngineError> {
        let mut batches: Vec<&[Value]> = Vec::new();
        let mut start = 0;
        let mut size = 0;
        for (index, state) in update.upserts.iter().enumerate() {
            let bytes = packed_len(state);
            if index > start && size + bytes > PUSH_BUDGET_BYTES {
                batches.push(&update.upserts[start..index]);
                start = index;
                size = 0;
            }
            size += bytes;
        }
        batches.push(&update.upserts[start..]);
        let mut result = QueryResult {
            total: 0,
            records: Vec::new(),
        };
        for (index, batch) in batches.into_iter().enumerate() {
            let first = index == 0;
            let request = QueryRequest {
                upserts: batch.iter().map(Packed::new).collect(),
                removed: if first { update.removed } else { &[] },
                reset: first && update.reset,
                body: update.body,
                now_ms: update.now_ms,
            };
            result = self.call_as("query", &request).await?;
        }
        Ok(result)
    }

    /// Runs a query over exactly `objects`, without touching the cache.
    pub async fn query_objects(
        &self,
        objects: &[Value],
        body: &Value,
        now_ms: i64,
    ) -> Result<QueryResult, EngineError> {
        let request = ObjectsQuery {
            objects: objects.iter().map(Packed::new).collect(),
            body,
            now_ms,
        };
        self.call_as("query", &request).await
    }
}
