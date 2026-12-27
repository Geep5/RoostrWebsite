//! The vault of the browser app before this one (Svelte, retired in autumn
//! 2026): IndexedDB `roostr` (`engine/store.ts`, `DB_VERSION` 5) on the same
//! origin and under the same `localStorage` `roostr-key`. A browser not
//! opened since may hold edits in it that never reached a relay, so it is an
//! upgrade source ([`LegacyStore`]) like this app's own old tables. It has
//! the same rows: changes, checkpoints, bases, and `pending:` / `published:`
//! meta.
//!
//! store.ts kept no owner: logging out or importing a key deleted the
//! database. To keep that true after this app changes the key, an upgraded
//! vault is stamped (meta [`STAMP`]) and never read again, by any key; and a
//! vault is only read when it looks like this key's: some change is by its
//! author id, and every signed personal event it still owed is by its pubkey.
//!
//! The database itself stays: it is the user's data. Checking for it never
//! creates it: `indexedDB.databases()` where available, else an open that
//! aborts its upgrade (which discards a database that did not exist).

use std::cell::Cell;

use roostr_engine::{Change, Engine};
use wasm_bindgen_futures::JsFuture;

use super::*;

/// The Svelte site's database (store.ts `DB_NAME`).
pub const SVELTE_DB: &str = "roostr";
/// Meta row written into the Svelte database: `{owner, importedAt}`.
pub const STAMP: &str = "gpui-import";

/// The old app's vault, read whole.
pub struct SvelteVault {
    db: IdbDatabase,
    _on_version_change: Handler,
    owner: String,
    objects: BTreeMap<String, LegacyObject>,
    unsent: HashSet<String>,
}

impl Drop for SvelteVault {
    fn drop(&mut self) {
        self.db.set_onversionchange(None);
        self.db.close();
    }
}

impl SvelteVault {
    /// The vault in database `name` if there is one to upgrade for the
    /// identity `pubkey` (author id `author_id`): `None` when there is no
    /// database, or it is empty, upgraded already or another key's.
    pub async fn open(
        name: &str,
        engine: &Engine,
        pubkey: &str,
        author_id: &str,
    ) -> Result<Option<Self>, StoreError> {
        let Some((db, on_version_change)) = connect(name).await? else {
            return Ok(None);
        };
        let mut vault = Self {
            db,
            _on_version_change: on_version_change,
            owner: pubkey.to_owned(),
            objects: BTreeMap::new(),
            unsent: HashSet::new(),
        };
        let (keys, values) = vault.rows(META).await?;
        let mut signed_here = true;
        let mut names = Vec::with_capacity(keys.len());
        for (key, value) in keys.iter().zip(&values) {
            let Some(key) = key.as_string() else { continue };
            if key == STAMP {
                let owner = opt_text(value, "owner").unwrap_or_default();
                if !field(value, "importedAt").is_undefined() || owner != pubkey {
                    return Ok(None);
                }
            }
            if key.starts_with("pending:") && opt_text(value, "spaceId").is_none() {
                signed_here &= array(field(value, "events"))
                    .iter()
                    .all(|event| opt_text(event, "pubkey").as_deref() == Some(pubkey));
            }
            names.push(key);
        }
        vault.unsent = legacy::unsent(names.iter().map(String::as_str));
        let written_here = vault.read_changes(engine, author_id).await?;
        if !signed_here || !written_here {
            if !vault.objects.is_empty() {
                log::warn!("[store] IndexedDB `{name}` is another identity's vault; left alone");
            }
            return Ok(None);
        }
        for row in vault.rows(CHECKPOINTS).await?.1 {
            if let (Ok(id), Ok(checkpoint)) = (text(&row, "objectId"), bytes(&row, "bytes")) {
                vault.objects.entry(id).or_default().checkpoint = Some(checkpoint);
            }
        }
        for row in vault.rows(BASES).await?.1 {
            if let (Ok(id), Ok(base)) = (text(&row, "objectId"), legacy_base(&row)) {
                vault.objects.entry(id).or_default().bases.push(base);
            }
        }
        Ok(Some(vault))
    }

    /// Reads the changes; whether any is by `author_id`.
    async fn read_changes(&mut self, engine: &Engine, author_id: &str) -> Result<bool, StoreError> {
        let (ids, values) = self.rows(CHANGES).await?;
        let mut changes = Vec::with_capacity(values.len());
        let mut written_here = false;
        for (key, row) in ids.iter().zip(&values) {
            let (Some(id), Ok(object_id)) = (key.as_string(), text(row, "objectId")) else {
                continue;
            };
            let value = field(row, "json");
            let mut json = json_text(&value).unwrap_or_default();
            let change = match serde_json::from_str::<Change>(&json) {
                Ok(change) => change,
                Err(_) => {
                    let Ok(bytes) = bytes(row, "bytes") else { continue };
                    let Ok(mut change) = engine.decode_change(&bytes).await else { continue };
                    change.b = opt_text(&value, "b");
                    json = serde_json::to_string(&change).map_err(|e| StoreError::Corrupt(e.to_string()))?;
                    change
                }
            };
            written_here |= change.author == author_id;
            // A folded-away orphan: its rebased copy is here too.
            if !field(row, "rebased").is_truthy() {
                changes.push((change.timestamp, object_id, LegacyChange { id, json }));
            }
        }
        // store.ts kept no order of insertion.
        changes.sort_by(|a, b| (a.0, &a.2.id).cmp(&(b.0, &b.2.id)));
        for (_, object_id, change) in changes {
            self.objects.entry(object_id).or_default().changes.push(change);
        }
        Ok(written_here)
    }

