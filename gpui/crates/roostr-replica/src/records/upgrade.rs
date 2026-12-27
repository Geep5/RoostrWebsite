//! The one-time upgrade of a device that ran the old protocol: every object
//! it still holds as a change DAG ([`LegacyStore`]) becomes a record.
//!
//! What was sent before is only a starting point to show until the relay's
//! records arrive: it is never published, and on a stream's first pack the
//! relay's record replaces it ([`Records::merge_pack`]). What no relay ever
//! took goes out as patches, each stamped with the time its edit was made,
//! so a field written since in a newer record wins. One exception: a base
//! folds an object's fields under one time, which is not when each was
//! written, so an edit made on it is stamped no earlier than the base.
//!
//! These patches wait in the journal under [`HELD`] keys until every stream
//! has caught up once; one for an object that vanished meanwhile is dropped
//! instead of sent (`SyncInner::publish_journal`).
//!
//! Records, patches and the [`Source`]'s mark are one write: a kill before it
//! starts over, one after it never converts again. The old rows go at the
//! first start that finds every held patch acknowledged.

use std::collections::{BTreeSet, HashMap, HashSet};

use anyhow::{Result, anyhow};
use roostr_engine::record::{
    EntryBody, Patch, Record, Stamp, Value, from_object_state, patch_canonical, patch_decode, record_apply_patch,
    record_canonical, record_merge,
};
use roostr_engine::{Change, Engine, StateInputs};
use roostr_nostr::Keys;
use roostr_replica_store::{JournalItem, LegacyBase, LegacyObject, LegacyStore, RecordBatch, StoreError};

use super::{META_VANISHED, Records, StreamKey, device_index, now_ms};

/// Journal key prefix of an old edit's patch; sorts after every other key.
const HELD: char = '~';
/// Record meta: the objects held only as the old protocol left them (JSON ids).
const OLD: &str = "upgrade-old";
/// A [`Source`]'s mark once converted, and once its rows are dropped too.
const CONVERTED: &str = "converted";
const DONE: &str = "done";
/// The mark when some object could not be converted: its rows are kept.
const KEPT: &str = "kept";

/// Where old data is found, by the record meta key that marks it upgraded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Source {
    /// This replica's own database.
    Replica,
    /// The database of the browser app before this one.
    #[cfg(target_family = "wasm")]
    Svelte,
}

impl Source {
    fn mark(self) -> String {
        match self {
            Source::Replica => "upgrade".into(),
            #[cfg(target_family = "wasm")]
            Source::Svelte => "upgrade-svelte".into(),
        }
    }
}

pub(super) fn is_held(key: &str) -> bool {
    key.starts_with(HELD)
}

/// An object as records say it: `synced` from what was sent before, `edits`
/// from what never was, in the order made.
struct Converted {
    synced: Option<Record>,
    edits: Vec<(Stamp, Patch)>,
}

impl Records {
    /// Whether `source` still has to be looked at ([`Records::upgrade`]).
    pub async fn upgrade_due(&self, source: Source) -> Result<bool> {
        let mark = self.store.record_meta(source.mark()).await?;
        Ok(!matches!(mark.as_deref(), Some(DONE | KEPT)))
    }

    /// Nothing old is at `source`.
    pub async fn upgrade_settled(&self, source: Source) -> Result<()> {
        self.mark(source, DONE).await
    }

    async fn mark(&self, source: Source, value: &str) -> Result<()> {
        let batch = RecordBatch {
            meta: vec![(source.mark(), Some(value.into()))],
            ..RecordBatch::default()
        };
        Ok(self.store.write_records(batch).await?)
    }

