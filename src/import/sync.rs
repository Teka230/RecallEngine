use serde_json::{Map, Value};
use time::format_description::well_known::Rfc3339;
use time::OffsetDateTime;

use crate::domain::digest::{message_digest, sha256_hex};

pub const SYNC_SCHEMA: &str = "recallengine-sync/v1";
pub const MAX_BATCH_BYTES: usize = 2_000_000;

const FORBIDDEN_FIELDS: &[&str] = &[
    "access_token",
    "api_key",
    "auth_token",
    "authorization",
    "cookie",
    "cookies",
    "password",
    "refresh_token",
    "secret",
    "session",
    "set-cookie",
    "token",
];

#[derive(Debug)]
pub struct SyncParseError {
    pub code: &'static str,
    pub message: String,
}

#[derive(Debug, Clone)]
pub struct SyncBatch {
    pub batch_id: String,
    pub corpus_id: String,
    pub account_fingerprint: String,
    pub source: String,
    pub captured_at: String,
    pub scope: String,
    pub coverage: String,
    pub status: String,
    pub requested_ids: Vec<String>,
    pub failed_ids: Vec<String>,
    pub conversations: Vec<SyncConversation>,
}

#[derive(Debug, Clone)]
pub struct SyncConversation {
    pub provider_id: String,
    pub observed_at: String,
    pub observed_epoch: f64,
    pub completeness: String,
    pub current_node_id: Option<String>,
    pub project: ProjectObservation,
    pub nodes: Vec<SyncNode>,
    pub raw_json: String,
}

#[derive(Debug, Clone)]
pub struct ProjectObservation {
    pub observed: bool,
    pub provider_project_id: Option<String>,
}

#[derive(Debug, Clone)]
pub struct SyncNode {
    pub provider_id: String,
    pub parent_id: Option<String>,
    pub message: Option<SyncMessage>,
    pub raw_json: String,
}

#[derive(Debug, Clone)]
pub struct SyncMessage {
    pub provider_id: String,
    pub role: String,
    pub create_time: Option<f64>,
    pub digest: String,
    pub content: Value,
    pub raw_json: String,
    pub quarantine: Option<&'static str>,
}

pub fn payload_sha256(bytes: &[u8]) -> String {
    sha256_hex(bytes)
}

pub fn parse_sync_batch(bytes: &[u8]) -> Result<SyncBatch, SyncParseError> {
    if bytes.len() > MAX_BATCH_BYTES {
        return Err(fail(
            "payload_too_large",
            format!("batch exceeds {MAX_BATCH_BYTES} bytes"),
        ));
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|error| fail("invalid_json", error.to_string()))?;
    if contains_forbidden(&value) {
        return Err(fail(
            "forbidden_field",
            "batch contains an authentication field",
        ));
    }
    let object = value
        .as_object()
        .ok_or_else(|| fail("invalid_batch", "batch must be an object"))?;
    let schema = required_str(object, "schema")?;
    if schema != SYNC_SCHEMA {
        return Err(fail(
            "invalid_batch",
            format!("unsupported schema {schema}"),
        ));
    }
    let source = required_str(object, "source")?;
    if source != "chatgpt_web_capture" {
        return Err(fail("invalid_batch", "unsupported source"));
    }
    let captured_at = required_str(object, "captured_at")?;
    if parse_rfc3339(captured_at).is_none() {
        return Err(fail("ambiguous_date", "captured_at is not RFC3339"));
    }
    let scope = required_str(object, "scope")?;
    if !matches!(scope, "current_chat" | "updated_window" | "explicit_ids") {
        return Err(fail("invalid_batch", "unsupported scope"));
    }
    let coverage = required_str(object, "coverage")?;
    if !matches!(coverage, "partial" | "full") {
        return Err(fail("invalid_batch", "unsupported coverage"));
    }
    let status = required_str(object, "status")?;
    if !matches!(status, "complete" | "partial") {
        return Err(fail("invalid_batch", "unsupported status"));
    }
    let conversations = object
        .get("conversations")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("invalid_batch", "conversations must be an array"))?;
    let mut parsed = Vec::with_capacity(conversations.len());
    for conversation in conversations {
        parsed.push(parse_conversation(conversation)?);
    }
    Ok(SyncBatch {
        batch_id: required_id(object, "batch_id")?,
        corpus_id: required_id(object, "corpus_id")?,
        account_fingerprint: required_id(object, "account_fingerprint")?,
        source: source.to_string(),
        captured_at: captured_at.to_string(),
        scope: scope.to_string(),
        coverage: coverage.to_string(),
        status: status.to_string(),
        requested_ids: string_list(object, "requested_ids")?,
        failed_ids: string_list(object, "failed_ids")?,
        conversations: parsed,
    })
}

