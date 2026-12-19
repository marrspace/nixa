//! Klien HTTP blocking untuk endpoint OpenAI-compatible
//! `POST {base_url}/chat/completions`, mode biasa dan streaming (SSE).
//! Tanpa async runtime: satu request pada satu waktu, sesuai pola agent loop.

use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read};
use std::time::Duration;

pub struct ApiError {
    pub status: Option<u16>,
    pub message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self.status {
            Some(code) => write!(f, "HTTP {code}: {}", self.message),
            None => write!(f, "{}", self.message),
        }
    }
}

fn send(
    base_url: &str,
    api_key: &str,
    timeout_secs: u64,
    streaming: bool,
    body: &Value,
) -> Result<ureq::Response, ApiError> {
    let url = format!("{}/chat/completions", base_url.trim_end_matches('/'));
    let mut builder = ureq::AgentBuilder::new().timeout_connect(Duration::from_secs(15));
    builder = if streaming {
        // Stream boleh lama totalnya; yang dibatasi jeda antar chunk.
        builder.timeout_read(Duration::from_secs(timeout_secs.max(10)))
    } else {
        builder.timeout(Duration::from_secs(timeout_secs.max(10)))
    };
    let agent = builder.build();

    let mut req = agent.post(&url);
    if !api_key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {api_key}"));
    }
    if streaming {
        req = req.set("Accept", "text/event-stream");
    }

    match req.send_json(body) {
        Ok(resp) => Ok(resp),
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            Err(ApiError {
                status: Some(code),
                message: crate::tools::truncate(&text, 600),
            })
        }
        Err(ureq::Error::Transport(e)) => Err(ApiError {
            status: None,
            message: format!("koneksi gagal: {e}"),
        }),
    }
}

/// Mode non-streaming: kembalikan JSON respons utuh.
pub fn chat_completion(
    base_url: &str,
    api_key: &str,
    timeout_secs: u64,
    body: &Value,
) -> Result<Value, ApiError> {
    let resp = send(base_url, api_key, timeout_secs, false, body)?;
    resp.into_json::<Value>().map_err(|e| ApiError {
        status: None,
        message: format!("respons bukan JSON valid: {e}"),
    })
}

#[derive(Default)]
struct ToolAcc {
    id: String,
    name: String,
    arguments: String,
}

/// Mengumpulkan delta SSE menjadi satu message utuh.
#[derive(Default)]
struct Accumulator {
    content: String,
    calls: BTreeMap<usize, ToolAcc>,
}

impl Accumulator {
    fn apply(&mut self, chunk: &Value, on_delta: &mut dyn FnMut(&str)) {
        let Some(delta) = chunk.pointer("/choices/0/delta") else {
            return;
        };
        if let Some(text) = delta.get("content").and_then(Value::as_str) {
            if !text.is_empty() {
                self.content.push_str(text);
                on_delta(text);
            }
        }
        if let Some(calls) = delta.get("tool_calls").and_then(Value::as_array) {
            for (pos, call) in calls.iter().enumerate() {
                let idx = call
                    .get("index")
                    .and_then(Value::as_u64)
                    .map(|n| n as usize)
                    .unwrap_or(pos);
                let acc = self.calls.entry(idx).or_default();
                if let Some(id) = call.get("id").and_then(Value::as_str) {
                    if !id.is_empty() {
                        acc.id = id.to_string();
                    }
                }
                if let Some(name) = call.pointer("/function/name").and_then(Value::as_str) {
                    acc.name.push_str(name);
                }
                if let Some(args) = call.pointer("/function/arguments").and_then(Value::as_str) {
                    acc.arguments.push_str(args);
                }
            }
        }
    }

    fn finish(self) -> Value {
        let tool_calls: Vec<Value> = self
            .calls
            .into_iter()
            .map(|(idx, acc)| {
                json!({
                    "id": if acc.id.is_empty() { format!("call_{idx}") } else { acc.id },
                    "type": "function",
                    "function": {"name": acc.name, "arguments": acc.arguments}
                })
            })
            .collect();
        let mut message = json!({"role": "assistant"});
        message["content"] = if self.content.is_empty() && !tool_calls.is_empty() {
            Value::Null
        } else {
            Value::String(self.content)
        };
        if !tool_calls.is_empty() {
            message["tool_calls"] = Value::Array(tool_calls);
        }
        message
    }
}

/// Mode streaming: `on_delta` dipanggil per potongan teks, kembalikan
/// message utuh (content + tool_calls hasil rakitan fragmen).
/// Gateway yang mengabaikan `stream:true` dan membalas JSON biasa tetap
/// ditangani: isinya dikeluarkan sebagai satu delta.
pub fn chat_completion_stream(
    base_url: &str,
    api_key: &str,
    timeout_secs: u64,
    body: &Value,
    on_delta: &mut dyn FnMut(&str),
) -> Result<Value, ApiError> {
    let resp = send(base_url, api_key, timeout_secs, true, body)?;
    let mut reader = BufReader::new(resp.into_reader());
    let mut acc = Accumulator::default();
    let mut line = String::new();

    loop {
        line.clear();
        let n = reader.read_line(&mut line).map_err(|e| ApiError {
            status: None,
            message: format!("stream terputus: {e}"),
        })?;
        if n == 0 {
            break; // EOF
        }
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with(':') {
            continue; // baris kosong / komentar SSE (ping)
        }
        if let Some(payload) = trimmed.strip_prefix("data:") {
            let payload = payload.trim();
            if payload == "[DONE]" {
                break;
            }
            if let Ok(chunk) = serde_json::from_str::<Value>(payload) {
                // Sebagian gateway mengirim error sebagai chunk SSE.
                if let Some(err) = chunk.get("error") {
                    return Err(ApiError {
                        status: None,
                        message: crate::tools::truncate(&err.to_string(), 600),
                    });
                }
                acc.apply(&chunk, on_delta);
            }
            continue;
        }
        if trimmed.starts_with('{') {
            // Bukan SSE: JSON biasa. Baca sisanya dan perlakukan utuh.
            let mut rest = String::new();
            let _ = reader.read_to_string(&mut rest);
            let full = format!("{trimmed}{rest}");
            let value: Value = serde_json::from_str(&full).map_err(|e| ApiError {
                status: None,
                message: format!("respons bukan JSON valid: {e}"),
            })?;
            let message = value
                .pointer("/choices/0/message")
                .cloned()
                .ok_or_else(|| ApiError {
                    status: None,
                    message: format!(
                        "respons tidak punya choices[0].message: {}",
                        crate::tools::truncate(&value.to_string(), 400)
                    ),
                })?;
            if let Some(text) = message.get("content").and_then(Value::as_str) {
                if !text.is_empty() {
                    on_delta(text);
                }
            }
            return Ok(message);
        }
        // Baris lain (event:, id:, dll.) diabaikan.
    }

    Ok(acc.finish())
}