    /// Converts what `from` holds, or - converted before and everything
    /// unsent acknowledged - drops it. `spaces` are the keyring's streams;
    /// `progress(done, total)` counts objects.
    pub async fn upgrade(
        &self,
        source: Source,
        from: &dyn LegacyStore,
        engine: &Engine,
        keys: &Keys,
        spaces: &[StreamKey],
        progress: impl Fn(usize, usize),
    ) -> Result<()> {
        if self.store.record_meta(source.mark()).await?.is_some() {
            if !self.store.journal().await?.iter().any(|item| is_held(&item.key)) {
                from.drop_legacy().await?;
                self.mark(source, DONE).await?;
            }
            return Ok(());
        }
        let ids = from.legacy_objects().await?;
        if ids.is_empty() {
            return self.upgrade_settled(source).await;
        }
        let _one = self.lock.lock().await;
        // A device already on records: its vault is current, only what was
        // never sent is missing from it.
        let loaded = self.cursor(&StreamKey::personal(keys)?).await?.is_some();
        let mut loaded_spaces = HashSet::new();
        for space in spaces {
            if let Some(id) = &space.space_id
                && self.cursor(space).await?.is_some()
            {
                loaded_spaces.insert(id.as_str());
            }
        }
        let unsent = from.legacy_unsent().await?;
        let device = device_index(keys.pubkey());
        let mut batch = RecordBatch::default();
        let (mut old, mut failed, mut newest) = (self.old().await?, 0usize, 0u64);
        let total = ids.len();
        let mut rendered = now_ms();
        for (done, id) in ids.into_iter().enumerate() {
            if now_ms() - rendered > 50 {
                progress(done, total);
                roostr_nostr::sleep(std::time::Duration::ZERO).await;
                rendered = now_ms();
            }
            if self.store.record_meta(format!("{META_VANISHED}{id}")).await?.is_some() {
                continue;
            }
            // One malformed object never keeps the vault shut; its rows stay.
            let converted = match from.legacy_object(id.clone()).await {
                Ok(object) => convert(engine, object, &unsent, &keys.author_id(), device).await,
                Err(error @ (StoreError::Unavailable(_) | StoreError::Closed)) => return Err(error.into()),
                Err(error) => Err(error.into()),
            };
            let held = self.get(&id).await?;
            let from_relay = held.is_some();
            let built = converted.and_then(|Converted { synced, edits }| {
                if loaded && edits.is_empty() {
                    return Ok(None);
                }
                let start = match (held, synced) {
                    (Some(held), _) if loaded => held,
                    (Some(held), Some(synced)) => record_merge(&held, &synced).map_err(|e| anyhow!("{e}"))?,
                    (Some(record), None) | (None, Some(record)) => record,
                    (None, None) => Record { object_id: id.clone(), ..Record::default() },
                };
                // Its space's stream is here and does not have it: gone since.
                if !from_relay
                    && !edits.iter().any(|(_, patch)| creates(patch))
                    && space_of(&start).is_some_and(|space| loaded_spaces.contains(space))
                {
                    return Ok(None);
                }
                let record = edits
                    .iter()
                    .try_fold(start, |record, (_, patch)| record_apply_patch(&record, patch))
                    .map_err(|e| anyhow!("{e}"))?;
                Ok(Some((record, edits)))
            });
            let (record, edits) = match built {
                Ok(Some(built)) => built,
                Ok(None) => continue,
                Err(error) => {
                    log::error!("[records] upgrade of {id}: {error:#}");
                    failed += 1;
                    continue;
                }
            };
            for entry in entries(&record) {
                newest = newest.max(entry.stamp.time);
            }
            batch.put.push((id.clone(), record_canonical(&record)));
            batch.journal.extend(edits.into_iter().map(|(stamp, patch)| JournalItem {
                key: format!("{HELD}{:016x}-{id}", stamp.time),
                object_id: id.clone(),
                patch: patch_canonical(&patch),
            }));
            if !from_relay {
                old.insert(id);
            }
        }
        {
            let mut clock = self.hlc.lock();
            clock.last = clock.last.max(newest);
        }
        log::info!(
            "[records] upgraded {} of {total} object(s), {} edit(s) never sent, {failed} failed",
            batch.put.len(),
            batch.journal.len()
        );
        batch.meta = vec![
            self.clock_meta(),
            (OLD.into(), Some(serde_json::to_string(&old)?)),
            (source.mark(), Some(if failed > 0 { KEPT } else { CONVERTED }.into())),
        ];
        Ok(self.store.write_records(batch).await?)
    }

    /// The objects held only as the old protocol left them.
    async fn old(&self) -> Result<BTreeSet<String>> {
        Ok(match self.store.record_meta(OLD.into()).await? {
            Some(text) => serde_json::from_str(&text)?,
            None => BTreeSet::new(),
        })
    }

    /// The old copies a stream's first pack is about to replace, with what
    /// the journal holds for them; `None` when there are none.
    pub(super) async fn old_copies(&self) -> Result<Option<OldCopies>> {
        let ids = self.old().await?;
        if ids.is_empty() {
            return Ok(None);
        }
        let mut edits: HashMap<String, Vec<Patch>> = HashMap::new();
        for item in self.store.journal().await? {
            if ids.contains(&item.object_id)
                && let Some(patch) = patch_decode(&item.patch)
            {
                edits.entry(item.object_id).or_default().push(patch);
            }
        }
        Ok(Some(OldCopies { ids, edits }))
    }
}

