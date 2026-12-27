//! What the agents on this computer are doing right now, as its harness says
//! (`GET /agent/status`).

use serde::Deserialize;

/// The paired harness's live turn state for one agent (`/agent/status`).
#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct AgentPresence {
    pub id: String,
    pub name: String,
    pub icon: String,
    /// "idle" | "working" | "error"
    pub state: String,
    pub surface: String,
    pub detail: String,
    pub ts: i64,
}

impl AgentPresence {
    /// Whether its problem is the key it calls its model with, for a person to mend.
    pub fn about_its_key(&self) -> bool {
        let detail = self.detail.to_lowercase();
        ["auth", "key", "401", "credential"].iter().any(|k| detail.contains(k))
    }
}

/// Whether an agent's live state belongs in the chat of `object_id`.
pub fn presence_belongs(p: &AgentPresence, object_id: &str, guests: &[String]) -> bool {
    !object_id.is_empty() && (p.surface == object_id || p.id == object_id || guests.contains(&p.id))
}

#[derive(Deserialize, Default)]
#[serde(default)]
pub struct StatusBody {
    pub agents: Option<Vec<AgentPresence>>,
}

pub fn presence_failure(error: &anyhow::Error) -> String {
    if let Some(e) = error.downcast_ref::<roostr_core::harness::HarnessError>() {
        return format!("Agent status unavailable (HTTP {}).", e.status);
    }
    let message = error.to_string();
    if message.is_empty() {
        "The paired harness is unreachable.".into()
    } else {
        message
    }
}
