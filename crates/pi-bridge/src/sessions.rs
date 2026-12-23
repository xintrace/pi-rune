use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Value, json};

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ModelRef {
    pub id: String,
    pub provider: String,
    pub variant: String,
}

impl ModelRef {
    pub fn is_empty(&self) -> bool {
        self.id.is_empty() || self.provider.is_empty()
    }

    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "providerID": self.provider,
            "variant": self.variant,
        })
    }
}

#[derive(Clone, Debug)]
pub struct Session {
    pub id: String,
    pub cwd: String,
    pub path: Option<PathBuf>,
    pub title: String,
    pub created: i64,
    pub updated: i64,
    pub model: Option<ModelRef>,
    pub thinking: String,
    pub cost: f64,
    pub archived: bool,
    pub started: bool,
}

impl Session {
    pub fn to_json(&self, running: bool) -> Value {
        let archived = self.archived.then_some(self.updated);
        let idle = (!running).then_some(self.updated);
        json!({
            "id": self.id,
            "parentID": null,
            "projectID": self.cwd,
            "title": self.title,
            "location": { "directory": self.cwd },
            "time": {
                "created": self.created,
                "updated": self.updated,
                "idle": idle,
                "archived": archived,
            },
            "model": self.model.as_ref().filter(|m| !m.is_empty()).map(ModelRef::to_json),
            "cost": self.cost,
            "permissions": [],
        })
    }
}

pub fn now_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis() as i64)
        .unwrap_or(0)
}

pub fn parse_iso_ms(raw: &str) -> Option<i64> {
    let raw = raw.trim();
    if raw.len() < 20 {
        return None;
    }
    let bytes = raw.as_bytes();
    if bytes.get(4) != Some(&b'-')
        || bytes.get(7) != Some(&b'-')
        || bytes.get(10) != Some(&b'T')
        || bytes.get(13) != Some(&b':')
        || bytes.get(16) != Some(&b':')
    {
        return None;
    }
    let year: i64 = raw[0..4].parse().ok()?;
    let month: i64 = raw[5..7].parse().ok()?;
    let day: i64 = raw[8..10].parse().ok()?;
    let hour: i64 = raw[11..13].parse().ok()?;
    let minute: i64 = raw[14..16].parse().ok()?;
    let second: i64 = raw[17..19].parse().ok()?;
    let millis = raw
        .get(20..)
        .and_then(|rest| rest.strip_prefix('.'))
        .map(|frac| {
            let digits: String = frac.chars().take_while(char::is_ascii_digit).take(3).collect();
            let padded = format!("{digits:0<3}");
            padded.parse::<i64>().unwrap_or(0)
        })
        .unwrap_or(0);
    let days = days_from_civil(year, month, day);
    Some((((days * 24 + hour) * 60 + minute) * 60 + second) * 1000 + millis)
}

fn days_from_civil(mut year: i64, month: i64, day: i64) -> i64 {
    year -= i64::from(month <= 2);
    let era = if year >= 0 { year } else { year - 399 } / 400;
    let yoe = year - era * 400;
    let month_prime = month + if month > 2 { -3 } else { 9 };
    let doy = (153 * month_prime + 2) / 5 + day - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

pub fn sessions_dir() -> PathBuf {
    if let Ok(dir) = std::env::var("PI_CODING_AGENT_DIR") {
        if !dir.trim().is_empty() {
            return PathBuf::from(dir).join("sessions");
        }
    }
    let home = std::env::var("HOME").unwrap_or_default();
    PathBuf::from(home).join(".pi").join("agent").join("sessions")
}

fn jsonl_files(root: &Path) -> Vec<PathBuf> {
    let mut out = Vec::new();
    let mut stack = vec![(root.to_path_buf(), 0usize)];
    while let Some((dir, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        let Ok(entries) = fs::read_dir(&dir) else { continue };
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                stack.push((path, depth + 1));
            } else if path.extension().and_then(|e| e.to_str()) == Some("jsonl") {
                out.push(path);
            }
        }
    }
    out
}

fn message_text(content: &Value) -> String {
    match content {
        Value::String(text) => text.clone(),
        Value::Array(items) => {
            let mut out = String::new();
            for item in items {
                if item.get("type").and_then(Value::as_str) == Some("text") {
                    if let Some(text) = item.get("text").and_then(Value::as_str) {
                        if !out.is_empty() {
                            out.push('\n');
                        }
                        out.push_str(text);
                    }
                }
            }
            out
        }
        _ => String::new(),
    }
}

fn title_from_text(text: &str) -> String {
    let title = text
        .trim()
        .lines()
        .find(|line| !line.trim().is_empty())
        .unwrap_or("")
        .trim();
    if title.is_empty() {
        return String::new();
    }
    title.chars().take(80).collect()
}

fn message_time(message: &Value, entry: &Value) -> i64 {
    message
        .get("timestamp")
        .and_then(Value::as_i64)
        .or_else(|| entry.get("timestamp").and_then(Value::as_str).and_then(parse_iso_ms))
        .unwrap_or_else(now_ms)
}

