//! Software on a computer (a capability): its status in words, and the requests that change it.
//! The serving computer's harness runs them once a person approves.

use std::time::Duration;

use anyhow::{Result, anyhow};
use roostr_core::create::this_machine_id;
use roostr_core::harness::HarnessError;
use roostr_core::types::{AgentEndpoint, AgentMessage, field_str};
use roostr_core::{State, api};
use roostr_rt::Task;
use serde::Deserialize;
use serde_json::{Value as Json, json};

use crate::credentials::Badge;

/// Request statuses still waiting on a human or running.
pub const OPEN_REQUEST: [&str; 3] = ["pending", "awaiting_approval", "processing"];
pub const REQUEST_POLL: Duration = Duration::from_millis(2_000);

/// A capability's status in words.
pub fn capability_status_text(status: &str) -> String {
    match if status.is_empty() { "missing" } else { status } {
        "active" => "Active".into(),
        "needs_auth" => "Needs sign-in".into(),
        "needs_approval" => "Awaiting approval".into(),
        "processing" => "Working…".into(),
        "disabled" => "Switched off".into(),
        "broken" => "Broken".into(),
        "missing" => "Not installed".into(),
        other => other.replace('_', " "),
    }
}

/// The status row's badge: glyph and palette color name.
pub fn capability_status_badge(status: &str) -> (Badge, &'static str) {
    match if status.is_empty() { "missing" } else { status } {
        "active" => (Badge::Good, "lime"),
        "needs_auth" | "needs_approval" | "processing" => (Badge::Waiting, "orange"),
        "broken" => (Badge::Bad, "red"),
        _ => (Badge::Off, ""),
    }
}

#[derive(Clone, Debug, Default, PartialEq, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct CapabilityRequest {
    pub object_id: String,
    pub message_id: String,
    pub operation: String,
    pub status: String,
    pub error: String,
    pub can_approve: bool,
}

pub fn list_requests(s: &State) -> Task<Result<Vec<CapabilityRequest>>> {
    let Some(h) = s.harness.clone() else {
        return Task::ready(Err(anyhow!("no harness")));
    };
    s.rt.background(async move {
        let answer = h.get_json("/capability-requests").await.map_err(|e| {
            match e.downcast_ref::<HarnessError>() {
                Some(he) => anyhow!("Cannot load approvals (HTTP {}).", he.status),
                None => e,
            }
        })?;
        Ok(serde_json::from_value(
            answer
                .get("requests")
                .cloned()
                .unwrap_or(Json::Array(vec![])),
        )?)
    })
}

/// Stage one operation into the capability's mailbox, sent by this machine's own machine object.
pub fn stage_request(
    capability_id: String,
    key: String,
    operation: String,
    s: &mut State,
) -> Task<Result<()>> {
    let here = this_machine_id(s);
    let machines = api::query_all(json!({ "type": "machine" }), s);
    let open = list_requests(s);
    s.rt.spawn(async move |cx| {
        let id = here.await;
        if id.is_empty() {
            return Err(anyhow!(
                "Cannot identify this computer. Is the harness running?"
            ));
        }
        let Some(source) = machines
            .await?
            .into_iter()
            .find(|r| field_str(&r.fields, "machine_id") == id)
        else {
            return Err(anyhow!("This computer has not published its object yet."));
        };
        let open = open.await.unwrap_or_default();
        if open.iter().any(|r| {
            r.object_id == capability_id
                && r.operation == operation
                && OPEN_REQUEST.contains(&r.status.as_str())
        }) {
            return Err(anyhow!("This request is already waiting for approval."));
        }
        let message = AgentMessage {
            id: uuid::Uuid::new_v4().to_string(),
            exchange_id: uuid::Uuid::new_v4().to_string(),
            sender: AgentEndpoint {
                object_id: source.id.clone(),
                agent_id: String::new(),
            },
            recipients: vec![AgentEndpoint {
                object_id: capability_id.clone(),
                agent_id: String::new(),
            }],
            text: format!("Request {operation} for {key}."),
            reply_to: String::new(),
            sent_at: chrono::Utc::now().timestamp_millis(),
            title: "Capability request".into(),
            request_reply: true,
            historical: false,
            operation: operation.clone(),
            author: String::new(),
            ..Default::default()
        };
        cx.update(|s| api::mailbox::send(&message, s)).await?;
        Ok(())
    })
}

/// Approve or reject a waiting request; approval executes on this machine's harness.
pub fn resolve_request(request: &CapabilityRequest, action: &str, s: &State) -> Task<Result<()>> {
    let Some(h) = s.harness.clone() else {
        return Task::ready(Err(anyhow!("no harness")));
    };
    let path = format!("/capability-requests/{action}");
    let body = json!({ "objectId": request.object_id, "messageId": request.message_id });
    s.rt.background(async move {
        let answer = h.post_json(&path, &body).await?;
        if let Some(e) = answer.get("error").and_then(Json::as_str) {
            return Err(anyhow!(e.to_string()));
        }
        Ok(())
    })
}

/// What can be asked for in a status: the operation and its button.
pub fn actions(status: &str) -> &'static [(&'static str, &'static str)] {
    match status {
        "active" => &[
            ("skill.check", "Check"),
            ("skill.disable", "Switch off"),
            ("skill.uninstall", "Uninstall"),
        ],
        "disabled" => &[
            ("skill.enable", "Switch on"),
            ("skill.uninstall", "Uninstall"),
        ],
        "missing" | "broken" | "" => &[("skill.install", "Install")],
        _ => &[],
    }
}