fn parse_conversation(value: &Value) -> Result<SyncConversation, SyncParseError> {
    let object = value
        .as_object()
        .ok_or_else(|| fail("invalid_batch", "conversation must be an object"))?;
    if let Some(updated) = object
        .get("provider_updated_at")
        .filter(|value| !value.is_null())
    {
        let text = updated
            .as_str()
            .ok_or_else(|| fail("ambiguous_date", "provider_updated_at is not a date"))?;
        if parse_rfc3339(text).is_none() {
            return Err(fail("ambiguous_date", "provider_updated_at is not RFC3339"));
        }
    }
    let observed_at = required_str(object, "observed_at")?;
    let observed_epoch = parse_rfc3339(observed_at)
        .ok_or_else(|| fail("ambiguous_date", "observed_at is not RFC3339"))?;
    let completeness = required_str(object, "completeness")?;
    if !matches!(
        completeness,
        "full_observed_graph" | "partial_graph" | "unknown"
    ) {
        return Err(fail("invalid_batch", "unsupported completeness"));
    }
    let current_node_id = match object.get("current_provider_node_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if safe_id(value) => Some(value.clone()),
        Some(_) => return Err(fail("invalid_batch", "current node id is invalid")),
    };
    let nodes = object
        .get("nodes")
        .and_then(Value::as_array)
        .ok_or_else(|| fail("invalid_batch", "nodes must be an array"))?;
    let mut parsed_nodes = Vec::with_capacity(nodes.len());
    for node in nodes {
        parsed_nodes.push(parse_node(node)?);
    }
    Ok(SyncConversation {
        provider_id: required_id(object, "provider_id")?,
        observed_at: observed_at.to_string(),
        observed_epoch,
        completeness: completeness.to_string(),
        current_node_id,
        project: parse_project(object.get("project"))?,
        nodes: parsed_nodes,
        raw_json: value.to_string(),
    })
}

fn parse_project(value: Option<&Value>) -> Result<ProjectObservation, SyncParseError> {
    let Some(value) = value.filter(|value| !value.is_null()) else {
        return Ok(ProjectObservation {
            observed: false,
            provider_project_id: None,
        });
    };
    let object = value
        .as_object()
        .ok_or_else(|| fail("invalid_batch", "project must be an object"))?;
    let observed = object
        .get("observed")
        .and_then(Value::as_bool)
        .ok_or_else(|| fail("invalid_batch", "project.observed must be a boolean"))?;
    let provider_project_id = match object.get("provider_project_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if safe_id(value) => Some(value.clone()),
        Some(_) => return Err(fail("invalid_batch", "project id is invalid")),
    };
    if observed && provider_project_id.is_none() {
        return Err(fail(
            "invalid_batch",
            "an observed project needs a provider id",
        ));
    }
    if !observed && provider_project_id.is_some() {
        return Err(fail(
            "invalid_batch",
            "an unobserved project cannot name an id",
        ));
    }
    Ok(ProjectObservation {
        observed,
        provider_project_id,
    })
}

fn parse_node(value: &Value) -> Result<SyncNode, SyncParseError> {
    let object = value
        .as_object()
        .ok_or_else(|| fail("invalid_batch", "node must be an object"))?;
    let parent_id = match object.get("parent_id") {
        None | Some(Value::Null) => None,
        Some(Value::String(value)) if safe_id(value) => Some(value.clone()),
        Some(_) => return Err(fail("invalid_batch", "parent id is invalid")),
    };
    let message = match object.get("message") {
        None | Some(Value::Null) => None,
        Some(message) => Some(parse_message(message)?),
    };
    Ok(SyncNode {
        provider_id: required_id(object, "provider_id")?,
        parent_id,
        message,
        raw_json: value.to_string(),
    })
}

fn parse_message(value: &Value) -> Result<SyncMessage, SyncParseError> {
    let object = value
        .as_object()
        .ok_or_else(|| fail("invalid_batch", "message must be an object"))?;
    let provider_id = required_id(object, "provider_id")?;
    let role = required_str(object, "role")?.to_string();
    let (create_time, quarantine) = match object.get("create_time") {
        Some(Value::Number(number)) => (number.as_f64(), None),
        Some(Value::String(text)) => match parse_rfc3339(text) {
            Some(epoch) => (Some(epoch), None),
            None => (None, Some("ambiguous_date")),
        },
        _ => (None, Some("ambiguous_date")),
    };
    let content = message_content(object)?;
    Ok(SyncMessage {
        provider_id,
        digest: message_digest(&role, &content),
        role,
        create_time,
        content,
        raw_json: value.to_string(),
        quarantine,
    })
}