/// See [`Records::old_copies`].
pub(super) struct OldCopies {
    ids: BTreeSet<String>,
    edits: HashMap<String, Vec<Patch>>,
}

impl OldCopies {
    /// The relay's `record` of an object held as an old copy, with this
    /// device's own edits on it; `None` when the held one is no old copy.
    pub(super) fn replace(&mut self, record: &Record) -> Result<Option<Record>> {
        if !self.ids.remove(&record.object_id) {
            return Ok(None);
        }
        self.edits
            .get(&record.object_id)
            .into_iter()
            .flatten()
            .try_fold(record.clone(), |record, patch| record_apply_patch(&record, patch))
            .map(Some)
            .map_err(|e| anyhow!("{e}"))
    }

    /// Whether `held`, which the pack of shared space `space` does not have,
    /// is gone from that space: an old copy this device did not create.
    pub(super) fn gone(&mut self, held: &Record, space: &str) -> bool {
        if space_of(held) != Some(space) || !self.ids.contains(&held.object_id) {
            return false;
        }
        if self.edits.get(&held.object_id).into_iter().flatten().any(creates) {
            return false;
        }
        self.ids.remove(&held.object_id)
    }

    pub(super) fn meta(&self) -> Result<(String, Option<String>)> {
        let left = (!self.ids.is_empty()).then(|| serde_json::to_string(&self.ids)).transpose()?;
        Ok((OLD.into(), left))
    }
}

fn entries(record: &Record) -> impl Iterator<Item = &roostr_engine::record::Entry> {
    record
        .kind
        .iter()
        .chain(&record.deleted)
        .chain(&record.fields)
        .chain(&record.blocks)
        .chain(&record.messages)
}

fn creates(patch: &Patch) -> bool {
    patch
        .entries
        .iter()
        .any(|entry| entry.key == "type" && matches!(entry.body, EntryBody::Value(_)))
}

/// The space an object is in: a channel is its own, else its `channel` field.
fn space_of(record: &Record) -> Option<&str> {
    let text = |entry: &roostr_engine::record::Entry| matches!(&entry.body, EntryBody::Value(Value::String(text)) if text == "channel");
    if record.kind.as_ref().is_some_and(text) {
        return Some(&record.object_id);
    }
    record.fields.iter().find(|entry| entry.key == "channel").and_then(|entry| match &entry.body {
        EntryBody::Value(Value::String(space)) if !entry.gone && !space.is_empty() => Some(space.as_str()),
        _ => None,
    })
}

async fn convert(
    engine: &Engine,
    object: LegacyObject,
    unsent: &HashSet<String>,
    author: &str,
    device: u32,
) -> Result<Converted> {
    let mut changes = object
        .changes
        .iter()
        .map(|change| serde_json::from_str::<Change>(&change.json))
        .collect::<Result<Vec<_>, _>>()?;
    let is_edit = |change: &Change| change.author == author && unsent.contains(&change.id);
    let current = object
        .bases
        .iter()
        .max_by_key(|base| (base.epoch, base.created_at, &base.hash));
    let (seed, synced, edits) = match current {
        Some(current) => {
            // The engine skips these anyway; a long history sent whole
            // outgrows its request memory in the browser.
            let covered = covered_by_chain(current, &object.bases);
            changes.retain(|change| is_edit(change) || !covered.contains(&change.id));
            let input = StateInputs {
                bases: object.bases.iter().map(|base| base.bytes.clone()).collect(),
                pending: changes.iter().filter(|c| is_edit(c)).map(|c| c.id.clone()).collect(),
                changes,
                ..StateInputs::default()
            };
            let classes = engine.classify(&input).await?;
            // Written on an older base: applied on top of the current one.
            let rebased = if classes.rebase.is_empty() {
                Vec::new()
            } else {
                engine.rebase(&input, None).await?.changes
            };
            let live: HashSet<String> = classes.live.into_iter().collect();
            let (mut edits, synced): (Vec<Change>, Vec<Change>) = input
                .changes
                .into_iter()
                .filter(|change| live.contains(&change.id))
                .partition(is_edit);
            edits.extend(rebased.into_iter().map(|rebased| rebased.change));
            (Some(current.bytes.clone()), synced, edits)
        }
        None => {
            let covered: HashSet<String> = object.checkpoint.iter().flat_map(|bytes| covered_ids(bytes)).collect();
            let (edits, synced) = changes.into_iter().partition(is_edit);
            let edits: Vec<Change> = edits;
            let edits = edits.into_iter().filter(|change| !covered.contains(&change.id)).collect();
            (object.checkpoint, synced, edits)
        }
    };
    let (synced, seed_ms) = replay(engine, &synced, seed.as_deref()).await?;
    let mut record = synced.clone();
    let mut clock = 0u64;
    let mut patches = Vec::with_capacity(edits.len());
    for change in edits {
        // Never ahead of now: a stamp far in the future is refused elsewhere.
        let ms = change.timestamp.max(seed_ms).clamp(0, now_ms() as i64) as u64;
        clock = (ms << 16).max(clock + 1);
        let stamp = Stamp { time: clock, device };
        let (patch, merged) = engine.record_patch(record.as_ref(), &change, stamp).await?;
        if !patch.entries.is_empty() {
            patches.push((stamp, patch));
            record = Some(merged);
        }
    }
    Ok(Converted {
        synced,
        edits: patches,
    })
}

