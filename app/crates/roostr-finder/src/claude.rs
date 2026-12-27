//! One turn of the Finder agent's model: Claude, with the agent's own Anthropic login.

use std::time::Duration;

use anyhow::{Result, anyhow, bail};
use roostr_core::http;
use roostr_core::types::{Fields, field_str};
use serde_json::{Value as Json, json};

use crate::pages::first_choice;

/// Where Claude answers. A browser can't call Anthropic itself (organizations may refuse CORS):
/// it posts to its own site, which passes the call on (Caddyfile).
pub const URL: &str = if cfg!(target_family = "wasm") {
    "/api/claude"
} else {
    "https://api.anthropic.com/v1/messages"
};

/// The model a Finder runs on when its agent names none.
const DEFAULT_MODEL: &str = "claude-opus-5-6";

/// The model an agent names in its Model property.
pub fn model_of(agent: &Fields) -> String {
    Some(first_choice(agent, "model"))
        .filter(|m| !m.is_empty())
        .unwrap_or_else(|| DEFAULT_MODEL.to_string())
}

/// Margin before expiry at which a plan token no longer counts as good (glonOdin anthropic-plan.ts).
const PLAN_GOOD_FOR_MS: i64 = 60_000;

/// What to call Claude with from an Anthropic credential's fields: the Claude plan while its
/// token is good, else the pasted API key, else None.
pub fn anthropic_key(fields: &Fields, now_ms: i64) -> Option<String> {
    let token = field_str(fields, "plan_token");
    let expires = fields
        .get("plan_expires")
        .and_then(|v| v.as_int())
        .unwrap_or(0);
    if !token.is_empty()
        && field_str(fields, "plan_error").is_empty()
        && expires > now_ms + PLAN_GOOD_FOR_MS
    {
        return Some(token.to_string());
    }
    let key = field_str(fields, "key_api_key").trim();
    (!key.is_empty()).then(|| key.to_string())
}

/// One tool call the model made.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolUse {
    pub id: String,
    pub name: String,
    pub input: Json,
}

/// One model turn: what it wrote and the tools it called.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Reply {
    pub text: String,
    pub tool_uses: Vec<ToolUse>,
    /// The turn as the API returned it, to send back with the tool results.
    pub content: Json,
}

/// Finder's tools.
fn tools() -> Json {
    json!([
        {
            "name": "find_pages",
            "description": "Search this space's pages (objects, queries, collections) by name. Returns up to 8: id, name, type.",
            "input_schema": { "type": "object", "properties": { "query": { "type": "string", "description": "words from the request" } }, "required": ["query"] }
        },
        {
            "name": "show_pages",
            "description": "Show pages as cards the person taps to choose (a '+ New page' card is added). Use this whenever you have candidate pages - never ask about a page in words. Ends your turn.",
            "input_schema": { "type": "object", "properties": { "prompt": { "type": "string", "description": "one short line above the cards" }, "page_ids": { "type": "array", "items": { "type": "string" } } }, "required": ["prompt", "page_ids"] }
        },
        {
            "name": "new_page",
            "description": "Make a new page in this space; only after the person tapped '+ New page'. Returns its id for hand_off.",
            "input_schema": { "type": "object", "properties": { "name": { "type": "string" } }, "required": ["name"] }
        },
        {
            "name": "open_page",
            "description": "Open a page for the person, and nothing else: no agent is asked. Use it when they want to find, see, open, read or check something. Ends your turn.",
            "input_schema": { "type": "object", "properties": { "page_id": { "type": "string" } }, "required": ["page_id"] }
        },
        {
            "name": "press",
            "description": "The person picked one of the buttons you last showed - by voice, or by naming it. Give its id (from 'Buttons you last showed'). A page card means that page; Do it confirms the hand-off; an agent button picks that agent.",
            "input_schema": { "type": "object", "properties": { "id": { "type": "string" } }, "required": ["id"] }
        },
        {
            "name": "hand_off",
            "description": "Give the request to an agent on a page - only when an agent has work to do there (add, write, change, send, sort out…); to find or see something use open_page. Leave agent_id out when no agent's Role / Good for clearly fits: the page's agent, else the space agent, takes it. sure=false shows the person [Do it] first. Ends your turn.",
            "input_schema": { "type": "object", "properties": {
                "page_id": { "type": "string" },
                "agent_id": { "type": "string" },
                "message": { "type": "string", "description": "the person's request, briefly, as theirs (\"Grant asks: …\")" },
                "sure": { "type": "boolean", "description": "the page and agent are clearly right" }
            }, "required": ["page_id", "message", "sure"] }
        }
    ])
}

/// A plan login must look like Claude Code (glonOdin harness llm.ts).
const CLAUDE_CODE_VERSION: &str = "2.1.358";
const CLAUDE_CODE_SYSTEM: &str = "You are Claude Code, Anthropic's official CLI for Claude.";
const CLAUDE_CODE_TOOL_PREFIX: &str = "proxy_";
const CLAUDE_CODE_BETAS: &str = "claude-code-20250219,oauth-2025-04-20";