fn message_content(object: &Map<String, Value>) -> Result<Value, SyncParseError> {
    if let Some(parts) = object.get("parts") {
        let parts = parts
            .as_array()
            .ok_or_else(|| fail("invalid_batch", "parts must be an array"))?;
        if parts.iter().any(|part| !part.is_string()) {
            return Err(fail(
                "attachments_unsupported",
                "only text parts are accepted in this batch",
            ));
        }
        return Ok(serde_json::json!({
            "content_type": "text",
            "parts": parts,
        }));
    }
    if let Some(text) = object.get("content").and_then(Value::as_str) {
        return Ok(serde_json::json!({
            "content_type": "text",
            "parts": [text],
        }));
    }
    Err(fail("invalid_batch", "message needs text content"))
}

fn required_str<'a>(
    object: &'a Map<String, Value>,
    field: &str,
) -> Result<&'a str, SyncParseError> {
    object
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .ok_or_else(|| fail("invalid_batch", format!("{field} is required")))
}

fn required_id(object: &Map<String, Value>, field: &str) -> Result<String, SyncParseError> {
    let value = required_str(object, field)?;
    if !safe_id(value) {
        return Err(fail("invalid_batch", format!("{field} is not a stable id")));
    }
    Ok(value.to_string())
}

fn string_list(object: &Map<String, Value>, field: &str) -> Result<Vec<String>, SyncParseError> {
    let Some(value) = object.get(field) else {
        return Ok(Vec::new());
    };
    let items = value
        .as_array()
        .ok_or_else(|| fail("invalid_batch", format!("{field} must be an array")))?;
    let mut out = Vec::with_capacity(items.len());
    for item in items {
        let text = item
            .as_str()
            .filter(|value| safe_id(value))
            .ok_or_else(|| fail("invalid_batch", format!("{field} contains an invalid id")))?;
        out.push(text.to_string());
    }
    Ok(out)
}

fn safe_id(value: &str) -> bool {
    !value.is_empty()
        && value.len() <= 128
        && value.chars().all(|character| {
            character.is_ascii_alphanumeric() || matches!(character, '.' | '_' | ':' | '-')
        })
}

pub fn parse_rfc3339(value: &str) -> Option<f64> {
    let parsed = OffsetDateTime::parse(value, &Rfc3339).ok()?;
    Some(parsed.unix_timestamp() as f64 + (parsed.nanosecond() as f64 / 1_000_000_000.0))
}

fn contains_forbidden(value: &Value) -> bool {
    match value {
        Value::Object(map) => map
            .iter()
            .any(|(key, child)| forbidden_field(key) || contains_forbidden(child)),
        Value::Array(items) => items.iter().any(contains_forbidden),
        _ => false,
    }
}

fn forbidden_field(key: &str) -> bool {
    let normalized = key.trim().to_ascii_lowercase().replace('-', "_");
    FORBIDDEN_FIELDS
        .iter()
        .any(|field| *field == key.trim().to_ascii_lowercase() || *field == normalized)
}

fn fail(code: &'static str, message: impl Into<String>) -> SyncParseError {
    SyncParseError {
        code,
        message: message.into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn batch(extra: &str) -> String {
        format!(
            r#"{{
              "schema": "recallengine-sync/v1",
              "batch_id": "batch-1",
              "corpus_id": "corpus-demo",
              "account_fingerprint": "acct-a",
              "source": "chatgpt_web_capture",
              "captured_at": "2026-12-01T12:00:00Z",
              "scope": "current_chat",
              "coverage": "partial",
              "status": "complete",
              "requested_ids": [],
              "failed_ids": [],
              "conversations": [{{
                "provider_id": "conv-a",
                "observed_at": "2026-12-01T12:00:01Z",
                "completeness": "partial_graph",
                "project": {{"observed": false}},
                "nodes": [{{
                  "provider_id": "node-a",
                  "parent_id": null,
                  "message": {{
                    "provider_id": "msg-a",
                    "role": "user",
                    "create_time": 1764547201.0,
                    "parts": ["alpha"]
                    {extra}
                  }}
                }}]
              }}]
            }}"#
        )
    }

    #[test]
    fn rejects_an_authentication_field_without_reading_its_value_as_content() {
        let raw = batch(r#", "session": "raw-secret""#);
        let error = parse_sync_batch(raw.as_bytes()).expect_err("auth field");
        assert_eq!(error.code, "forbidden_field");
        assert!(!error.message.contains("raw-secret"));
    }

    #[test]
    fn quarantines_an_ambiguous_message_date() {
        let raw = batch("").replace("1764547201.0", "\"tomorrow\"");
        let parsed = parse_sync_batch(raw.as_bytes()).expect("batch still parses");
        let message = parsed.conversations[0].nodes[0].message.as_ref().unwrap();
        assert_eq!(message.quarantine, Some("ambiguous_date"));
    }
}