fn file_updated(path: &Path) -> i64 {
    fs::metadata(path)
        .and_then(|m| m.modified())
        .ok()
        .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
        .map(|d| d.as_millis() as i64)
        .unwrap_or_else(now_ms)
}

pub fn scan_sessions(root: &Path, archived: &[String]) -> Vec<Session> {
    let mut out = Vec::new();
    for path in jsonl_files(root) {
        let Ok(file) = fs::File::open(&path) else { continue };
        let reader = BufReader::new(file);
        let mut cwd = String::new();
        let mut id = String::new();
        let mut title = String::new();
        let mut first_user_title = String::new();
        let mut has_user = false;
        let mut created = 0i64;
        let mut model: Option<ModelRef> = None;
        let mut thinking = String::from("high");
        for (index, line) in reader.lines().take(160).enumerate() {
            let Ok(line) = line else { break };
            let Ok(entry) = serde_json::from_str::<Value>(&line) else { continue };
            match entry.get("type").and_then(Value::as_str) {
                Some("session") => {
                    cwd = entry.get("cwd").and_then(Value::as_str).unwrap_or("").to_owned();
                    id = entry.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
                    created = entry
                        .get("timestamp")
                        .and_then(Value::as_str)
                        .and_then(parse_iso_ms)
                        .unwrap_or(0);
                }
                Some("model_change") => {
                    let provider = entry.get("provider").and_then(Value::as_str).unwrap_or("");
                    let model_id = entry.get("modelId").and_then(Value::as_str).unwrap_or("");
                    if !provider.is_empty() && !model_id.is_empty() {
                        model = Some(ModelRef {
                            id: model_id.to_owned(),
                            provider: provider.to_owned(),
                            variant: model.as_ref().map(|m| m.variant.clone()).unwrap_or_default(),
                        });
                    }
                }
                Some("thinking_level_change") => {
                    if let Some(level) = entry.get("thinkingLevel").and_then(Value::as_str) {
                        thinking = level.to_owned();
                        if let Some(model) = &mut model {
                            model.variant = thinking.clone();
                        }
                    }
                }
                Some("session_info") => {
                    if let Some(name) = entry.get("name").and_then(Value::as_str) {
                        if !name.trim().is_empty() {
                            title = name.trim().to_owned();
                        }
                    }
                }
                Some("message") if first_user_title.is_empty() => {
                    let Some(message) = entry.get("message") else { continue };
                    if message.get("role").and_then(Value::as_str) == Some("user") {
                        has_user = true;
                        first_user_title = title_from_text(&message_text(
                            message.get("content").unwrap_or(&Value::Null),
                        ));
                    }
                }
                _ => {}
            }
            if index == 0 && cwd.is_empty() {
                continue;
            }
        }
        if id.is_empty() {
            id = path
                .file_stem()
                .and_then(|s| s.to_str())
                .unwrap_or("")
                .rsplit('_')
                .next()
                .unwrap_or("")
                .to_owned();
        }
        if id.is_empty() || cwd.is_empty() {
            continue;
        }
        if title.is_empty() {
            title = first_user_title;
        }
        if title.is_empty() {
            title = "New session".to_owned();
        }
        if let Some(model) = &mut model {
            if model.variant.is_empty() {
                model.variant = thinking.clone();
            }
        }
        let updated = file_updated(&path);
        let session_id = id.clone();
        out.push(Session {
            id: session_id.clone(),
            cwd,
            path: Some(path),
            title,
            created: if created == 0 { updated } else { created },
            updated,
            model,
            thinking,
            cost: 0.0,
            archived: archived.iter().any(|archived_id| archived_id == &session_id),
            started: has_user,
        });
    }
    out.sort_by(|a, b| b.updated.cmp(&a.updated));
    out
}

pub fn find_session_path(root: &Path, session_id: &str) -> Option<PathBuf> {
    jsonl_files(root).into_iter().find(|path| {
        let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
        name.ends_with(&format!("_{session_id}.jsonl")) || name.contains(session_id)
    })
}

fn text_attachments(content: &Value) -> Vec<Value> {
    match content {
        Value::String(text) => vec![json!({ "type": "text", "text": text })],
        Value::Array(items) => items
            .iter()
            .filter_map(|item| {
                if item.get("type").and_then(Value::as_str) == Some("text") {
                    Some(json!({
                        "type": "text",
                        "text": item.get("text").and_then(Value::as_str).unwrap_or(""),
                    }))
                } else {
                    None
                }
            })
            .collect(),
        _ => Vec::new(),
    }
}