    /// Every key and value of object store `name` (none when it is missing:
    /// a database from before store.ts version 5), read in chunks.
    async fn rows(&self, name: &'static str) -> Result<(Vec<JsValue>, Vec<JsValue>), StoreError> {
        let db = self.db.clone();
        guarded("read", async move {
            let (mut keys, mut values) = (Vec::new(), Vec::new());
            if !db.object_store_names().contains(name) {
                return Ok((keys, values));
            }
            let tx = db.transaction_with_str(name).map_err(js_error)?;
            each_row(Rows::Store(&os(&tx, name)?), |key, value| {
                keys.push(key);
                values.push(value);
                Ok(())
            })
            .await?;
            Ok((keys, values))
        })
        .await
    }
}

impl LegacyStore for SvelteVault {
    fn legacy_objects(&self) -> StoreFuture<'_, Vec<String>> {
        Box::pin(async { Ok(self.objects.keys().cloned().collect()) })
    }

    fn legacy_object(&self, object_id: String) -> StoreFuture<'_, LegacyObject> {
        Box::pin(async move { Ok(self.objects.get(&object_id).cloned().unwrap_or_default()) })
    }

    fn legacy_unsent(&self) -> StoreFuture<'_, HashSet<String>> {
        Box::pin(async { Ok(self.unsent.clone()) })
    }

    /// Stamped, not deleted.
    fn drop_legacy(&self) -> StoreFuture<'_, ()> {
        let db = self.db.clone();
        let value = object(&[
            ("owner", self.owner.as_str().into()),
            ("importedAt", js_sys::Date::now().into()),
        ]);
        guarded("write", async move {
            let tx = db
                .transaction_with_str_and_mode(META, IdbTransactionMode::Readwrite)
                .map_err(js_error)?;
            os(&tx, META)?
                .put_with_key(&value, &STAMP.into())
                .map_err(js_error)?;
            done(&tx).await
        })
    }
}

/// A connection to database `name` when it exists; never creates it.
async fn connect(name: &str) -> Result<Option<(IdbDatabase, Handler)>, StoreError> {
    let name = name.to_owned();
    guarded("open", async move {
        if !listed(&name).await {
            return Ok(None);
        }
        let request = factory()?.open(&name).map_err(unavailable)?;
        let created = Rc::new(Cell::new(false));
        let upgrade = {
            let (request, created) = (request.clone(), created.clone());
            Handler::new(move |_: Event| {
                // Opened without a version, an upgrade means the database
                // did not exist: aborting it discards the empty one.
                created.set(true);
                if let Some(tx) = request.transaction() {
                    let _ = tx.abort();
                }
            })
        };
        request.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
        let opened = Request::new(request.clone().unchecked_into()).next().await;
        request.set_onupgradeneeded(None);
        if created.get() {
            return Ok(None);
        }
        let db: IdbDatabase = opened
            .map_err(|e| StoreError::Unavailable(e.to_string()))?
            .unchecked_into();
        // Never hold up another connection's upgrade or delete.
        let on_version_change = {
            let db = db.clone();
            Handler::new(move |_: Event| db.close())
        };
        db.set_onversionchange(Some(on_version_change.as_ref().unchecked_ref()));
        Ok(Some((db, on_version_change)))
    })
    .await
}

/// Whether `indexedDB.databases()` lists `name`; true when it cannot tell
/// (no such method, or it failed): the open then aborts any creation.
async fn listed(name: &str) -> bool {
    let Ok(factory) = factory() else {
        return true;
    };
    let Some(databases) = Reflect::get(&factory, &"databases".into())
        .ok()
        .and_then(|f| f.dyn_into::<js_sys::Function>().ok())
    else {
        return true;
    };
    let Some(promise) = databases
        .call0(&factory)
        .ok()
        .and_then(|p| p.dyn_into::<js_sys::Promise>().ok())
    else {
        return true;
    };
    match JsFuture::from(promise).await {
        Ok(list) => array(list)
            .iter()
            .any(|db| opt_text(db, "name").as_deref() == Some(name)),
        Err(_) => true,
    }
}

fn json_text(value: &JsValue) -> Option<String> {
    if value.is_undefined() {
        return None;
    }
    js_sys::JSON::stringify(value).ok().map(String::from)
}