/// Ambil daftar model dari `GET {base_url}/models` (OpenAI-compatible).
pub fn list_models(
    base_url: &str,
    api_key: &str,
    timeout_secs: u64,
) -> Result<Vec<String>, ApiError> {
    let url = format!("{}/models", base_url.trim_end_matches('/'));
    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(15))
        .timeout(Duration::from_secs(timeout_secs.max(10)))
        .build();
    let mut req = agent.get(&url);
    if !api_key.is_empty() {
        req = req.set("Authorization", &format!("Bearer {api_key}"));
    }
    let resp = match req.call() {
        Ok(r) => r,
        Err(ureq::Error::Status(code, resp)) => {
            let text = resp.into_string().unwrap_or_default();
            return Err(ApiError {
                status: Some(code),
                message: crate::tools::truncate(&text, 600),
            });
        }
        Err(ureq::Error::Transport(e)) => {
            return Err(ApiError {
                status: None,
                message: format!("koneksi gagal: {e}"),
            });
        }
    };
    let value: Value = resp.into_json().map_err(|e| ApiError {
        status: None,
        message: format!("respons /models bukan JSON valid: {e}"),
    })?;
    let ids = value
        .get("data")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|m| m.get("id").and_then(Value::as_str).map(str::to_string))
                .collect()
        })
        .unwrap_or_default();
    Ok(ids)
}

const NON_CHAT: [&str; 10] = [
    "embed",
    "tts",
    "whisper",
    "image",
    "dall",
    "audio",
    "moderation",
    "rerank",
    "sora",
    "video",
];

/// Pilih model chat dari daftar /models: lewati model non-chat
/// (embedding/TTS/gambar/dll.), utamakan yang dikenal ringan/cepat.
pub fn choose_model(ids: &[String]) -> Option<String> {
    let chat: Vec<&String> = ids
        .iter()
        .filter(|id| {
            let lower = id.to_ascii_lowercase();
            !NON_CHAT.iter().any(|k| lower.contains(k))
        })
        .collect();
    for needle in ["agnes-3.0-flash", "gpt-4o-mini", "flash", "mini", "chat"] {
        if let Some(id) = chat
            .iter()
            .find(|id| id.to_ascii_lowercase().contains(needle))
        {
            return Some((*id).clone());
        }
    }
    chat.first()
        .map(|id| (*id).clone())
        .or_else(|| ids.first().cloned())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accumulator_rakit_fragmen_tool_call() {
        let mut acc = Accumulator::default();
        let mut seen = String::new();
        let chunks = [
            json!({"choices":[{"delta":{"content":"kucek "}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"id":"call1","function":{"name":"shell","arguments":"{\"command\":\"echo "}}]}}]}),
            json!({"choices":[{"delta":{"tool_calls":[{"index":0,"function":{"arguments":"halo\"}"}}]}}]}),
        ];
        for c in &chunks {
            acc.apply(c, &mut |d| seen.push_str(d));
        }
        assert_eq!(seen, "kucek ");
        let msg = acc.finish();
        assert_eq!(msg["content"], "kucek ");
        assert_eq!(msg["tool_calls"][0]["id"], "call1");
        assert_eq!(msg["tool_calls"][0]["function"]["name"], "shell");
        assert_eq!(
            msg["tool_calls"][0]["function"]["arguments"],
            "{\"command\":\"echo halo\"}"
        );
    }

    #[test]
    fn choose_model_lewati_non_chat() {
        let ids = vec![
            "text-embedding-3-small".to_string(),
            "whisper-1".to_string(),
            "agnes/agnes-3.0-flash".to_string(),
            "gpt-4o".to_string(),
        ];
        assert_eq!(choose_model(&ids).unwrap(), "agnes/agnes-3.0-flash");
        let ids2 = vec!["dall-e-3".to_string(), "model-chat-biasa".to_string()];
        assert_eq!(choose_model(&ids2).unwrap(), "model-chat-biasa");
        assert!(choose_model(&[]).is_none());
    }

    #[test]
    fn accumulator_teks_saja_tanpa_tool() {
        let mut acc = Accumulator::default();
        acc.apply(
            &json!({"choices":[{"delta":{"content":"halo"}}]}),
            &mut |_| (),
        );
        let msg = acc.finish();
        assert_eq!(msg["content"], "halo");
        assert!(msg.get("tool_calls").is_none());
    }
}
