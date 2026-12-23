use std::collections::HashMap;
use std::fs;
use std::io::{BufRead, BufReader};
use std::path::Path;

use serde_json::{Map, Value, json};

const CHARS_PER_TOKEN: f64 = 3.1;
const IMAGE_BYTES_PER_TOKEN: f64 = 220.0;

struct Part {
    slot: &'static str,
    wire: String,
    role: String,
    category: &'static str,
    title: String,
    chars: u64,
    weight: f64,
    reference: Value,
    meta: String,
    text: Option<String>,
    label_key: Option<&'static str>,
    label_count: Option<u64>,
}

impl Part {
    fn new(slot: &'static str, category: &'static str) -> Self {
        Self {
            slot,
            wire: String::new(),
            role: String::new(),
            category,
            title: String::new(),
            chars: 0,
            weight: 0.0,
            reference: Value::Null,
            meta: String::new(),
            text: None,
            label_key: None,
            label_count: None,
        }
    }

    fn body(mut self, text: &str) -> Self {
        self.chars = text.chars().count() as u64;
        self.weight = self.chars as f64 / CHARS_PER_TOKEN;
        self
    }

    fn keep(mut self, text: &str, keep: bool) -> Self {
        if keep {
            self.text = Some(text.to_owned());
        }
        self
    }
}

pub struct ContextData {
    parts: Vec<Part>,
    tokens: Vec<u64>,
    prompt_system: Vec<Value>,
    prompt_tools: Vec<Value>,
    steps: Vec<Value>,
    measured: u64,
    limit: Option<u64>,
    last: (u64, u64, u64),
    totals: (u64, u64, u64),
    misses: u64,
    media: (u64, u64),
    model: String,
    through: u64,
    compacted: bool,
}

fn tool_category(name: &str) -> &'static str {
    let name = name.to_ascii_lowercase();
    if name.starts_with("mcp") {
        return "mcp";
    }
    match name.as_str() {
        "bash" | "shell" | "exec" | "terminal" | "run" => "shell",
        "read" | "write" | "edit" | "grep" | "find" | "ls" | "glob" | "patch" | "multiedit" => {
            "files"
        }
        "task" | "agent" | "subagent" | "delegate" => "agents",
        "web_search" | "websearch" | "web_fetch" | "fetch" => "notices",
        _ => "chat",
    }
}

fn section_category(key: &str) -> (&'static str, &'static str) {
    match key {
        "tools" => ("cm_catalog", "core/system-tools"),
        "skills" => ("skills", "core/skill-guidance"),
        "mcp_servers" => ("mcp", "core/mcp-guidance"),
        "project_context" => ("agents_local", "core/instructions"),
        _ => ("baseline", "core/system"),
    }
}

fn section_title(key: &str) -> &'static str {
    match key {
        "preamble" => "Base harness prompt",
        "rules" => "Harness rules",
        "docs" => "Harness docs",
        "addendum" => "Addendum",
        "project_context" => "Project instructions",
        "skills" => "Skills catalog",
        "cwd" => "Working directory",
        "mcp_servers" => "MCP servers",
        "tools" => "Tool summary",
        _ => "System prompt",
    }
}

fn estimate(text: &str) -> f64 {
    (text.chars().count() as f64) / CHARS_PER_TOKEN
}

fn base64_bytes(raw: &str) -> u64 {
    let payload = raw.rsplit(',').next().unwrap_or("");
    ((payload.len() as f64) * 0.75).round() as u64
}

fn message_id(entry: &Value, index: usize) -> String {
    let raw = entry
        .get("id")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .unwrap_or_else(|| format!("m{index}"));
    format!("msg_{raw}")
}

fn content_text(content: &Value) -> String {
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

fn usage_numbers(message: &Value) -> (u64, u64, u64) {
    let usage = message.get("usage").unwrap_or(&Value::Null);
    let input = usage.get("input").and_then(Value::as_u64).unwrap_or(0);
    let read = usage.get("cacheRead").and_then(Value::as_u64).unwrap_or(0);
    let write = usage.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0);
    (input, read, write)
}