/// The record `changes` on `seed` (a base or checkpoint) make, every entry
/// stamped by who wrote it last, and the seed's own time (unix ms).
async fn replay(engine: &Engine, changes: &[Change], seed: Option<&[u8]>) -> Result<(Option<Record>, i64)> {
    if changes.is_empty() && seed.is_none() {
        return Ok((None, 0));
    }
    let replayed = engine.record_writers(changes, seed).await?;
    if seed.is_some() && replayed.seed.is_none() {
        // The engine took `changes` for a history of their own (none names a
        // parent outside them) and left the seed out: add them one by one.
        let (mut record, seed_ms) = Box::pin(replay(engine, &[], seed)).await?;
        for change in changes {
            let stamp = Stamp {
                time: (change.timestamp.max(0) as u64) << 16,
                device: device_index(&change.author),
            };
            record = Some(engine.record_patch(record.as_ref(), change, stamp).await?.1);
        }
        return Ok((record, seed_ms));
    }
    let seed_ms = replayed.seed.as_ref().map_or(0, |seed| seed.time);
    let mut writers = replayed.writers;
    writers.seed = replayed.seed;
    let record = from_object_state(&replayed.state, &writers, |author| Some(device_index(author)))
        .map_err(|e| anyhow!("{e}"))?;
    Ok((Some(record), seed_ms))
}

/// The changes `current` and the held bases before it folded.
fn covered_by_chain(current: &LegacyBase, bases: &[LegacyBase]) -> HashSet<String> {
    let mut covered = HashSet::new();
    let mut link = Some(current);
    while let Some(base) = link {
        covered.extend(covered_ids(&base.bytes));
        link = bases
            .iter()
            .find(|previous| previous.hash == base.prev_base && previous.epoch == base.epoch - 1);
    }
    covered
}

/// `covered_ids` (field 3) of a Checkpoint protobuf, hex; stops at the first
/// malformed field.
fn covered_ids(bytes: &[u8]) -> Vec<String> {
    fn varint(bytes: &[u8], at: &mut usize) -> Option<u64> {
        let mut value = 0u64;
        for shift in (0..64).step_by(7) {
            let byte = *bytes.get(*at)?;
            *at += 1;
            value |= u64::from(byte & 0x7f) << shift;
            if byte & 0x80 == 0 {
                return Some(value);
            }
        }
        None
    }
    let (mut at, mut covered) = (0usize, Vec::new());
    let mut next = || -> Option<()> {
        let tag = varint(bytes, &mut at)?;
        let len = match tag & 7 {
            0 => varint(bytes, &mut at).map(|_| 0)?,
            1 => 8,
            2 => usize::try_from(varint(bytes, &mut at)?).ok()?,
            5 => 4,
            _ => return None,
        };
        let field = bytes.get(at..at.checked_add(len)?)?;
        if tag == (3 << 3 | 2) {
            covered.push(hex::encode(field));
        }
        at += len;
        Some(())
    };
    while next().is_some() {}
    covered
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn covered_ids_skip_other_fields_and_stop_at_a_cut() {
        // object_id (1), epoch (2, varint 300), two covered_ids (3), a fixed64 (9).
        let bytes = [
            0x0a, 2, b'o', b'1', 0x10, 0xac, 0x02, 0x1a, 1, 0xaa, 0x1a, 2, 0xbb, 0xcc, 0x49, 0, 0, 0, 0, 0, 0, 0, 0,
        ];
        assert_eq!(covered_ids(&bytes), ["aa", "bbcc"]);
        assert!(covered_ids(&[]).is_empty());
        assert!(covered_ids(&[0x1a, 5, 1]).is_empty());
    }
}
