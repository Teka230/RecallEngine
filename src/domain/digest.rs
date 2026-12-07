use serde_json::Value;
use sha2::{Digest, Sha256};

/// Text used both by the official importer and by a sync batch.
/// Parts join with a blank line, matching the ChatGPT content-block extractor.
pub fn plain_text(value: &Value) -> String {
    if let Some(text) = value.as_str() {
        return text.to_string();
    }
    if let Some(text) = value.get("text").and_then(Value::as_str) {
        return text.to_string();
    }
    if let Some(parts) = value.get("parts").and_then(Value::as_array) {
        let joined: Vec<String> = parts
            .iter()
            .map(|part| {
                part.as_str()
                    .map(str::to_string)
                    .unwrap_or_else(|| plain_text(part))
            })
            .filter(|part| !part.is_empty())
            .collect();
        if !joined.is_empty() {
            return joined.join("\n\n");
        }
    }
    String::new()
}

pub fn message_digest(role: &str, content: &Value) -> String {
    let mut payload = Vec::new();
    payload.extend_from_slice(role.as_bytes());
    payload.push(b'\n');
    payload.extend_from_slice(plain_text(content).as_bytes());
    sha256_hex(&payload)
}

pub fn sha256_hex(bytes: &[u8]) -> String {
    let mut hasher = Sha256::new();
    hasher.update(bytes);
    hex_encode(hasher.finalize().as_slice())
}

fn hex_encode(bytes: &[u8]) -> String {
    bytes.iter().map(|byte| format!("{byte:02x}")).collect()
}