pub fn load(path: Option<&Path>, limit: Option<u64>, keep_text: bool) -> ContextData {
    let mut through = 0u64;
    let mut parts: Vec<Part> = Vec::new();
    let mut prompt_system: Vec<Value> = Vec::new();
    let mut prompt_tools: Vec<Value> = Vec::new();
    let mut steps: Vec<Value> = Vec::new();
    let mut measured = 0u64;
    let mut last = (0u64, 0u64, 0u64);
    let mut totals = (0u64, 0u64, 0u64);
    let mut misses = 0u64;
    let mut media = (0u64, 0u64);
    let mut model = String::new();
    let mut compacted = false;
    let mut tool_parts: HashMap<String, usize> = HashMap::new();
    let mut system_index = 0usize;
    let mut tools_index = 0usize;
    let mut previous_prompt = 0u64;

    let mut handle = |line: usize, entry: &Value| {
        match entry.get("type").and_then(Value::as_str).unwrap_or("") {
            "model_change" => {
                let provider = entry.get("provider").and_then(Value::as_str).unwrap_or("");
                let id = entry.get("modelId").and_then(Value::as_str).unwrap_or("");
                if !provider.is_empty() && !id.is_empty() {
                    model = format!("{provider}/{id}");
                }
            }
            "branch_summary" | "compaction" => compacted = true,
            "context_edit" => compacted = true,
            "custom_message" => {
                let text = entry
                    .get("content")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if text.trim().is_empty() {
                    return;
                }
                let mut part = Part::new("messages", "notices")
                    .body(&text)
                    .keep(&text, keep_text);
                part.wire = format!("message[{line}]");
                part.role = "user".to_owned();
                part.title = entry
                    .get("customType")
                    .and_then(Value::as_str)
                    .unwrap_or("notice")
                    .to_owned();
                part.meta = "notice".to_owned();
                parts.push(part);
            }
            "message" => {
                let Some(message) = entry.get("message") else { return };
                let role = message.get("role").and_then(Value::as_str).unwrap_or("");
                let mid = message_id(entry, line);
                match role {
                    "system" => {
                        if let Some(sections) = message.get("sections").and_then(Value::as_object) {
                            for (key, value) in sections {
                                let text = value.as_str().unwrap_or("");
                                if text.trim().is_empty() {
                                    return;
                                }
                                let (category, source) = section_category(key);
                                let title = section_title(key);
                                let mut part = Part::new("system", category)
                                    .body(text)
                                    .keep(text, keep_text);
                                part.wire = format!("system[{system_index}]");
                                part.role = "system".to_owned();
                                part.title = title.to_owned();
                                part.meta = format!("system · {key}");
                                part.reference = json!({
                                    "kind": "system",
                                    "source": source,
                                    "index": system_index,
                                    "name": title,
                                });
                                prompt_system.push(json!({
                                    "tokens": 0,
                                    "chars": part.chars,
                                    "label": title,
                                    "source": source,
                                    "text": text,
                                }));
                                system_index += 1;
                                parts.push(part);
                            }
                        } else {
                            let text = content_text(message.get("content").unwrap_or(&Value::Null));
                            if text.trim().is_empty() {
                                return;
                            }
                            let mut part = Part::new("system", "baseline")
                                .body(&text)
                                .keep(&text, keep_text);
                            part.wire = format!("system[{system_index}]");
                            part.role = "system".to_owned();
                            part.title = "Base harness prompt".to_owned();
                            part.meta = "system".to_owned();
                            part.reference = json!({
                                "kind": "system",
                                "source": "core/system",
                                "index": system_index,
                                "name": "Base harness prompt",
                            });
                            prompt_system.push(json!({
                                "tokens": 0,
                                "chars": part.chars,
                                "label": "Base harness prompt",
                                "source": "core/system",
                                "text": text,
                            }));
                            system_index += 1;
                            parts.push(part);
                        }
                        if let Some(tools) = message.get("toolsAdded").and_then(Value::as_array) {
                            for tool in tools {
                                let name = tool
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool")
                                    .to_owned();
                                let text = tool_text(tool);
                                let mut part = Part::new("tools", "cm_catalog")
                                    .body(&text)
                                    .keep(&text, keep_text);
                                part.wire = format!("tools[{tools_index}]");
                                part.role = "tool".to_owned();
                                part.title = name.clone();
                                part.meta = "tool definition".to_owned();
                                part.reference = json!({ "kind": "tools", "name": name });
                                prompt_tools.push(json!({
                                    "tokens": 0,
                                    "chars": part.chars,
                                    "label": name,
                                    "source": name,
                                    "text": text,
                                }));
                                tools_index += 1;
                                parts.push(part);
                            }
                        }
                    }
                    "user" | "assistant" => {
                        let (input, read, write) = usage_numbers(message);
                        if role == "assistant" {
                            let prompt = input + read + write;
                            totals.0 += input;
                            totals.1 += read;
                            totals.2 += write;
                            if prompt > 0 {
                                measured = prompt;
                                last = (input, read, write);
                                if read == 0 {
                                    misses += 1;
                                }
                                steps.push(json!({
                                    "input": input,
                                    "cacheRead": read,
                                    "cacheWrite": write,
                                    "prompt": prompt,
                                    "delta": prompt as i64 - previous_prompt as i64,
                                    "primary": "chat",
                                    "label": mid,
                                }));
                                previous_prompt = prompt;
                            }
                        }
                        let content = message.get("content").unwrap_or(&Value::Null);
                        let items: Vec<Value> = match content {
                            Value::Array(items) => items.clone(),
                            Value::String(text) => vec![json!({ "type": "text", "text": text })],
                            _ => Vec::new(),
                        };
                        for (index, item) in items.iter().enumerate() {
                            let kind = item.get("type").and_then(Value::as_str).unwrap_or("");
                            let part_id = format!("{mid}-{index}");
                            let mut part = match kind {
                                "text" => {
                                    let text = item.get("text").and_then(Value::as_str).unwrap_or("");
                                    if text.trim().is_empty() {
                                        continue;
                                    }
                                    let mut part = Part::new("messages", "chat")
                                        .body(text)
                                        .keep(text, keep_text);
                                    part.title = if role == "user" {
                                        "user message".to_owned()
                                    } else {
                                        "assistant message".to_owned()
                                    };
                                    part.meta = if role == "user" {
                                        "user message".to_owned()
                                    } else {
                                        "assistant message".to_owned()
                                    };
                                    part
                                }
                                "thinking" => {
                                    let text = item
                                        .get("thinking")
                                        .and_then(Value::as_str)
                                        .unwrap_or("");
                                    if text.trim().is_empty() {
                                        continue;
                                    }
                                    let mut part = Part::new("messages", "reasoning")
                                        .body(text)
                                        .keep(text, keep_text);
                                    part.title = "thinking".to_owned();
                                    part.meta = "thinking".to_owned();
                                    part
                                }
                                "toolCall" => {
                                    let name = item
                                        .get("name")
                                        .and_then(Value::as_str)
                                        .unwrap_or("tool")
                                        .to_owned();
                                    let text = item
                                        .get("arguments")
                                        .map(|value| value.to_string())
                                        .unwrap_or_default();
                                    let mut part =
                                        Part::new("messages", tool_category(&name)).body(&text);
                                    part.title = name.clone();
                                    part.meta = name.clone();
                                    part
                                }
                                "image" => {
                                    let raw = item.get("data").and_then(Value::as_str).unwrap_or("");
                                    let bytes = base64_bytes(raw);
                                    if bytes == 0 {
                                        continue;
                                    }
                                    media.0 += 1;
                                    media.1 += bytes;
                                    let mime = item
                                        .get("mimeType")
                                        .and_then(Value::as_str)
                                        .unwrap_or("image");
                                    let summary = format!(
                                        "image attachment\nmime: {mime}\nbytes: {bytes}"
                                    );
                                    let mut part = Part::new("messages", "media")
                                        .keep(&summary, keep_text);
                                    part.chars = bytes;
                                    part.weight =
                                        (bytes as f64 / IMAGE_BYTES_PER_TOKEN).max(1.0);
                                    part.title = "image attachment".to_owned();
                                    part.meta = "image attachment".to_owned();
                                    part.reference = json!({
                                        "kind": "part",
                                        "messageID": mid,
                                        "partID": part_id,
                                        "index": index,
                                    });
                                    part
                                }
                                _ => continue,
                            };
                            part.wire = format!("message[{line}:{index}]");
                            part.role = role.to_owned();
                            if role == "user" {
                                part.reference = json!({ "kind": "message", "messageID": mid });
                            } else if kind == "toolCall" {
                                let call_id = item
                                    .get("id")
                                    .and_then(Value::as_str)
                                    .unwrap_or("")
                                    .to_owned();
                                let name = item
                                    .get("name")
                                    .and_then(Value::as_str)
                                    .unwrap_or("tool");
                                part.reference = json!({
                                    "kind": "part",
                                    "messageID": mid,
                                    "partID": if call_id.is_empty() { part_id.clone() } else { call_id.clone() },
                                    "index": index,
                                    "toolName": name,
                                });
                                tool_parts.insert(call_id, parts.len());
                            } else if kind != "image" {
                                part.reference = json!({
                                    "kind": "part",
                                    "messageID": mid,
                                    "index": index,
                                });
                            }
                            parts.push(part);
                        }
                    }
                    "toolResult" => {
                        let call_id = message
                            .get("toolCallId")
                            .and_then(Value::as_str)
                            .unwrap_or("")
                            .to_owned();
                        let text = content_text(message.get("content").unwrap_or(&Value::Null));
                        if let Some(&index) = tool_parts.get(&call_id) {
                            let extra = estimate(&text);
                            let part = &mut parts[index];
                            part.chars += text.chars().count() as u64;
                            part.weight += extra;
                        }
                        if let Some(items) = message.get("content").and_then(Value::as_array) {
                            for item in items {
                                if item.get("type").and_then(Value::as_str) != Some("image") {
                                    continue;
                                }
                                let raw = item.get("data").and_then(Value::as_str).unwrap_or("");
                                let bytes = base64_bytes(raw);
                                if bytes == 0 {
                                    continue;
                                }
                                media.0 += 1;
                                media.1 += bytes;
                                let mime = item
                                    .get("mimeType")
                                    .and_then(Value::as_str)
                                    .unwrap_or("image");
                                let summary =
                                    format!("image attachment\nmime: {mime}\nbytes: {bytes}");
                                let mut part =
                                    Part::new("messages", "media").keep(&summary, keep_text);
                                part.chars = bytes;
                                part.weight = (bytes as f64 / IMAGE_BYTES_PER_TOKEN).max(1.0);
                                part.wire = format!("message[{line}:result]");
                                part.role = "tool".to_owned();
                                part.title = "image attachment".to_owned();
                                part.meta = "image attachment".to_owned();
                                parts.push(part);
                            }
                        }
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    };
    if let Some(path) = path
        && let Ok(file) = fs::File::open(path)
    {
        for (index, line) in BufReader::new(file).lines().enumerate() {
            let Ok(line) = line else { break };
            through += 1;
            if line.trim().is_empty() {
                continue;
            }
            let Ok(entry) = serde_json::from_str::<Value>(&line) else { continue };
            handle(index, &entry);
        }
    }

    let total_weight: f64 = parts.iter().map(|part| part.weight).sum();
    let factor = if measured > 0 && total_weight > 0.0 {
        measured as f64 / total_weight
    } else {
        1.0
    };
    let tokens: Vec<u64> = parts
        .iter()
        .map(|part| (part.weight * factor).round().max(0.0) as u64)
        .collect();

    let mut system_cursor = 0usize;
    let mut tools_cursor = 0usize;
    for (index, part) in parts.iter().enumerate() {
        let target = match part.slot {
            "system" => {
                let entry = prompt_system.get_mut(system_cursor);
                system_cursor += 1;
                entry
            }
            "tools" => {
                let entry = prompt_tools.get_mut(tools_cursor);
                tools_cursor += 1;
                entry
            }
            _ => None,
        };
        if let Some(entry) = target {
            entry["tokens"] = json!(tokens[index]);
        }
    }

    ContextData {
        parts,
        tokens,
        prompt_system,
        prompt_tools,
        steps,
        measured,
        limit,
        last,
        totals,
        misses,
        media,
        model,
        through,
        compacted,
    }
}

fn tool_text(tool: &Value) -> String {
    let name = tool.get("name").and_then(Value::as_str).unwrap_or("tool");
    let description = tool
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    let parameters = tool
        .get("parameters")
        .map(|value| serde_json::to_string_pretty(value).unwrap_or_default())
        .unwrap_or_default();
    format!("=== {name} ===\n{description}\n\n{parameters}")
}

fn bucket_items(data: &ContextData, category: &str) -> (u64, u64, Vec<Value>) {
    let mut count = 0u64;
    let mut tokens = 0u64;
    let mut items = Vec::new();
    for (index, part) in data.parts.iter().enumerate() {
        if part.category != category {
            continue;
        }
        let value = data.tokens[index];
        count += 1;
        tokens += value;
        let mut item = json!({
            "id": format!("{category}-{index}"),
            "label": part.title,
            "tokens": value,
            "chars": part.chars,
            "ref": part.reference,
        });
        if let Some(key) = part.label_key {
            item["labelKey"] = json!(key);
            if let Some(label_count) = part.label_count {
                item["labelCount"] = json!(label_count);
            }
        }
        items.push(item);
    }
    items.sort_by(|a, b| {
        let left = b.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        let right = a.get("tokens").and_then(Value::as_u64).unwrap_or(0);
        left.cmp(&right)
    });
    (count, tokens, items)
}

pub fn usage_json(data: &ContextData, include_text: bool) -> Value {
    const CATS: [&str; 15] = [
        "compaction",
        "codemode",
        "files",
        "shell",
        "agents",
        "media",
        "skills",
        "agents_global",
        "agents_local",
        "mcp",
        "cm_catalog",
        "baseline",
        "reasoning",
        "chat",
        "notices",
    ];
    let mut buckets = Vec::new();
    for category in CATS {
        let (count, tokens, items) = bucket_items(data, category);
        if tokens == 0 && items.is_empty() {
            continue;
        }
        buckets.push(json!({
            "id": category,
            "tokens": tokens,
            "count": count,
            "items": items,
        }));
    }

    let mut system = data.prompt_system.clone();
    for entry in &mut system {
        if !include_text {
            if let Some(object) = entry.as_object_mut() {
                object.remove("text");
            }
        }
    }
    let mut tools = data.prompt_tools.clone();
    for entry in &mut tools {
        if !include_text {
            if let Some(object) = entry.as_object_mut() {
                object.remove("text");
            }
        }
    }

    let mut window = Map::new();
    window.insert("measured".to_owned(), json!(data.measured));
    if let Some(limit) = data.limit {
        window.insert("limit".to_owned(), json!(limit));
    }

    json!({
        "buckets": buckets,
        "prompt": { "system": system, "tools": tools },
        "estimatedTotal": data.tokens.iter().sum::<u64>(),
        "steps": data.steps,
        "window": Value::Object(window),
        "cache": {
            "last": {
                "input": data.last.0,
                "cacheRead": data.last.1,
                "cacheWrite": data.last.2,
            },
            "session": {
                "input": data.totals.0,
                "cacheRead": data.totals.1,
                "cacheWrite": data.totals.2,
            },
            "misses": data.misses,
        },
        "media": { "count": data.media.0, "bytes": data.media.1, "dims": [] },
        "compacted": data.compacted,
        "throughSeq": data.through,
        "model": data.model,
        "source": "pi-session",
    })
}

pub fn raw_json(data: &ContextData, include_text: bool) -> Value {
    let mut offset = 0u64;
    let mut parts = Vec::with_capacity(data.parts.len());
    for (index, part) in data.parts.iter().enumerate() {
        let tokens = data.tokens[index];
        let mut value = json!({
            "index": index,
            "slot": part.slot,
            "wire": part.wire,
            "role": part.role,
            "category": part.category,
            "title": part.title,
            "chars": part.chars,
            "tokens": tokens,
            "offsetTokens": offset,
            "ref": part.reference,
            "meta": part.meta,
        });
        let inline = matches!(part.slot, "system" | "tools") || part.category == "media";
        if include_text && inline {
            if let Some(text) = &part.text {
                value["text"] = json!(text);
            }
        }
        offset += tokens;
        parts.push(value);
    }
    json!({
        "parts": parts,
        "model": data.model,
        "throughSeq": data.through,
        "measuredPrompt": data.measured,
        "source": "pi-session",
    })
}

pub fn response(
    kind: &str,
    path: Option<&Path>,
    limit: Option<u64>,
    flag: impl Fn(&str) -> bool,
) -> Option<Value> {
    match kind {
        "usage" => {
            let include_text = flag("includeText");
            Some(usage_json(&load(path, limit, include_text), include_text))
        }
        "raw" => {
            let include_prompt = flag("includePrompt");
            Some(raw_json(&load(path, limit, include_prompt), include_prompt))
        }
        _ => None,
    }
}
