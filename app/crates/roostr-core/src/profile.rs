//! This identity's Nostr profile (name + avatar) through the local harness
//! (`GET`/`POST /profile`), or, in replica mode and over a computer reached by
//! relay ([`Kept`]), straight from the relays. The
//! last answer is kept in [`crate::State::profile`].

use anyhow::{Result, anyhow};
use std::sync::Arc;

use roostr_rt::{BoxFuture, MaybeSend, MaybeSync, Task};
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::State;
use crate::harness::HarnessError;

/// A Nostr kind-0 profile.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Profile {
    #[serde(default)]
    pub name: Option<String>,
    /// An avatar URL or `data:image/…` URL.
    #[serde(default)]
    pub picture: Option<String>,
}

/// Where the profile is read and written when the backend has no account of its own.
pub trait Source: MaybeSend + MaybeSync {
    /// The kind-0 profile (`{name, picture, …}`).
    fn profile(&self) -> BoxFuture<Result<Json>>;
    /// Merge-publish a `{key: value}` patch ("" clears); the published profile.
    fn save_profile(&self, patch: Json) -> BoxFuture<Result<Json>>;
}

/// The [`Source`] of an app that runs on the person's computer over the relay: that connection
/// carries the store alone, but the key is here. Put before the vault opens.
pub struct Kept(pub Arc<dyn Source>);

/// Whether [`fetch`] has anywhere to ask.
pub(crate) fn has_source(s: &State) -> bool {
    s.harness.is_some() || s.get::<Kept>().is_some() || crate::account::account(s).is_some()
}

/// The last profile the harness answered.
#[derive(Default)]
pub struct ProfileCache {
    profile: Option<Profile>,
}

impl ProfileCache {
    /// The display name, "" when unset.
    pub fn name(&self) -> &str {
        self.profile
            .as_ref()
            .and_then(|p| p.name.as_deref())
            .unwrap_or("")
    }

    /// The avatar URL/data URL, "" when unset.
    pub fn picture(&self) -> &str {
        self.profile
            .as_ref()
            .and_then(|p| p.picture.as_deref())
            .unwrap_or("")
    }
}

fn remember(path: &'static str, body: Option<Json>, s: &mut State) -> Task<Result<Profile>> {
    let harness = s.harness.clone();
    let account = crate::account::account(s);
    let kept = s.get::<Kept>().map(|kept| kept.0.clone());
    let request: Task<Result<Profile>> = s.rt.background(async move {
        if let Some(account) = account {
            let answer = match body {
                Some(patch) => account.save_profile(patch).await?,
                None => account.profile().await?,
            };
            return Ok(serde_json::from_value::<Profile>(answer)?);
        }
        if let Some(kept) = kept {
            let answer = match body {
                Some(patch) => kept.save_profile(patch).await?,
                None => kept.profile().await?,
            };
            return Ok(serde_json::from_value::<Profile>(answer)?);
        }
        let harness = harness.ok_or_else(|| anyhow!("This needs the Roostr on this computer, which this app isn't paired with."))?;
        let answer = match body {
            Some(body) => harness.post_json(path, &body).await,
            None => harness.get_json(path).await,
        };
        let answer = answer.map_err(|e| match e.downcast_ref::<HarnessError>() {
            Some(h) => anyhow!("Local profile unavailable ({})", h.status),
            None => e,
        })?;
        Ok(serde_json::from_value::<Profile>(answer)?)
    });
    s.rt.spawn(async move |cx| {
        let profile = request.await?;
        cx.update(|s| {
            s.profile.profile = Some(profile.clone());
        });
        Ok(profile)
    })
}

/// `GET /profile`; updates the cache.
pub fn fetch(s: &mut State) -> Task<Result<Profile>> {
    remember("/profile", None, s)
}

/// `POST /profile` with a patch (see [`patch`]); resolves to the merged profile and updates the cache.
pub fn save(patch: Json, s: &mut State) -> Task<Result<Profile>> {
    remember("/profile", Some(patch), s)
}

/// `{name}` / `{picture}` patches ("" clears).
pub fn patch(key: &str, value: &str) -> Json {
    json!({ key: value })
}