/// One turn of a Claude model at `url`: `messages` in the Messages API's shape.
pub async fn call(
    url: &str,
    key: &str,
    model: &str,
    system: &str,
    messages: &[Json],
) -> Result<Reply> {
    if !model.starts_with("claude") {
        bail!("Finder in the app runs on Claude models; {model} isn't one");
    }
    let plan = key.starts_with("sk-ant-oat");
    let mut tools = tools();
    if plan {
        for tool in tools.as_array_mut().into_iter().flatten() {
            tool["name"] = json!(format!(
                "{CLAUDE_CODE_TOOL_PREFIX}{}",
                tool["name"].as_str().unwrap_or_default()
            ));
        }
    }
    let system = if plan {
        json!([{ "type": "text", "text": CLAUDE_CODE_SYSTEM }, { "type": "text", "text": system }])
    } else {
        json!(system)
    };
    let body = json!({
        "model": model,
        "max_tokens": 1024,
        "system": system,
        "messages": messages,
        "tools": tools,
    });
    let bearer = format!("Bearer {key}");
    let agent = if plan {
        format!("claude-cli/{CLAUDE_CODE_VERSION} (external, cli)")
    } else {
        "roostr".to_string()
    };
    let mut headers: Vec<(&str, &str)> = vec![
        ("content-type", "application/json"),
        ("anthropic-version", "2023-06-01"),
    ];
    if plan {
        headers.extend([
            ("authorization", bearer.as_str()),
            ("anthropic-beta", CLAUDE_CODE_BETAS),
            ("x-app", "cli"),
        ]);
    } else {
        headers.push(("x-api-key", key));
    }
    // A browser can't set User-Agent; the site it posts to does.
    headers.push(if cfg!(target_family = "wasm") {
        ("x-roostr-user-agent", agent.as_str())
    } else {
        ("user-agent", agent.as_str())
    });
    let res = http::post(
        url,
        &headers,
        &serde_json::to_vec(&body)?,
        Some(Duration::from_secs(60)),
        4 << 20,
    )
    .await?;
    let reply: Json = serde_json::from_slice(&res.body).unwrap_or(Json::Null);
    if !res.is_success() {
        let why = reply["error"]["message"]
            .as_str()
            .map(str::to_string)
            .unwrap_or_else(|| {
                String::from_utf8_lossy(&res.body)
                    .chars()
                    .take(300)
                    .collect()
            });
        return Err(anyhow!("anthropic {}: {why}", res.status));
    }
    Ok(parse_reply(reply, plan))
}

/// A Messages API answer as a [`Reply`]; `plan`: tool names carry the Claude Code prefix.
fn parse_reply(reply: Json, plan: bool) -> Reply {
    let mut out = Reply::default();
    let mut content = reply["content"].as_array().cloned().unwrap_or_default();
    for part in &mut content {
        match part["type"].as_str() {
            Some("text") => {
                if !out.text.is_empty() {
                    out.text.push('\n');
                }
                out.text.push_str(part["text"].as_str().unwrap_or_default());
            }
            Some("tool_use") => {
                let raw = part["name"].as_str().unwrap_or_default();
                let name = if plan {
                    raw.strip_prefix(CLAUDE_CODE_TOOL_PREFIX).unwrap_or(raw)
                } else {
                    raw
                }
                .to_string();
                out.tool_uses.push(ToolUse {
                    id: part["id"].as_str().unwrap_or_default().to_string(),
                    name,
                    input: part["input"].clone(),
                });
            }
            _ => {}
        }
    }
    out.content = Json::Array(content);
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use roostr_core::types::Value;

    #[test]
    fn the_plan_login_is_used_while_good_then_the_api_key() {
        let now = 1_000_000;
        let fields = |expires: i64, error: &str, key: &str| -> Fields {
            [
                ("plan_token".to_string(), Value::string("sk-ant-oat-1")),
                ("plan_expires".to_string(), Value::int(expires)),
                ("plan_error".to_string(), Value::string(error)),
                ("key_api_key".to_string(), Value::string(key)),
            ]
            .into()
        };
        assert_eq!(
            anthropic_key(&fields(now + 3_600_000, "", "sk-k"), now).as_deref(),
            Some("sk-ant-oat-1")
        );
        // Expiring within the minute, or refused: the API key.
        assert_eq!(
            anthropic_key(&fields(now + 30_000, "", "sk-k"), now).as_deref(),
            Some("sk-k")
        );
        assert_eq!(
            anthropic_key(&fields(now + 3_600_000, "revoked", "sk-k"), now).as_deref(),
            Some("sk-k")
        );
        assert_eq!(anthropic_key(&fields(0, "", " "), now), None);
    }

    #[test]
    fn a_plan_reply_drops_the_tool_prefix() {
        let reply = parse_reply(
            json!({ "content": [
                { "type": "text", "text": "Looking" },
                { "type": "tool_use", "id": "t1", "name": "proxy_find_pages", "input": { "query": "hunter" } }
            ] }),
            true,
        );
        assert_eq!(reply.text, "Looking");
        assert_eq!(reply.tool_uses[0].name, "find_pages");
        assert_eq!(reply.tool_uses[0].input["query"], "hunter");
    }
}