pub fn load_history(path: &Path) -> Vec<Value> {
    let Ok(file) = fs::File::open(path) else { return Vec::new() };
    let reader = BufReader::new(file);
    let mut messages: Vec<Value> = Vec::new();
    let mut tool_calls: HashMap<String, (usize, usize)> = HashMap::new();
    for (line_index, line) in reader.lines().enumerate() {
        let Ok(line) = line else { break };
        let Ok(entry) = serde_json::from_str::<Value>(&line) else { continue };
        if entry.get("type").and_then(Value::as_str) != Some("message") {
            continue;
        }
        let Some(message) = entry.get("message") else { continue };
        let role = message.get("role").and_then(Value::as_str).unwrap_or("");
        let entry_id = entry
            .get("id")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .unwrap_or_else(|| format!("m{line_index}"));
        let message_id = format!("msg_{entry_id}");
        let created = message_time(message, &entry);
        match role {
            "user" => {
                let text = message_text(message.get("content").unwrap_or(&Value::Null));
                messages.push(json!({
                    "id": message_id,
                    "type": "user",
                    "text": text,
                    "files": [],
                    "time": { "created": created },
                }));
            }
            "assistant" => {
                let msg_index = messages.len();
                let mut content = Vec::new();
                if let Some(items) = message.get("content").and_then(Value::as_array) {
                    for (content_index, item) in items.iter().enumerate() {
                        match item.get("type").and_then(Value::as_str).unwrap_or("") {
                            "text" => content.push(json!({
                                "type": "text",
                                "text": item.get("text").and_then(Value::as_str).unwrap_or(""),
                                "native": { "phase": "final" },
                            })),
                            "thinking" => content.push(json!({
                                "type": "reasoning",
                                "text": item.get("thinking").and_then(Value::as_str).unwrap_or(""),
                                "time": { "created": created, "completed": created },
                            })),
                            "toolCall" => {
                                let call_id = item
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .map(str::to_owned)
                                    .unwrap_or_else(|| format!("call_{line_index}_{content_index}"));
                                let part_index = content.len();
                                content.push(json!({
                                    "type": "tool",
                                    "id": call_id,
                                    "name": item.get("name").and_then(Value::as_str).unwrap_or("tool"),
                                    "state": {
                                        "status": "completed",
                                        "input": item.get("arguments").cloned().unwrap_or_else(|| json!({})),
                                        "content": [],
                                        "metadata": {},
                                    },
                                    "time": { "created": created },
                                }));
                                tool_calls.insert(call_id, (msg_index, part_index));
                            }
                            _ => {}
                        }
                    }
                }
                let usage = message.get("usage").cloned().unwrap_or_else(|| json!({}));
                let input = usage.get("input").and_then(Value::as_u64).unwrap_or(0);
                let output = usage.get("output").and_then(Value::as_u64).unwrap_or(0);
                let cache_read = usage.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
                let cache_write = usage.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
                let reasoning = usage.get("reasoning").and_then(Value::as_u64).unwrap_or(0);
                let cost = usage
                    .pointer("/cost/total")
                    .and_then(Value::as_f64)
                    .or_else(|| usage.get("cost").and_then(Value::as_f64))
                    .unwrap_or(0.0);
                let model_id = message.get("model").and_then(Value::as_str).unwrap_or("");
                let provider = message.get("provider").and_then(Value::as_str).unwrap_or("");
                let mut out = json!({
                    "id": message_id,
                    "type": "assistant",
                    "content": content,
                    "cost": cost,
                    "tokens": {
                        "input": input,
                        "output": output,
                        "cache": { "read": cache_read, "write": cache_write },
                        "reasoning": reasoning,
                    },
                    "time": { "created": created, "completed": created },
                    "model": {
                        "id": model_id,
                        "providerID": provider,
                        "variant": "",
                    },
                });
                if message.get("stopReason").and_then(Value::as_str) == Some("error") {
                    out["error"] = json!({
                        "message": message
                            .get("errorMessage")
                            .and_then(Value::as_str)
                            .unwrap_or("Pi step failed"),
                    });
                }
                messages.push(out);
            }
            "toolResult" => {
                let call_id = message.get("toolCallId").and_then(Value::as_str).unwrap_or("");
                let Some(&(msg_index, part_index)) = tool_calls.get(call_id) else { continue };
                let is_error = message.get("isError").and_then(Value::as_bool).unwrap_or(false);
                let content = text_attachments(message.get("content").unwrap_or(&Value::Null));
                let text = message_text(message.get("content").unwrap_or(&Value::Null));
                let Some(part) = messages
                    .get_mut(msg_index)
                    .and_then(|m| m.get_mut("content"))
                    .and_then(Value::as_array_mut)
                    .and_then(|parts| parts.get_mut(part_index))
                else {
                    continue;
                };
                part["state"]["status"] = json!(if is_error { "error" } else { "completed" });
                part["state"]["content"] = Value::Array(content);
                if is_error {
                    part["state"]["error"] = json!({ "message": text });
                }
                if let Some(completed) = entry
                    .get("timestamp")
                    .and_then(Value::as_str)
                    .and_then(parse_iso_ms)
                {
                    part["time"]["completed"] = json!(completed);
                }
            }
            _ => {}
        }
    }
    messages
}
