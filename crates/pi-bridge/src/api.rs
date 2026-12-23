use std::collections::{HashMap, HashSet};
use std::fs;
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::{Duration, Instant};

use serde_json::{Map, Value, json};

use crate::automations::{
    Action as AutomationAction, Automation, Status as AutomationStatus, Store as AutomationStore,
    Target as AutomationTarget, install_extension, is_one_shot, next_recurring,
};
use crate::http::{self, Request};
use crate::pi::{Catalog, Worker, probe_catalog, probe_commands, tokens_from_usage};
use crate::sessions::{self, ModelRef, Session, load_history, now_ms, scan_sessions};

pub fn run(host: &str, port: u16, default_dir: PathBuf) -> std::io::Result<()> {
    let bridge = Bridge::new(host, port, default_dir);
    let address = format!("{host}:{port}");
    let listener = TcpListener::bind(&address)?;
    eprintln!("pi-bridge listening on http://{address}");
    for stream in listener.incoming() {
        let Ok(mut stream) = stream else { continue };
        let bridge = bridge.clone();
        thread::spawn(move || {
            let _ = handle_connection(&bridge, &mut stream);
        });
    }
    Ok(())
}

fn handle_connection(bridge: &Arc<Bridge>, stream: &mut TcpStream) -> std::io::Result<()> {
    let request = match http::read_request(stream) {
        Ok(Some(request)) => request,
        Ok(None) => return Ok(()),
        Err(error) => {
            return http::respond_error(stream, 400, &error.to_string());
        }
    };
    if request.method == "OPTIONS" {
        return http::respond_empty(stream, 204);
    }
    match bridge.route(&request, stream) {
        Ok(()) => Ok(()),
        Err(error) => http::respond_error(stream, 500, &error.to_string()),
    }
}

pub struct Bridge {
    host: String,
    port: u16,
    default_dir: PathBuf,
    inner: Mutex<Inner>,
    subscribers: Mutex<Vec<(u64, mpsc::Sender<String>)>>,
    sub_seq: AtomicU64,
    event_seq: AtomicU64,
    live_seq: AtomicU64,
}

struct Inner {
    sessions: HashMap<String, Session>,
    workers: HashMap<String, Arc<Worker>>,
    live: HashMap<String, LiveState>,
    catalog: Catalog,
    archived: HashSet<String>,
    running: HashSet<String>,
    projects: Vec<String>,
    project_meta: HashMap<String, Value>,
    commands: HashMap<String, Vec<Value>>,
    pending_requests: HashMap<(String, u64), PendingRequest>,
    prompt_ids: HashMap<String, PromptIds>,
    extension_ui: HashMap<(String, String), String>,
    pi_forms: HashMap<(String, String), Value>,
    automations: AutomationStore,
    state_dir: PathBuf,
    last_scan: Instant,
}

enum PendingRequest {
    Command { prompt: bool },
    Compact,
}

#[derive(Default)]
struct LiveState {
    assistant_id: Option<String>,
    last_assistant_id: Option<String>,
    text_counter: u64,
    reasoning_counter: u64,
    text_ord: HashMap<u64, u64>,
    reasoning_ord: HashMap<u64, u64>,
    tools: HashMap<u64, (String, String)>,
    started: i64,
}

/// Maps the client's prompt ids onto the ids Pi writes into its session file, so the same
/// user message keeps one id across the optimistic echo, `session.prompted`, and history pages.
#[derive(Default)]
struct PromptIds {
    pending: Vec<PendingPrompt>,
    entries: HashMap<String, String>,
}

struct PendingPrompt {
    id: String,
    text: String,
    after: usize,
}

impl Inner {
    fn add_project(&mut self, dir: &str) {
        if dir.is_empty() || !Path::new(dir).is_dir() {
            return;
        }
        if !self.projects.iter().any(|existing| existing == dir) {
            self.projects.push(dir.to_owned());
        }
    }

    fn state_path(&self, name: &str) -> PathBuf {
        self.state_dir.join(name)
    }
}

impl Bridge {
    fn new(host: &str, port: u16, default_dir: PathBuf) -> Arc<Self> {
        let sessions_root = sessions::sessions_dir();
        let state_dir = sessions_root
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_else(|| PathBuf::from(std::env::var("HOME").unwrap_or_default()).join(".pi").join("agent"));
        let _ = fs::create_dir_all(&state_dir);
        install_extension(&state_dir);
        let automations = AutomationStore::load(&state_dir);

        let archived: HashSet<String> = read_string_list(&state_dir.join("pi-bridge-archived.json"))
            .into_iter()
            .collect();
        let mut projects = read_string_list(&state_dir.join("pi-bridge-projects.json"));
        let project_meta = read_json_map(&state_dir.join("pi-bridge-project-meta.json"));
        let default_string = default_dir.to_string_lossy().into_owned();
        if !projects.iter().any(|p| p == &default_string) {
            projects.push(default_string.clone());
        }

        let archived_list: Vec<String> = archived.iter().cloned().collect();
        let mut sessions: HashMap<String, Session> = HashMap::new();
        for session in scan_sessions(&sessions_root, &archived_list) {
            let cwd = session.cwd.clone();
            sessions.insert(session.id.clone(), session);
            if !projects.iter().any(|p| p == &cwd) && Path::new(&cwd).is_dir() {
                projects.push(cwd);
            }
        }

        let catalog = probe_catalog(&default_string);

        let bridge = Arc::new(Self {
            host: host.to_owned(),
            port,
            default_dir,
            inner: Mutex::new(Inner {
                sessions,
                workers: HashMap::new(),
                live: HashMap::new(),
                catalog,
                archived,
                running: HashSet::new(),
                projects,
                project_meta,
                commands: HashMap::new(),
                pending_requests: HashMap::new(),
                prompt_ids: HashMap::new(),
                extension_ui: HashMap::new(),
                pi_forms: HashMap::new(),
                automations,
                state_dir,
                last_scan: Instant::now() - Duration::from_secs(10),
            }),
            subscribers: Mutex::new(Vec::new()),
            sub_seq: AtomicU64::new(1),
            event_seq: AtomicU64::new(1),
            live_seq: AtomicU64::new(1),
        });
        let weak = Arc::downgrade(&bridge);
        let _ = thread::Builder::new()
            .name("pi-bridge-automations".to_owned())
            .spawn(move || {
                loop {
                    thread::sleep(Duration::from_secs(1));
                    let Some(bridge) = weak.upgrade() else {
                        break;
                    };
                    bridge.tick_automations();
                }
            });
        bridge
    }

    fn refresh_locked(inner: &mut Inner) {
        if inner.last_scan.elapsed() < Duration::from_secs(2) {
            return;
        }
        inner.last_scan = Instant::now();
        let archived: Vec<String> = inner.archived.iter().cloned().collect();
        let scanned = scan_sessions(&sessions::sessions_dir(), &archived);
        for session in scanned {
            let cwd = session.cwd.clone();
            let running = inner.running.contains(&session.id);
            match inner.sessions.get_mut(&session.id) {
                Some(existing) if running => {
                    if existing.path.is_none() {
                        existing.path = session.path;
                    }
                    existing.title = if session.title == "New session" { existing.title.clone() } else { session.title };
                }
                Some(existing) => {
                    *existing = session;
                }
                None => {
                    inner.sessions.insert(session.id.clone(), session);
                }
            }
            if !inner.projects.iter().any(|p| p == &cwd) && Path::new(&cwd).is_dir() {
                inner.projects.push(cwd);
            }
        }
    }

    fn persist_list(&self, name: &str, values: &[String]) {
        let inner = self.inner.lock().unwrap();
        let path = inner.state_path(name);
        drop(inner);
        if let Ok(text) = serde_json::to_string(values) {
            let _ = fs::write(path, text);
        }
    }

    fn persist_projects(&self) {
        let projects = self.inner.lock().unwrap().projects.clone();
        self.persist_list("pi-bridge-projects.json", &projects);
    }

    fn persist_project_meta(&self) {
        let (meta, path) = {
            let inner = self.inner.lock().unwrap();
            (
                inner.project_meta.clone(),
                inner.state_path("pi-bridge-project-meta.json"),
            )
        };
        if let Ok(text) = serde_json::to_string(&meta) {
            let _ = fs::write(path, text);
        }
    }

    fn persist_archived(&self) {
        let archived: Vec<String> = self.inner.lock().unwrap().archived.iter().cloned().collect();
        self.persist_list("pi-bridge-archived.json", &archived);
    }

    fn broadcast(&self, event_type: &str, data: Value) {
        let seq = self.event_seq.fetch_add(1, Ordering::SeqCst);
        let payload = json!({
            "id": format!("evt_{seq}"),
            "type": event_type,
            "created": now_ms(),
            "data": data,
        })
        .to_string();
        let mut subscribers = self.subscribers.lock().unwrap();
        subscribers.retain(|(_, sender)| sender.send(payload.clone()).is_ok());
    }

    fn remove_subscriber(&self, id: u64) {
        self.subscribers.lock().unwrap().retain(|(sub_id, _)| *sub_id != id);
    }

    fn handle_sse(&self, stream: &mut TcpStream) {
        let (sender, receiver) = mpsc::channel::<String>();
        let id = self.sub_seq.fetch_add(1, Ordering::SeqCst);
        self.subscribers.lock().unwrap().push((id, sender));
        if http::write_sse_headers(stream).is_err() {
            self.remove_subscriber(id);
            return;
        }
        let hello = json!({ "type": "server.connected", "data": {} }).to_string();
        if http::write_sse_frame(stream, &hello).is_err() {
            self.remove_subscriber(id);
            return;
        }
        loop {
            match receiver.recv_timeout(Duration::from_secs(15)) {
                Ok(payload) => {
                    if http::write_sse_frame(stream, &payload).is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Timeout) => {
                    let heartbeat = json!({ "type": "server.heartbeat", "data": {} }).to_string();
                    if http::write_sse_frame(stream, &heartbeat).is_err() {
                        break;
                    }
                }
                Err(mpsc::RecvTimeoutError::Disconnected) => break,
            }
        }
        self.remove_subscriber(id);
    }

    fn ensure_worker(self: &Arc<Self>, session_id: &str) -> Option<Arc<Worker>> {
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(worker) = inner.workers.get(session_id) {
                return Some(worker.clone());
            }
            if !inner.sessions.contains_key(session_id) {
                inner.last_scan = Instant::now() - Duration::from_secs(10);
                Self::refresh_locked(&mut inner);
            }
        }
        let (cwd, path) = {
            let inner = self.inner.lock().unwrap();
            let session = inner.sessions.get(session_id)?;
            (session.cwd.clone(), session.path.clone())
        };
        let owned_id = session_id.to_owned();
        let weak = Arc::downgrade(self);
        let host = if self.host == "0.0.0.0" || self.host == "::" {
            "127.0.0.1"
        } else {
            self.host.as_str()
        };
        let bridge_url = format!("http://{host}:{}", self.port);
        let worker = Worker::spawn_with_env(
            &cwd,
            path.as_deref(),
            if path.is_none() { Some(session_id) } else { None },
            &[("PI_BRIDGE_URL", bridge_url.as_str())],
            move |value| {
                if let Some(bridge) = weak.upgrade() {
                    bridge.handle_pi_line(&owned_id, value);
                }
            },
        )
        .ok()?;
        let worker = Arc::new(worker);
        self.inner
            .lock()
            .unwrap()
            .workers
            .insert(session_id.to_owned(), worker.clone());
        let _ = worker.send("get_state", json!({}));
        Some(worker)
    }

    fn send_tracked(
        &self,
        worker: &Worker,
        session_id: &str,
        kind: PendingRequest,
        command: &str,
        fields: Value,
    ) -> std::io::Result<()> {
        let request_id = worker.reserve_id();
        let key = (session_id.to_owned(), request_id);
        self.inner.lock().unwrap().pending_requests.insert(key.clone(), kind);
        if let Err(error) = worker.send_with_id(request_id, command, fields) {
            let mut inner = self.inner.lock().unwrap();
            inner.pending_requests.remove(&key);
            if inner.running.remove(session_id) {
                drop(inner);
                self.broadcast(
                    "session.execution.failed",
                    json!({ "sessionID": session_id, "error": { "message": error.to_string() } }),
                );
            }
            return Err(error);
        }
        Ok(())
    }

    fn handle_pi_line(self: &Arc<Self>, session_id: &str, value: Value) {
        match value.get("type").and_then(Value::as_str).unwrap_or("") {
            "response" => self.handle_pi_response(session_id, &value),
            _ => self.handle_pi_event(session_id, &value),
        }
    }

    fn handle_pi_response(&self, session_id: &str, value: &Value) {
        let command = value.get("command").and_then(Value::as_str).unwrap_or("");
        let success = value.get("success").and_then(Value::as_bool).unwrap_or(false);
        let request_kind = value
            .get("id")
            .and_then(Value::as_u64)
            .and_then(|id| {
                self.inner
                    .lock()
                    .unwrap()
                    .pending_requests
                    .remove(&(session_id.to_owned(), id))
            });
        if let Some(kind) = request_kind {
            if !success {
                let error = value
                    .get("error")
                    .and_then(Value::as_str)
                    .unwrap_or("Pi command failed");
                if matches!(kind, PendingRequest::Command { .. } | PendingRequest::Compact) {
                    self.finish_execution_failed(session_id, error);
                }
                return;
            }
            if matches!(kind, PendingRequest::Command { prompt: true }) {
                let disposition = value
                    .pointer("/data/disposition")
                    .and_then(Value::as_str)
                    .unwrap_or("handled");
                if disposition == "handled" {
                    self.finish_command_succeeded(session_id);
                }
                return;
            }
            if matches!(kind, PendingRequest::Compact) {
                self.finish_command_succeeded(session_id);
                return;
            }
            if command == "prompt" {
                return;
            }
        }
        if !success {
            let error = value
                .get("error")
                .and_then(Value::as_str)
                .unwrap_or("Pi command failed");
            if command == "prompt" {
                self.finish_execution_failed(session_id, error);
            } else if matches!(command, "set_model" | "set_thinking_level") {
                let worker = self
                    .inner
                    .lock()
                    .unwrap()
                    .workers
                    .get(session_id)
                    .cloned();
                if let Some(worker) = worker {
                    let _ = worker.send("get_state", json!({}));
                }
            }
            return;
        }
        match command {
            "get_state" => {
                let data = value.get("data").cloned().unwrap_or(Value::Null);
                let model = data.get("model").and_then(model_ref_from_pi);
                let thinking = data
                    .get("thinkingLevel")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let file = data
                    .get("sessionFile")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let name = data
                    .get("sessionName")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                {
                    let mut inner = self.inner.lock().unwrap();
                    if let Some(session) = inner.sessions.get_mut(session_id) {
                        if let Some(model) = model {
                            let variant = if thinking.is_empty() {
                                model.variant.clone()
                            } else {
                                thinking.clone()
                            };
                            session.model = Some(ModelRef {
                                id: model.id,
                                provider: model.provider,
                                variant,
                            });
                        }
                        if !thinking.is_empty() {
                            session.thinking = thinking.clone();
                            if let Some(model) = &mut session.model {
                                model.variant = thinking.clone();
                            }
                        }
                        if !file.is_empty() {
                            session.path = Some(PathBuf::from(file));
                        }
                        if !name.is_empty() {
                            session.title = name;
                        }
                        if let Some(model) = &session.model {
                            inner.catalog.current = model.clone();
                        }
                    }
                    if !thinking.is_empty() {
                        inner.catalog.thinking = thinking.clone();
                    }
                }
            }
            "set_model" | "set_thinking_level" => {
                let worker = self
                    .inner
                    .lock()
                    .unwrap()
                    .workers
                    .get(session_id)
                    .cloned();
                if let Some(worker) = worker {
                    let _ = worker.send("get_state", json!({}));
                }
            }
            _ => {}
        }
    }

    fn assistant_message_id(&self, session_id: &str) -> Option<String> {
        let inner = self.inner.lock().unwrap();
        let live = inner.live.get(session_id)?;
        live.assistant_id
            .clone()
            .or_else(|| live.last_assistant_id.clone())
    }

    /// Rewrites Pi's history message ids to the client's prompt ids for prompts sent through
    /// this bridge. Prompts are matched to user entries appended after the prompt's baseline,
    /// in order, so older messages with the same text are never claimed.
    fn resolve_prompt_ids(&self, session_id: &str, messages: &mut [Value]) {
        let mut inner = self.inner.lock().unwrap();
        let Some(ids) = inner.prompt_ids.get_mut(session_id) else { return };
        let mut user_index = 0usize;
        for message in messages.iter_mut() {
            if message.get("type").and_then(Value::as_str) != Some("user") {
                continue;
            }
            let index = user_index;
            user_index += 1;
            let Some(entry_id) = message.get("id").and_then(Value::as_str).map(str::to_owned) else {
                continue;
            };
            if let Some(client_id) = ids.entries.get(&entry_id) {
                message["id"] = Value::String(client_id.clone());
                continue;
            }
            let text = message.get("text").and_then(Value::as_str).unwrap_or("");
            let Some(pos) = ids
                .pending
                .iter()
                .position(|prompt| prompt.after <= index && prompt.text == text)
            else {
                continue;
            };
            let prompt = ids.pending.remove(pos);
            ids.entries.insert(entry_id, prompt.id.clone());
            message["id"] = Value::String(prompt.id);
        }
    }

    fn drop_pending_prompt(&self, session_id: &str, message_id: &str) {
        let mut inner = self.inner.lock().unwrap();
        if let Some(ids) = inner.prompt_ids.get_mut(session_id) {
            ids.pending.retain(|prompt| prompt.id != message_id);
        }
    }

    fn handle_pi_event(self: &Arc<Self>, session_id: &str, value: &Value) {
        let event_type = value.get("type").and_then(Value::as_str).unwrap_or("");
        match event_type {
            "agent_start" => {
                let now = now_ms();
                {
                    let mut inner = self.inner.lock().unwrap();
                    inner.running.insert(session_id.to_owned());
                    if let Some(session) = inner.sessions.get_mut(session_id) {
                        session.updated = now;
                    }
                }
                self.broadcast(
                    "session.execution.started",
                    json!({ "sessionID": session_id, "eventCreated": now }),
                );
            }
            "message_start" => {
                let role = value
                    .pointer("/message/role")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if role == "assistant" {
                    let now = now_ms();
                    let assistant_id = format!(
                        "msg_{}_{}",
                        now,
                        self.live_seq.fetch_add(1, Ordering::SeqCst)
                    );
                    let (model, started) = {
                        let mut inner = self.inner.lock().unwrap();
                        let message_model = value.get("message").and_then(model_ref_from_pi);
                        let session_model = inner
                            .sessions
                            .get(session_id)
                            .and_then(|s| s.model.clone());
                        let model = message_model.or(session_model);
                        let live = inner.live.entry(session_id.to_owned()).or_default();
                        live.assistant_id = Some(assistant_id.clone());
                        live.last_assistant_id = Some(assistant_id.clone());
                        live.text_counter = 0;
                        live.reasoning_counter = 0;
                        live.text_ord.clear();
                        live.reasoning_ord.clear();
                        live.tools.clear();
                        live.started = now;
                        (model, now)
                    };
                    let model_json = model
                        .as_ref()
                        .filter(|m| !m.is_empty())
                        .map(ModelRef::to_json)
                        .unwrap_or(Value::Null);
                    self.broadcast(
                        "session.step.started",
                        json!({
                            "sessionID": session_id,
                            "assistantMessageID": assistant_id,
                            "started": started,
                            "model": model_json,
                        }),
                    );
                }
            }
            "message_update" => self.handle_message_update(session_id, value),
            "message_end" => {
                let role = value
                    .pointer("/message/role")
                    .and_then(Value::as_str)
                    .unwrap_or("");
                if role == "assistant" {
                    self.handle_assistant_end(session_id, value);
                }
            }
            "tool_execution_start" => {
                let call_id = value
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let name = value
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                let input = value.get("args").cloned().unwrap_or_else(|| json!({}));
                if let Some(mid) = self.assistant_message_id(session_id) {
                    self.broadcast(
                        "session.tool.called",
                        json!({
                            "sessionID": session_id,
                            "assistantMessageID": mid,
                            "id": call_id,
                            "name": name,
                            "input": input,
                        }),
                    );
                }
            }
            "tool_execution_update" => {
                let call_id = value
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let text = value
                    .get("partialResult")
                    .map(extract_content_text)
                    .unwrap_or_default();
                if !text.is_empty()
                    && let Some(mid) = self.assistant_message_id(session_id)
                {
                    self.broadcast(
                        "session.tool.progress",
                        json!({
                            "sessionID": session_id,
                            "assistantMessageID": mid,
                            "id": call_id,
                            "metadata": { "output": text },
                        }),
                    );
                }
            }
            "tool_execution_end" => {
                let call_id = value
                    .get("toolCallId")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let is_error = value.get("isError").and_then(Value::as_bool).unwrap_or(false);
                let result = value.get("result").cloned().unwrap_or(Value::Null);
                let content = result
                    .get("content")
                    .cloned()
                    .unwrap_or_else(|| content_from_text(&extract_content_text(&result)));
                let metadata = result.get("details").cloned().unwrap_or(Value::Null);
                let text = extract_content_text(&result);
                if let Some(mid) = self.assistant_message_id(session_id) {
                    if is_error {
                        let message = if text.is_empty() {
                            "Tool failed".to_owned()
                        } else {
                            text.clone()
                        };
                        self.broadcast(
                            "session.tool.failed",
                            json!({
                                "sessionID": session_id,
                                "assistantMessageID": mid,
                                "id": call_id,
                                "content": content,
                                "metadata": metadata,
                                "error": { "message": message },
                            }),
                        );
                    } else {
                        self.broadcast(
                            "session.tool.success",
                            json!({
                                "sessionID": session_id,
                                "assistantMessageID": mid,
                                "id": call_id,
                                "content": content,
                                "metadata": metadata,
                            }),
                        );
                    }
                }
            }
            "agent_settled" => {
                let aborted = value.get("aborted").and_then(Value::as_bool).unwrap_or(false);
                if aborted {
                    self.finish_execution_interrupted(session_id);
                } else {
                    self.finish_execution_succeeded(session_id);
                }
                self.refresh_session_cost(session_id);
            }
            "session_info_changed" => {
                if let Some(name) = value.get("name").and_then(Value::as_str) {
                    let title = if name.trim().is_empty() { "New session".to_owned() } else { name.trim().to_owned() };
                    {
                        let mut inner = self.inner.lock().unwrap();
                        if let Some(session) = inner.sessions.get_mut(session_id) {
                            session.title = title.clone();
                        }
                    }
                    self.broadcast(
                        "session.renamed",
                        json!({ "sessionID": session_id, "title": title }),
                    );
                }
            }
            "thinking_level_changed" => {
                let level = value
                    .get("level")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                if level.is_empty() {
                    return;
                }
                let mut inner = self.inner.lock().unwrap();
                if let Some(session) = inner.sessions.get_mut(session_id) {
                    session.thinking = level.clone();
                    if let Some(model) = &mut session.model {
                        model.variant = level;
                    }
                }
            }
            "extension_ui_request" => {
                self.handle_extension_ui_request(session_id, value);
            }
            _ => {}
        }
    }

    fn handle_extension_ui_request(&self, session_id: &str, value: &Value) {
        let method = value.get("method").and_then(Value::as_str).unwrap_or("");
        let ui_id = value.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        match method {
            "notify" => {
                let message = value.get("message").and_then(Value::as_str).unwrap_or("").trim();
                if message.is_empty() {
                    return;
                }
                let kind = value.get("notifyType").and_then(Value::as_str).unwrap_or("info");
                self.broadcast(
                    "pi.notification",
                    json!({
                        "sessionID": session_id,
                        "id": ui_id,
                        "message": message,
                        "kind": kind,
                    }),
                );
            }
            "select" | "confirm" | "input" | "editor" => {
                let title = value.get("title").and_then(Value::as_str).unwrap_or("").to_owned();
                let mut metadata = json!({ "kind": "pi-extension", "method": method });
                if let Some(timeout) = value.get("timeout").cloned() {
                    metadata["timeout"] = timeout;
                }
                let field = match method {
                    "select" => {
                        let options: Vec<Value> = value
                            .get("options")
                            .and_then(Value::as_array)
                            .into_iter()
                            .flatten()
                            .filter_map(Value::as_str)
                            .map(|label| {
                                json!({
                                    "value": label,
                                    "label": label,
                                    "description": "",
                                })
                            })
                            .collect();
                        json!({
                            "key": "value",
                            "type": "string",
                            "title": title,
                            "description": "",
                            "options": options,
                            "custom": false,
                            "required": true,
                        })
                    }
                    "confirm" => json!({
                        "key": "value",
                        "type": "boolean",
                        "title": title,
                        "description": value.get("message").and_then(Value::as_str).unwrap_or(""),
                        "custom": false,
                        "required": true,
                    }),
                    "input" => json!({
                        "key": "value",
                        "type": "string",
                        "title": title,
                        "description": value.get("placeholder").and_then(Value::as_str).unwrap_or(""),
                        "custom": true,
                        "required": false,
                    }),
                    _ => {
                        let prefill = value.get("prefill").and_then(Value::as_str).unwrap_or("");
                        if !prefill.is_empty() {
                            metadata["piPrefill"] = json!(prefill);
                        }
                        json!({
                            "key": "value",
                            "type": "string",
                            "title": title,
                            "description": "",
                            "custom": true,
                            "required": false,
                        })
                    }
                };
                let data = json!({
                    "sessionID": session_id,
                    "id": ui_id,
                    "title": title,
                    "fields": [field],
                    "metadata": metadata,
                });
                {
                    let mut inner = self.inner.lock().unwrap();
                    inner
                        .extension_ui
                        .insert((session_id.to_owned(), ui_id.clone()), method.to_owned());
                    if !ui_id.is_empty() {
                        inner.pi_forms.insert(
                            (session_id.to_owned(), ui_id.clone()),
                            data.clone(),
                        );
                    }
                }
                self.broadcast("form.created", data);
            }
            "setTitle" => {
                // Pi's `setTitle` names the terminal window (extensions repaint it as a spinner),
                // not the session: a session rename arrives as `session_info_changed`.
            }
            "set_editor_text" => {
                let text = value.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
                self.broadcast(
                    "pi.editor.text",
                    json!({ "sessionID": session_id, "text": text }),
                );
            }
            _ => {}
        }
    }

    fn session_running(&self, session_id: &str) -> bool {
        self.inner.lock().unwrap().running.contains(session_id)
    }

    fn finish_execution_succeeded(&self, session_id: &str) {
        let now = now_ms();
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.running.remove(session_id) {
                return;
            }
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now;
            }
            if let Some(live) = inner.live.get_mut(session_id) {
                live.assistant_id = None;
            }
        }
        self.broadcast(
            "session.execution.succeeded",
            json!({ "sessionID": session_id }),
        );
    }

    fn finish_command_succeeded(&self, session_id: &str) {
        let now = now_ms();
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.running.remove(session_id) {
                return;
            }
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now;
            }
        }
        self.broadcast(
            "session.execution.succeeded",
            json!({ "sessionID": session_id }),
        );
    }

    fn finish_execution_failed(&self, session_id: &str, error: &str) {
        let now = now_ms();
        {
            let mut inner = self.inner.lock().unwrap();
            if !inner.running.remove(session_id) {
                return;
            }
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now;
            }
            if let Some(live) = inner.live.get_mut(session_id) {
                live.assistant_id = None;
            }
        }
        self.broadcast(
            "session.execution.failed",
            json!({ "sessionID": session_id, "error": { "message": error } }),
        );
    }

    fn finish_execution_interrupted(&self, session_id: &str) {
        let now = now_ms();
        {
            let mut inner = self.inner.lock().unwrap();
            inner.running.remove(session_id);
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now;
            }
            if let Some(live) = inner.live.get_mut(session_id) {
                live.assistant_id = None;
            }
        }
        self.broadcast(
            "session.execution.interrupted",
            json!({ "sessionID": session_id, "reason": "user" }),
        );
    }

    fn handle_message_update(&self, session_id: &str, value: &Value) {
        let Some(event) = value.get("assistantMessageEvent") else {
            return;
        };
        let kind = event.get("type").and_then(Value::as_str).unwrap_or("");
        let content_index = event.get("contentIndex").and_then(Value::as_u64).unwrap_or(0);
        let Some(mid) = self.assistant_message_id(session_id) else {
            return;
        };

        let mut inner = self.inner.lock().unwrap();
        let Some(live) = inner.live.get_mut(session_id) else {
            return;
        };

        let (event_type, data) = match kind {
            "text_start" => {
                let ordinal = live.text_counter;
                live.text_counter += 1;
                live.text_ord.insert(content_index, ordinal);
                (
                    "session.text.started",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "ordinal": ordinal,
                    }),
                )
            }
            "text_delta" => {
                let ordinal = match live.text_ord.get(&content_index) {
                    Some(ordinal) => *ordinal,
                    None => {
                        let ordinal = live.text_counter;
                        live.text_counter += 1;
                        live.text_ord.insert(content_index, ordinal);
                        ordinal
                    }
                };
                let delta = event.get("delta").and_then(Value::as_str).unwrap_or("");
                (
                    "session.text.delta",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "ordinal": ordinal,
                        "delta": delta,
                    }),
                )
            }
            "text_end" => {
                let ordinal = match live.text_ord.get(&content_index) {
                    Some(ordinal) => *ordinal,
                    None => {
                        let ordinal = live.text_counter;
                        live.text_counter += 1;
                        live.text_ord.insert(content_index, ordinal);
                        ordinal
                    }
                };
                let text = event.get("content").and_then(Value::as_str).unwrap_or("");
                (
                    "session.text.ended",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "ordinal": ordinal,
                        "text": text,
                        "native": { "phase": "final" },
                    }),
                )
            }
            "thinking_start" => {
                let ordinal = live.reasoning_counter;
                live.reasoning_counter += 1;
                live.reasoning_ord.insert(content_index, ordinal);
                (
                    "session.reasoning.started",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "ordinal": ordinal,
                    }),
                )
            }
            "thinking_delta" => {
                let ordinal = match live.reasoning_ord.get(&content_index) {
                    Some(ordinal) => *ordinal,
                    None => {
                        let ordinal = live.reasoning_counter;
                        live.reasoning_counter += 1;
                        live.reasoning_ord.insert(content_index, ordinal);
                        ordinal
                    }
                };
                let delta = event.get("delta").and_then(Value::as_str).unwrap_or("");
                (
                    "session.reasoning.delta",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "ordinal": ordinal,
                        "delta": delta,
                    }),
                )
            }
            "thinking_end" => {
                let ordinal = match live.reasoning_ord.get(&content_index) {
                    Some(ordinal) => *ordinal,
                    None => {
                        let ordinal = live.reasoning_counter;
                        live.reasoning_counter += 1;
                        live.reasoning_ord.insert(content_index, ordinal);
                        ordinal
                    }
                };
                let text = event.get("content").and_then(Value::as_str).unwrap_or("");
                (
                    "session.reasoning.ended",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "ordinal": ordinal,
                        "text": text,
                    }),
                )
            }
            "toolcall_start" => {
                let id = event
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_owned();
                let name = event
                    .get("toolName")
                    .and_then(Value::as_str)
                    .unwrap_or("tool")
                    .to_owned();
                live.tools.insert(content_index, (id.clone(), name.clone()));
                (
                    "session.tool.input.started",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "id": id,
                        "name": name,
                    }),
                )
            }
            "toolcall_end" => {
                let call = event.get("toolCall").cloned().unwrap_or(Value::Null);
                let id = call
                    .get("id")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| live.tools.get(&content_index).map(|t| t.0.clone()))
                    .unwrap_or_default();
                let name = call
                    .get("name")
                    .and_then(Value::as_str)
                    .map(str::to_owned)
                    .or_else(|| live.tools.get(&content_index).map(|t| t.1.clone()))
                    .unwrap_or_else(|| "tool".to_owned());
                let input = call.get("arguments").cloned().unwrap_or_else(|| json!({}));
                (
                    "session.tool.called",
                    json!({
                        "sessionID": session_id,
                        "assistantMessageID": mid,
                        "id": id,
                        "name": name,
                        "input": input,
                    }),
                )
            }
            _ => return,
        };
        drop(inner);
        self.broadcast(event_type, data);
    }

    fn handle_assistant_end(&self, session_id: &str, value: &Value) {
        let Some(message) = value.get("message") else {
            return;
        };
        let Some(mid) = self.assistant_message_id(session_id) else {
            return;
        };
        let usage = message.get("usage").cloned().unwrap_or_else(|| json!({}));
        let cost = usage
            .pointer("/cost/total")
            .and_then(Value::as_f64)
            .or_else(|| usage.get("cost").and_then(Value::as_f64))
            .unwrap_or(0.0);
        let tokens = tokens_from_usage(&usage);
        let now = now_ms();
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(live) = inner.live.get_mut(session_id) {
                live.assistant_id = None;
            }
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now;
                session.cost += cost;
            }
        }
        let stop_reason = message
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("");
        if stop_reason == "error" {
            let error_message = message
                .get("errorMessage")
                .and_then(Value::as_str)
                .unwrap_or("Pi step failed");
            self.broadcast(
                "session.step.failed",
                json!({
                    "sessionID": session_id,
                    "assistantMessageID": mid,
                    "eventCreated": now,
                    "cost": cost,
                    "tokens": tokens,
                    "files": [],
                    "error": { "message": error_message },
                }),
            );
        } else {
            self.broadcast(
                "session.step.ended",
                json!({
                    "sessionID": session_id,
                    "assistantMessageID": mid,
                    "eventCreated": now,
                    "cost": cost,
                    "tokens": tokens,
                    "files": [],
                }),
            );
        }
    }

    fn refresh_session_cost(&self, session_id: &str) {
        let path = {
            let inner = self.inner.lock().unwrap();
            inner.sessions.get(session_id).and_then(|s| s.path.clone())
        };
        let Some(path) = path else { return };
        let messages = load_history(&path);
        let total: f64 = messages
            .iter()
            .filter_map(|m| m.get("cost").and_then(Value::as_f64))
            .sum();
        let mut inner = self.inner.lock().unwrap();
        if let Some(session) = inner.sessions.get_mut(session_id) {
            session.cost = total;
            session.updated = now_ms();
        }
    }

    fn route(self: &Arc<Self>, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let method = request.method.as_str();
        let path = request.path.as_str();
        let segments: Vec<&str> = path.trim_matches('/').split('/').collect();

        match (method, path) {
            ("GET", "/api/info") => {
                let info = json!({
                    "version": "1.0.0",
                    "piVersion": crate::pi::VERSION.trim(),
                    "pid": std::process::id(),
                    "hostname": std::env::var("HOSTNAME").unwrap_or_else(|_| "localhost".to_owned()),
                    "urls": [format!("http://{}:{}", self.host, self.port)],
                    "paths": { "tmp": std::env::temp_dir().to_string_lossy() },
                    "capabilities": { "persistentPty": false },
                });
                return http::respond_json(stream, 200, &info);
            }
            ("GET", "/api/event") => {
                self.handle_sse(stream);
                return Ok(());
            }
            ("GET", "/api/project") => return self.handle_projects(stream),
            ("PATCH", _) if segments.len() == 3 && segments[0] == "api" && segments[1] == "project" => {
                return self.handle_project_patch(http::percent_decode(segments[2]).as_str(), request, stream);
            }
            ("GET", "/api/location") => return self.handle_location(request, stream),
            ("POST", "/api/location/reload") => {
                return http::respond_json(stream, 200, &json!({ "data": {} }));
            }
            ("GET", "/api/worktree") => return self.handle_worktrees(request, stream),
            ("POST", "/api/worktree") => return self.handle_create_worktree(request, stream),
            ("DELETE", "/api/worktree") => return self.handle_remove_worktree(request, stream),
            ("POST", "/api/worktree/refresh") => {
                return http::respond_json(stream, 200, &json!({ "data": {} }));
            }
            ("GET", "/api/vcs") => return self.handle_vcs(request, stream),
            ("GET", "/api/vcs/branch") => return self.handle_branches(request, stream),
            ("GET", "/api/vcs/diff") => {
                return crate::review::vcs_diff(request, &self.default_dir, stream);
            }
            ("GET", "/api/provider") => {
                let catalog = self.inner.lock().unwrap().catalog.providers_json();
                let value = crate::providers::providers_json(&catalog);
                return http::respond_json(stream, 200, &value);
            }
            ("GET", "/api/integration") => {
                return http::respond_json(stream, 200, &crate::providers::list());
            }
            ("GET", "/api/credential") => {
                return http::respond_json(stream, 200, &json!([]));
            }
            ("GET", "/api/model") => {
                let value = self.inner.lock().unwrap().catalog.models_json();
                return http::respond_json(stream, 200, &value);
            }
            ("GET", "/api/fs/find") => return crate::files::find(request, &self.default_dir, stream),
            ("GET", "/api/agent") => {
                return http::respond_json(stream, 200, &json!([]));
            }
            ("GET", "/api/config") => {
                let directory = request.query.get("location[directory]").map(String::as_str);
                let model = {
                    let inner = self.inner.lock().unwrap();
                    let catalog = &inner.catalog;
                    (!catalog.current.is_empty()).then(|| {
                        json!({
                            "model": catalog.current.id,
                            "providerID": catalog.current.provider,
                            "variant": catalog.thinking,
                        })
                    })
                };
                return http::respond_json(stream, 200, &crate::extensions::config(model, directory));
            }
            ("GET", "/api/plugin") => {
                let directory = request.query.get("location[directory]").map(String::as_str);
                return http::respond_json(stream, 200, &crate::extensions::plugins(directory));
            }
            ("GET", "/api/skill") => {
                let directory = request.query.get("location[directory]").map(String::as_str);
                return http::respond_json(stream, 200, &crate::extensions::skills(directory));
            }
            ("GET", "/api/mcp") => {
                let directory = request.query.get("location[directory]").map(String::as_str);
                return http::respond_json(stream, 200, &crate::extensions::mcps(directory));
            }
            ("POST", "/api/plugin/check") => {
                let directory = request.query.get("location[directory]").map(String::as_str);
                return http::respond_json(stream, 200, &crate::extensions::plugins(directory));
            }
            ("POST", "/api/plugin/update") => {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let targets: Vec<&str> = body
                    .get("targets")
                    .and_then(Value::as_array)
                    .into_iter()
                    .flatten()
                    .filter_map(Value::as_str)
                    .collect();
                let mut command = Command::new(crate::pi::pi_binary());
                command.arg("update");
                command.args(&targets);
                return match command.output() {
                    Ok(output) if output.status.success() => http::respond_empty(stream, 204),
                    Ok(output) => {
                        let detail = String::from_utf8_lossy(&output.stderr);
                        http::respond_error(stream, 500, detail.trim())
                    }
                    Err(error) => http::respond_error(stream, 500, &error.to_string()),
                };
            }
            ("GET", "/api/command") => return self.handle_commands(request, stream),
            ("GET", "/api/config/shell") => {
                return http::respond_json(stream, 200, &json!([]));
            }
            ("GET", "/api/experimental/flag") => {
                return http::respond_json(stream, 200, &json!({ "data": {} }));
            }
            ("GET", "/api/experimental/automation") => {
                return self.handle_automations_list(stream);
            }
            ("POST", "/api/experimental/automation") => {
                return self.handle_automation_create(request, stream);
            }
            ("GET", "/api/experimental/job") => {
                return http::respond_json(stream, 200, &json!({ "data": [] }));
            }
            ("GET", "/api/session") => return self.handle_session_list(request, stream),
            ("POST", "/api/session") => return self.handle_session_create(request, stream),
            ("GET", "/api/session/active") => return self.handle_active_sessions(stream),
            _ => {}
        }

        if segments.len() >= 4
            && segments[0] == "api"
            && segments[1] == "experimental"
            && segments[2] == "automation"
        {
            return self.route_automation(method, &segments[3..], request, stream);
        }

        if segments.len() == 6
            && segments[0] == "api"
            && segments[1] == "experimental"
            && segments[2] == "session"
            && segments[4] == "context"
            && method == "GET"
        {
            let session_id = http::percent_decode(segments[3]);
            return self.handle_context(&session_id, segments[5], request, stream);
        }

        if segments.len() >= 3 && segments[0] == "api" && segments[1] == "session" {
            let session_id = segments[2];
            let tail = &segments[3..];
            return self.route_session(method, session_id, tail, request, stream);
        }

        if segments.len() >= 3 && segments[0] == "api" && segments[1] == "integration" {
            let id = http::percent_decode(segments[2]);
            if segments.len() == 3 && method == "GET" {
                return match crate::providers::find(&id) {
                    Some(integration) => http::respond_json(stream, 200, &json!({ "data": integration })),
                    None => http::respond_error(stream, 404, "unknown integration"),
                };
            }
            if segments.len() == 5 && segments[3] == "connect" && segments[4] == "key" && method == "POST" {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let key = body.get("key").and_then(Value::as_str).unwrap_or("");
                return match crate::providers::connect_key(&id, key) {
                    Ok(()) => {
                        self.refresh_catalog();
                        http::respond_empty(stream, 204)
                    }
                    Err(error) => http::respond_error(stream, 400, &error),
                };
            }
        }

        if segments.len() >= 3 && segments[0] == "api" && segments[1] == "credential" {
            let id = http::percent_decode(segments[2]);
            if segments.len() == 3 && method == "DELETE" {
                return match crate::providers::remove_credential(&id) {
                    Ok(_) => {
                        self.refresh_catalog();
                        http::respond_empty(stream, 204)
                    }
                    Err(error) => http::respond_error(stream, 500, &error),
                };
            }
            if segments.len() == 3 && method == "PATCH" {
                let body: Value = serde_json::from_slice(&request.body).unwrap_or(Value::Null);
                let label = body.get("label").and_then(Value::as_str).unwrap_or("");
                return match crate::providers::rename_credential(&id, label) {
                    Ok(true) => http::respond_empty(stream, 204),
                    Ok(false) => http::respond_error(stream, 404, "unknown credential"),
                    Err(error) => http::respond_error(stream, 400, &error),
                };
            }
            if segments.len() == 4 && segments[3] == "activate" && method == "POST" {
                return if crate::providers::activate_credential(&id) {
                    http::respond_empty(stream, 204)
                } else {
                    http::respond_error(stream, 404, "unknown credential")
                };
            }
        }

        if method == "GET"
            && segments.len() >= 4
            && segments[0] == "api"
            && segments[1] == "fs"
            && segments[2] == "read"
        {
            return crate::review::fs_read(&segments[3..], request, &self.default_dir, stream);
        }

        http::respond_error(stream, 404, &format!("unknown route: {method} {path}"))
    }

    fn refresh_catalog(&self) {
        let cwd = self.default_dir.to_string_lossy().into_owned();
        let refreshed = probe_catalog(&cwd);
        {
            let mut inner = self.inner.lock().unwrap();
            let previous = inner.catalog.current.clone();
            let thinking = inner.catalog.thinking.clone();
            inner.catalog = refreshed;
            if !previous.is_empty() && inner.catalog.find_model(&previous.provider, &previous.id).is_some() {
                let variant = (!thinking.is_empty()).then_some(thinking.as_str()).unwrap_or(&previous.variant);
                inner.catalog.current = ModelRef {
                    variant: variant.to_owned(),
                    ..previous
                };
                inner.catalog.thinking = variant.to_owned();
            }
        }
        self.broadcast("provider.updated", json!({ "eventLocation": {} }));
        self.broadcast("model.updated", json!({ "eventLocation": {} }));
        self.broadcast("credential.updated", json!({ "eventLocation": {} }));
    }

    fn route_session(
        self: &Arc<Self>,
        method: &str,
        session_id: &str,
        tail: &[&str],
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        match (method, tail) {
            ("GET", []) => {
                let value = {
                    let mut inner = self.inner.lock().unwrap();
                    Self::refresh_locked(&mut inner);
                    inner.sessions.get(session_id).map(|s| {
                        s.to_json(inner.running.contains(&s.id))
                    })
                };
                match value {
                    Some(session) => http::respond_json(stream, 200, &json!({ "data": session })),
                    None => http::respond_error(stream, 404, "session not found"),
                }
            }
            ("PATCH", []) => self.handle_session_patch(session_id, request, stream),
            ("DELETE", []) => self.handle_session_delete(session_id, stream),
            ("GET", ["diff"]) => {
                let (path, cwd) = {
                    let inner = self.inner.lock().unwrap();
                    match inner.sessions.get(session_id) {
                        Some(session) => (session.path.clone(), session.cwd.clone()),
                        None => return http::respond_error(stream, 404, "session not found"),
                    }
                };
                return crate::review::session_diff(path.as_deref(), &cwd, request, stream);
            }
            ("GET", ["message"]) => self.handle_messages(session_id, request, stream),
            ("GET", ["message", message_id]) => {
                let path = {
                    let inner = self.inner.lock().unwrap();
                    inner.sessions.get(session_id).and_then(|s| s.path.clone())
                };
                let mut messages = path.map(|p| load_history(&p)).unwrap_or_default();
                self.resolve_prompt_ids(session_id, &mut messages);
                match messages.into_iter().find(|m| {
                    m.get("id").and_then(Value::as_str) == Some(*message_id)
                }) {
                    Some(message) => http::respond_json(stream, 200, &json!({ "data": message })),
                    None => http::respond_error(stream, 404, "message not found"),
                }
            }
            ("POST", ["prompt"]) => self.handle_prompt(session_id, request, stream),
            ("POST", ["model"]) => self.handle_set_model(session_id, request, stream),
            ("POST", ["agent"]) => http::respond_json(stream, 200, &json!({})),
            ("POST", ["interrupt"]) => self.handle_interrupt(session_id, stream),
            ("POST", ["view"]) | ("POST", ["background"]) => {
                http::respond_json(stream, 200, &json!({}))
            }
            ("GET", ["inbox"]) | ("GET", ["permission"]) => {
                http::respond_json(stream, 200, &json!({ "data": [] }))
            }
            ("GET", ["form"]) => {
                let forms: Vec<Value> = self
                    .inner
                    .lock()
                    .unwrap()
                    .pi_forms
                    .iter()
                    .filter(|((sid, _), _)| sid == session_id)
                    .map(|(_, form)| form.clone())
                    .collect();
                http::respond_json(stream, 200, &json!({ "data": forms }))
            }
            ("POST", ["permission", request_id, "reply"]) => {
                self.handle_extension_ui_permission_reply(session_id, request_id, request, stream)
            }
            ("POST", ["form", request_id, "reply"]) => {
                self.handle_extension_ui_form_reply(session_id, request_id, request, stream)
            }
            ("DELETE", ["form", request_id]) => {
                self.handle_extension_ui_cancel(session_id, request_id, stream)
            }
            ("DELETE", ["inbox", _]) => http::respond_json(stream, 200, &json!({})),
            ("PATCH", ["inbox", _]) => http::respond_json(stream, 200, &json!({})),
            ("POST", ["command"]) => self.handle_command(session_id, request, stream),
            ("POST", ["compact"]) => self.handle_compact(session_id, stream),
            ("POST", ["fork"]) => {
                http::respond_error(stream, 501, "not supported by Pi bridge yet")
            }
            _ => http::respond_error(
                stream,
                404,
                &format!("unknown session route: {method} /api/session/{session_id}/{}", tail.join("/")),
            ),
        }
    }

    fn worker_for(&self, session_id: &str) -> Option<Arc<Worker>> {
        self.inner
            .lock()
            .unwrap()
            .workers
            .get(session_id)
            .cloned()
    }

    fn handle_context(
        &self,
        session_id: &str,
        kind: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let (path, limit) = {
            let inner = self.inner.lock().unwrap();
            let Some(session) = inner.sessions.get(session_id) else {
                return http::respond_error(stream, 404, "session not found");
            };
            let limit = session
                .model
                .as_ref()
                .and_then(|model| inner.catalog.find_model(&model.provider, &model.id))
                .and_then(|info| info.context);
            (session.path.clone(), limit)
        };
        let flag = |name: &str| {
            request
                .query
                .get(name)
                .map(|value| value != "false")
                .unwrap_or(false)
        };
        let value = crate::context::response(kind, path.as_deref(), limit, flag);
        match value {
            Some(data) => http::respond_json(stream, 200, &json!({ "data": data })),
            None => http::respond_error(stream, 404, "unknown context route"),
        }
    }

    fn handle_extension_ui_permission_reply(
        self: &Arc<Self>,
        session_id: &str,
        request_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let Some(worker) = self.worker_for(session_id) else {
            return http::respond_error(stream, 404, "session worker not running");
        };
        let body = json_body(request);
        let decision = body
            .get("decision")
            .and_then(Value::as_str)
            .unwrap_or("reject");
        let method = {
            let inner = self.inner.lock().unwrap();
            inner
                .extension_ui
                .get(&(session_id.to_owned(), request_id.to_owned()))
                .cloned()
                .unwrap_or_default()
        };
        let response = if method == "confirm" {
            json!({
                "type": "extension_ui_response",
                "id": request_id,
                "confirmed": matches!(decision, "once" | "always"),
            })
        } else if decision == "reject" {
            json!({
                "type": "extension_ui_response",
                "id": request_id,
                "cancelled": true,
            })
        } else {
            json!({
                "type": "extension_ui_response",
                "id": request_id,
                "value": decision,
            })
        };
        if let Err(error) = worker.send_raw(response) {
            return http::respond_error(stream, 500, &error.to_string());
        }
        self.inner
            .lock()
            .unwrap()
            .extension_ui
            .remove(&(session_id.to_owned(), request_id.to_owned()));
        self.broadcast(
            "permission.replied",
            json!({ "sessionID": session_id, "requestID": request_id, "reply": decision }),
        );
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn handle_extension_ui_form_reply(
        self: &Arc<Self>,
        session_id: &str,
        request_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let Some(worker) = self.worker_for(session_id) else {
            return http::respond_error(stream, 404, "session worker not running");
        };
        let body = json_body(request);
        let answer = body
            .get("answer")
            .ok_or_else(|| std::io::Error::new(std::io::ErrorKind::InvalidInput, "missing form answer"))?;
        let value = answer
            .as_object()
            .and_then(|obj| {
                obj.get("value")
                    .or_else(|| obj.get("text"))
                    .or_else(|| obj.get("selection"))
                    .or_else(|| obj.get("confirmed"))
            })
            .unwrap_or(answer);
        let response = match value {
            Value::Bool(confirmed) => json!({
                "type": "extension_ui_response",
                "id": request_id,
                "confirmed": *confirmed,
            }),
            Value::String(text) => json!({
                "type": "extension_ui_response",
                "id": request_id,
                "value": text,
            }),
            other => json!({
                "type": "extension_ui_response",
                "id": request_id,
                "value": other.as_str().unwrap_or(""),
            }),
        };
        if let Err(error) = worker.send_raw(response) {
            return http::respond_error(stream, 500, &error.to_string());
        }
        self.inner
            .lock()
            .unwrap()
            .extension_ui
            .remove(&(session_id.to_owned(), request_id.to_owned()));
        self.inner
            .lock()
            .unwrap()
            .pi_forms
            .remove(&(session_id.to_owned(), request_id.to_owned()));
        self.broadcast(
            "form.replied",
            json!({ "sessionID": session_id, "id": request_id, "answer": answer }),
        );
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn handle_extension_ui_cancel(
        self: &Arc<Self>,
        session_id: &str,
        request_id: &str,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let Some(worker) = self.worker_for(session_id) else {
            return http::respond_error(stream, 404, "session worker not running");
        };
        let response = json!({
            "type": "extension_ui_response",
            "id": request_id,
            "cancelled": true,
        });
        if let Err(error) = worker.send_raw(response) {
            return http::respond_error(stream, 500, &error.to_string());
        }
        self.inner
            .lock()
            .unwrap()
            .extension_ui
            .remove(&(session_id.to_owned(), request_id.to_owned()));
        self.inner
            .lock()
            .unwrap()
            .pi_forms
            .remove(&(session_id.to_owned(), request_id.to_owned()));
        self.broadcast(
            "form.cancelled",
            json!({ "sessionID": session_id, "id": request_id }),
        );
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn handle_session_list(&self, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let parent = request
            .query
            .get("parentID")
            .map(String::as_str)
            .unwrap_or("null");
        if parent != "null" && !parent.is_empty() {
            return http::respond_json(stream, 200, &json!({ "data": [] }));
        }
        let archived_filter = request.query.get("archived").map(String::as_str);
        let limit = request
            .query
            .get("limit")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(500);
        let data = {
            let mut inner = self.inner.lock().unwrap();
            Self::refresh_locked(&mut inner);
            let mut list: Vec<Session> = inner
                .sessions
                .values()
                .filter(|session| match archived_filter {
                    Some("true") => session.archived,
                    Some("false") | None => !session.archived,
                    _ => true,
                })
                .cloned()
                .collect();
            list.sort_by(|a, b| b.updated.cmp(&a.updated));
            list.into_iter()
                .take(limit)
                .map(|session| {
                    let running = inner.running.contains(&session.id);
                    session.to_json(running)
                })
                .collect::<Vec<Value>>()
        };
        http::respond_json(stream, 200, &json!({ "data": data }))
    }

    fn handle_active_sessions(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let mut data = Map::new();
        for session_id in self.inner.lock().unwrap().running.iter() {
            data.insert(session_id.clone(), json!({ "status": "busy" }));
        }
        http::respond_json(stream, 200, &json!({ "data": data }))
    }

    fn handle_session_create(
        self: &Arc<Self>,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let cwd = body
            .pointer("/location/directory")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        let id = body
            .get("id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| {
                format!(
                    "ses_{}_{}",
                    now_ms(),
                    self.live_seq.fetch_add(1, Ordering::SeqCst)
                )
            });
        let now = now_ms();
        let session_json = {
            let mut inner = self.inner.lock().unwrap();
            let mut model = body.get("model").and_then(parse_model_ref);
            if model.is_none() {
                model = inner.catalog.default_model();
            }
            if let Some(model) = &mut model
                && model.variant.is_empty()
            {
                model.variant = inner.catalog.thinking.clone();
            }
            let thinking = model
                .as_ref()
                .map(|model| model.variant.clone())
                .unwrap_or_default();
            let session = Session {
                id: id.clone(),
                cwd: cwd.clone(),
                path: None,
                title: "New session".to_owned(),
                created: now,
                updated: now,
                model,
                thinking,
                cost: 0.0,
                archived: false,
                started: false,
            };
            inner.sessions.insert(id.clone(), session);
            inner.add_project(&cwd);
            inner.sessions.get(&id).map(|session| session.to_json(false)).unwrap_or(Value::Null)
        };
        self.persist_projects();
        self.broadcast("session.created", session_json.clone());
        if let Some(worker) = self.ensure_worker(&id)
            && let Some(model) = body.get("model").and_then(parse_model_ref)
        {
            let _ = worker.send(
                "set_model",
                json!({ "provider": model.provider, "modelId": model.id }),
            );
            if !model.variant.is_empty() && model.variant != "default" {
                let _ = worker.send("set_thinking_level", json!({ "level": model.variant }));
            }
        }
        http::respond_json(stream, 200, &json!({ "data": session_json }))
    }

    fn handle_session_patch(
        self: &Arc<Self>,
        session_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let mut renamed = None;
        let mut archived_change = None;
        {
            let mut inner = self.inner.lock().unwrap();
            if let Some(title) = body.get("title").and_then(Value::as_str) {
                if let Some(session) = inner.sessions.get_mut(session_id) {
                    session.title = title.to_owned();
                    renamed = Some(title.to_owned());
                }
            }
            if let Some(archived) = body.get("archived").and_then(Value::as_bool) {
                if let Some(session) = inner.sessions.get_mut(session_id) {
                    session.archived = archived;
                }
                if archived {
                    inner.archived.insert(session_id.to_owned());
                } else {
                    inner.archived.remove(session_id);
                }
                archived_change = Some(archived);
            }
        }
        if let Some(title) = renamed {
            if let Some(worker) = self.ensure_worker(session_id) {
                let _ = worker.send("set_session_name", json!({ "name": title }));
            }
            self.broadcast(
                "session.renamed",
                json!({ "sessionID": session_id, "title": title }),
            );
        }
        if let Some(archived) = archived_change {
            self.persist_archived();
            self.broadcast(
                if archived { "session.archived" } else { "session.unarchived" },
                json!({ "sessionID": session_id, "parentID": null }),
            );
        }
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn handle_session_delete(
        &self,
        session_id: &str,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let removed = {
            let mut inner = self.inner.lock().unwrap();
            let session = inner.sessions.remove(session_id);
            if let Some(worker) = inner.workers.remove(session_id) {
                worker.kill();
            }
            inner.live.remove(session_id);
            inner.running.remove(session_id);
            inner.archived.remove(session_id);
            inner
                .extension_ui
                .retain(|(sid, _), _| sid != session_id);
            inner
                .pi_forms
                .retain(|(sid, _), _| sid != session_id);
            inner
                .pending_requests
                .retain(|(sid, _), _| sid != session_id);
            session
        };
        if let Some(session) = removed {
            if let Some(path) = session.path {
                let _ = fs::remove_file(path);
            }
            self.persist_archived();
            self.broadcast(
                "session.deleted",
                json!({ "sessionID": session_id, "parentID": null }),
            );
        }
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn handle_messages(
        &self,
        session_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let path = {
            let inner = self.inner.lock().unwrap();
            inner.sessions.get(session_id).and_then(|session| session.path.clone())
        };
        let mut messages = path.map(|path| load_history(&path)).unwrap_or_default();
        self.resolve_prompt_ids(session_id, &mut messages);
        let order = request.query.get("order").map(String::as_str).unwrap_or("asc");
        let limit = request
            .query
            .get("limit")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(80)
            .max(1);
        let cursor = request
            .query
            .get("cursor")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(0);
        let total = messages.len();
        let (start, end, next) = if order == "desc" {
            let end = total.saturating_sub(cursor);
            let start = end.saturating_sub(limit);
            (start, end, (start > 0).then(|| start.to_string()))
        } else {
            let start = cursor.min(total);
            let end = (start + limit).min(total);
            (start, end, (end < total).then(|| end.to_string()))
        };
        let page = messages[start..end].to_vec();
        http::respond_json(
            stream,
            200,
            &json!({ "data": page, "cursor": { "next": next } }),
        )
    }

    fn handle_automations_list(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let rows = self.inner.lock().unwrap().automations.list_json();
        http::respond_json(stream, 200, &json!({ "data": rows }))
    }

    fn handle_automation_create(
        &self,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let session_id = body
            .get("sessionID")
            .and_then(Value::as_str)
            .or_else(|| body.pointer("/action/to/session").and_then(Value::as_str));
        let session = session_id.and_then(|id| {
            self.inner
                .lock()
                .unwrap()
                .sessions
                .get(id)
                .cloned()
        });
        let default_dir = self.default_dir.to_string_lossy().into_owned();
        let result = {
            let mut inner = self.inner.lock().unwrap();
            inner
                .automations
                .create(&body, now_ms(), session.as_ref(), &default_dir)
        };
        match result {
            Ok(row) => http::respond_json(stream, 201, &json!({ "data": row.to_json() })),
            Err(error) => http::respond_error(stream, 400, &error),
        }
    }

    fn route_automation(
        self: &Arc<Self>,
        method: &str,
        tail: &[&str],
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let id = http::percent_decode(tail[0]);
        if tail.len() == 1 && method == "PATCH" {
            let body = json_body(request);
            let result = self
                .inner
                .lock()
                .unwrap()
                .automations
                .update(&id, &body, now_ms());
            return match result {
                Ok(row) => http::respond_json(stream, 200, &json!({ "data": row.to_json() })),
                Err(error) if error == "automation not found" => {
                    http::respond_error(stream, 404, &error)
                }
                Err(error) => http::respond_error(stream, 400, &error),
            };
        }
        if tail.len() == 1 && method == "DELETE" {
            return match self.inner.lock().unwrap().automations.delete(&id) {
                Ok(()) => http::respond_empty(stream, 204),
                Err(error) if error == "automation not found" => {
                    http::respond_error(stream, 404, &error)
                }
                Err(error) => http::respond_error(stream, 500, &error),
            };
        }
        if tail.len() != 2 || method != "POST" {
            return http::respond_error(stream, 404, "unknown automation route");
        }
        match tail[1] {
            "pause" => {
                let result = self
                    .inner
                    .lock()
                    .unwrap()
                    .automations
                    .pause(&id, now_ms());
                match result {
                    Ok(row) => http::respond_json(stream, 200, &json!({ "data": row.to_json() })),
                    Err(error) if error == "automation not found" => {
                        http::respond_error(stream, 404, &error)
                    }
                    Err(error) => http::respond_error(stream, 409, &error),
                }
            }
            "resume" => {
                let result = self
                    .inner
                    .lock()
                    .unwrap()
                    .automations
                    .resume(&id, now_ms());
                match result {
                    Ok(row) => http::respond_json(stream, 200, &json!({ "data": row.to_json() })),
                    Err(error) if error == "automation not found" => {
                        http::respond_error(stream, 404, &error)
                    }
                    Err(error) => http::respond_error(stream, 400, &error),
                }
            }
            "run" => match self.run_automation_record(&id, false) {
                Ok(row) => http::respond_json(stream, 200, &json!({ "data": row.to_json() })),
                Err((status, error)) => http::respond_error(stream, status, &error),
            },
            _ => http::respond_error(stream, 404, "unknown automation route"),
        }
    }

    fn tick_automations(self: &Arc<Self>) {
        let due = {
            let mut inner = self.inner.lock().unwrap();
            inner.automations.expire_and_due(now_ms())
        };
        for id in due {
            let _ = self.run_automation_record(&id, true);
        }
    }

    fn run_automation_record(
        self: &Arc<Self>,
        id: &str,
        scheduled: bool,
    ) -> Result<Automation, (u16, String)> {
        let now = now_ms();
        let (action, directory, one_shot, current) = {
            let mut inner = self.inner.lock().unwrap();
            let (previous, current, action, directory, one_shot) = {
                let row = inner
                    .automations
                    .item_mut(id)
                    .ok_or_else(|| (404, "automation not found".to_owned()))?;
                if row.running {
                    return Err((409, "automation is already running".to_owned()));
                }
                if scheduled {
                    if row.status != AutomationStatus::Active
                        || row.next_due_at.is_none_or(|at| at > now)
                    {
                        return Err((409, "automation is not due".to_owned()));
                    }
                } else if row.status == AutomationStatus::Done {
                    return Err((409, "automation has already finished".to_owned()));
                }
                let trigger = row.trigger.clone();
                let one_shot = is_one_shot(&trigger);
                let next = if scheduled {
                    next_recurring(&trigger, &row.tz, now)
                        .map_err(|error| (400, error))?
                } else {
                    row.next_due_at
                };
                let action = row.action.clone();
                let directory = row.directory.clone();
                let previous = row.clone();
                row.running = true;
                row.last_run_at = Some(now);
                row.updated = now;
                if scheduled {
                    row.next_due_at = next;
                }
                (previous, row.clone(), action, directory, one_shot)
            };
            if let Err(error) = inner.automations.persist() {
                if let Some(row) = inner.automations.item_mut(id) {
                    *row = previous;
                }
                return Err((500, error));
            }
            (action, directory, one_shot, current)
        };

        match action {
            AutomationAction::Prompt { prompt, to } => {
                let (outcome, output) = match to {
                    AutomationTarget::Session(target) => {
                        match self.send_prompt_internal(&target, prompt, json!([]), None) {
                            Ok(message_id) => (
                                "fired",
                                format!("Sent prompt {message_id} to session {target}"),
                            ),
                            Err(error) => ("failed", error),
                        }
                    }
                    AutomationTarget::Subagent { agent, .. } => (
                        "failed",
                        format!("Subagent automation target `{agent}` is not supported by pi-bridge"),
                    ),
                };
                self.finish_automation(id, &outcome, output, one_shot, scheduled, now)
                    .ok_or_else(|| (404, "automation not found".to_owned()))
            }
            AutomationAction::Code { .. } => {
                let row = self
                    .finish_automation(
                        id,
                        "failed",
                        "Code automations are not supported by pi-bridge".to_owned(),
                        one_shot,
                        scheduled,
                        now,
                    )
                    .ok_or_else(|| (404, "automation not found".to_owned()))?;
                Ok(row)
            }
            AutomationAction::Shell { command } => {
                let weak = Arc::downgrade(self);
                let owned_id = id.to_owned();
                let spawned = thread::Builder::new()
                    .name("pi-bridge-automation-shell".to_owned())
                    .spawn(move || {
                        let (outcome, output) = run_shell_command(&command, &directory);
                        if let Some(bridge) = weak.upgrade() {
                            let _ = bridge.finish_automation(
                                &owned_id,
                                &outcome,
                                output,
                                one_shot,
                                scheduled,
                                now_ms(),
                            );
                        }
                    });
                if let Err(error) = spawned {
                    return self
                        .finish_automation(
                            id,
                            "failed",
                            error.to_string(),
                            one_shot,
                            scheduled,
                            now,
                        )
                        .ok_or_else(|| (404, "automation not found".to_owned()));
                }
                Ok(current)
            }
        }
    }

    fn finish_automation(
        &self,
        id: &str,
        outcome: &str,
        output: String,
        one_shot: bool,
        scheduled: bool,
        finished_at: i64,
    ) -> Option<Automation> {
        let mut inner = self.inner.lock().unwrap();
        let row = inner.automations.item_mut(id)?;
        row.running = false;
        row.run_count = row.run_count.saturating_add(1);
        row.last_outcome = Some(outcome.to_owned());
        row.last_output = Some(truncate_output(&output));
        row.updated = finished_at;
        if one_shot && scheduled {
            if outcome == "failed" {
                row.status = AutomationStatus::Paused;
                row.next_due_at = Some(finished_at);
            } else {
                row.status = AutomationStatus::Done;
                row.next_due_at = None;
            }
        }
        let result = row.clone();
        let _ = inner.automations.persist();
        Some(result)
    }

    fn handle_prompt(
        self: &Arc<Self>,
        session_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let text = body.get("text").and_then(Value::as_str).unwrap_or("").to_owned();
        let files = body.get("files").cloned().unwrap_or_else(|| json!([]));
        if let Some(model) = body.get("model").and_then(parse_model_ref) {
            self.apply_model_switch(session_id, &model);
        }
        let requested_id = body
            .get("id")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned);
        match self.send_prompt_internal(session_id, text, files, requested_id) {
            Ok(message_id) => {
                http::respond_json(stream, 200, &json!({ "data": { "id": message_id } }))
            }
            Err(error) => http::respond_error(stream, 500, &error),
        }
    }

    fn send_prompt_internal(
        self: &Arc<Self>,
        session_id: &str,
        text: String,
        files: Value,
        requested_id: Option<String>,
    ) -> Result<String, String> {
        let message_id = requested_id.unwrap_or_else(|| {
            format!(
                "msg_{}_{}",
                now_ms(),
                self.live_seq.fetch_add(1, Ordering::SeqCst)
            )
        });
        let path = {
            let inner = self.inner.lock().unwrap();
            inner.sessions.get(session_id).and_then(|session| session.path.clone())
        };
        let baseline = path
            .as_deref()
            .map(|path| {
                load_history(path)
                    .iter()
                    .filter(|message| message.get("type").and_then(Value::as_str) == Some("user"))
                    .count()
            })
            .unwrap_or(0);
        self.inner
            .lock()
            .unwrap()
            .prompt_ids
            .entry(session_id.to_owned())
            .or_default()
            .pending
            .push(PendingPrompt {
                id: message_id.clone(),
                text: text.clone(),
                after: baseline,
            });
        let now = now_ms();
        self.broadcast(
            "session.prompted",
            json!({
                "sessionID": session_id,
                "messageID": message_id,
                "text": text,
                "files": files,
                "time": { "created": now },
            }),
        );
        let was_running = {
            let mut inner = self.inner.lock().unwrap();
            let running = inner.running.contains(session_id);
            inner.running.insert(session_id.to_owned());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now;
                session.started = true;
            }
            running
        };
        let Some(worker) = self.ensure_worker(session_id) else {
            self.drop_pending_prompt(session_id, &message_id);
            self.inner.lock().unwrap().running.remove(session_id);
            return Err("failed to start pi worker".to_owned());
        };
        let mut command = json!({ "message": text });
        if was_running {
            command["streamingBehavior"] = json!("followUp");
        }
        if let Err(error) = worker.send("prompt", command) {
            self.drop_pending_prompt(session_id, &message_id);
            self.inner.lock().unwrap().running.remove(session_id);
            return Err(error.to_string());
        }
        Ok(message_id)
    }

    fn handle_commands(&self, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let directory = request
            .query
            .get("location[directory]")
            .map(|value| value.trim())
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        let cached = self.inner.lock().unwrap().commands.get(&directory).cloned();
        let commands = cached.unwrap_or_else(|| {
            let commands = probe_commands(&directory);
            self.inner
                .lock()
                .unwrap()
                .commands
                .insert(directory, commands.clone());
            commands
        });
        http::respond_json(stream, 200, &json!({ "data": commands }))
    }

    fn handle_command(
        self: &Arc<Self>,
        session_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let name = body
            .get("name")
            .and_then(Value::as_str)
            .map(str::trim)
            .map(|name| name.trim_start_matches('/'))
            .filter(|name| !name.is_empty());
        let Some(name) = name else {
            return http::respond_error(stream, 400, "missing command name");
        };
        let args = body.get("text").and_then(Value::as_str).unwrap_or("").trim();
        if !self
            .inner
            .lock()
            .unwrap()
            .sessions
            .contains_key(session_id)
        {
            return http::respond_error(stream, 404, "session not found");
        }
        let message = if args.is_empty() { format!("/{name}") } else { format!("/{name} {args}") };
        let Some(worker) = self.ensure_worker(session_id) else {
            return http::respond_error(stream, 500, "failed to start pi worker");
        };
        let was_running = {
            let mut inner = self.inner.lock().unwrap();
            let running = inner.running.contains(session_id);
            inner.running.insert(session_id.to_owned());
            if let Some(session) = inner.sessions.get_mut(session_id) {
                session.updated = now_ms();
            }
            running
        };
        let mut fields = json!({ "message": message });
        if was_running {
            fields["streamingBehavior"] = json!("followUp");
        }
        self.send_tracked(
            &worker,
            session_id,
            PendingRequest::Command { prompt: true },
            "prompt",
            fields,
        )?;
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn handle_compact(
        self: &Arc<Self>,
        session_id: &str,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        if !self
            .inner
            .lock()
            .unwrap()
            .sessions
            .contains_key(session_id)
        {
            return http::respond_error(stream, 404, "session not found");
        }
        let Some(worker) = self.ensure_worker(session_id) else {
            return http::respond_error(stream, 500, "failed to start pi worker");
        };
        self.inner
            .lock()
            .unwrap()
            .running
            .insert(session_id.to_owned());
        self.send_tracked(
            &worker,
            session_id,
            PendingRequest::Compact,
            "compact",
            json!({}),
        )?;
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }

    fn apply_model_switch(self: &Arc<Self>, session_id: &str, model: &ModelRef) {
        let (changed, announce) = {
            let mut inner = self.inner.lock().unwrap();
            let mut changed = false;
            let mut started = false;
            if let Some(session) = inner.sessions.get_mut(session_id)
                && session.model.as_ref() != Some(model)
            {
                session.model = Some(model.clone());
                if !model.variant.is_empty() {
                    session.thinking = model.variant.clone();
                }
                changed = true;
                started = session.started;
            }
            if changed {
                inner.catalog.current = model.clone();
                if !model.variant.is_empty() {
                    inner.catalog.thinking = model.variant.clone();
                }
            }
            (changed, started)
        };
        if !changed {
            return;
        }
        if announce {
            self.broadcast(
                "session.model.selected",
                json!({ "sessionID": session_id, "model": model.to_json() }),
            );
        }
        if let Some(worker) = self.ensure_worker(session_id) {
            let _ = worker.send(
                "set_model",
                json!({ "provider": model.provider, "modelId": model.id }),
            );
            if !model.variant.is_empty() && model.variant != "default" {
                let _ = worker.send("set_thinking_level", json!({ "level": model.variant }));
            }
        }
    }

    fn handle_set_model(
        self: &Arc<Self>,
        session_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        if let Some(model) = body.get("model").and_then(parse_model_ref) {
            self.apply_model_switch(session_id, &model);
        }
        http::respond_json(stream, 200, &json!({}))
    }

    fn handle_interrupt(
        &self,
        session_id: &str,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let worker = self
            .inner
            .lock()
            .unwrap()
            .workers
            .get(session_id)
            .cloned();
        let interrupted = if let Some(worker) = worker {
            worker.send("abort", json!({})).is_ok()
        } else {
            false
        };
        http::respond_json(stream, 200, &json!({ "interrupted": interrupted }))
    }

    fn handle_projects(&self, stream: &mut TcpStream) -> std::io::Result<()> {
        let projects = {
            let mut inner = self.inner.lock().unwrap();
            Self::refresh_locked(&mut inner);
            let mut rows: Vec<(i64, Value)> = inner
                .projects
                .clone()
                .into_iter()
                .filter(|dir| Path::new(dir).is_dir())
                .map(|dir| {
                    let active = inner
                        .sessions
                        .values()
                        .filter(|session| session.cwd == dir)
                        .map(|session| session.updated)
                        .max()
                        .unwrap_or(0);
                    let meta = inner.project_meta.get(&dir);
                    (active, project_json(&dir, active, meta))
                })
                .collect();
            rows.sort_by(|a, b| b.0.cmp(&a.0));
            rows.into_iter().map(|(_, value)| value).collect::<Vec<Value>>()
        };
        http::respond_json(stream, 200, &Value::Array(projects))
    }

    fn handle_project_patch(
        &self,
        project_id: &str,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let Ok(body) = serde_json::from_slice::<Value>(&request.body) else {
            return http::respond_error(stream, 400, "invalid JSON");
        };
        if !Path::new(project_id).is_dir() {
            return http::respond_error(stream, 404, "project not found");
        }
        {
            let mut inner = self.inner.lock().unwrap();
            inner.add_project(project_id);
            let meta = inner
                .project_meta
                .entry(project_id.to_owned())
                .or_insert_with(|| json!({}));
            if !meta.is_object() {
                *meta = json!({});
            }
            let meta = meta.as_object_mut().unwrap();
            if let Some(name) = body.get("name").and_then(Value::as_str) {
                meta.insert("name".to_owned(), Value::String(name.trim().to_owned()));
            }
            if let Some(start) = body
                .get("commands")
                .and_then(|value| value.get("start"))
                .and_then(Value::as_str)
            {
                let commands = meta
                    .entry("commands")
                    .or_insert_with(|| json!({}));
                if !commands.is_object() {
                    *commands = json!({});
                }
                commands
                    .as_object_mut()
                    .unwrap()
                    .insert("start".to_owned(), Value::String(start.to_owned()));
            }
            if body.get("icon").and_then(Value::as_object).is_some() {
                let icon = meta
                    .entry("icon")
                    .or_insert_with(|| json!({}));
                if !icon.is_object() {
                    *icon = json!({});
                }
                let icon = icon.as_object_mut().unwrap();
                for key in ["color", "override"] {
                    if let Some(value) = body
                        .get("icon")
                        .and_then(|value| value.get(key))
                        .and_then(Value::as_str)
                    {
                        icon.insert(key.to_owned(), Value::String(value.to_owned()));
                    }
                }
            }
        }
        self.persist_projects();
        self.persist_project_meta();
        let project = {
            let inner = self.inner.lock().unwrap();
            let active = inner
                .sessions
                .values()
                .filter(|session| session.cwd == project_id)
                .map(|session| session.updated)
                .max()
                .unwrap_or(0);
            project_json(
                project_id,
                active,
                inner.project_meta.get(project_id),
            )
        };
        self.broadcast("project.updated", project.clone());
        http::respond_json(stream, 200, &project)
    }

    fn handle_location(&self, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let directory = request
            .query
            .get("location[directory]")
            .cloned()
            .filter(|value| !value.is_empty())
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        {
            let mut inner = self.inner.lock().unwrap();
            inner.add_project(&directory);
        }
        self.persist_projects();
        let vcs = if is_git(&directory) { "git" } else { "" };
        http::respond_json(
            stream,
            200,
            &json!({
                "directory": directory,
                "project": {
                    "id": directory,
                    "directory": directory,
                    "canonical": directory,
                    "vcs": vcs,
                },
            }),
        )
    }

    fn handle_vcs(&self, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let directory = request
            .query
            .get("location[directory]")
            .cloned()
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        if !is_git(&directory) {
            return http::respond_json(
                stream,
                200,
                &json!({ "branch": { "current": "", "default": "" }, "provider": null }),
            );
        }
        http::respond_json(
            stream,
            200,
            &json!({
                "branch": {
                    "current": current_branch(&directory),
                    "default": default_branch(&directory),
                },
                "provider": "git",
            }),
        )
    }

    fn handle_branches(&self, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let directory = request
            .query
            .get("location[directory]")
            .cloned()
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        let search = request
            .query
            .get("search")
            .cloned()
            .unwrap_or_default();
        let limit = request
            .query
            .get("limit")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or(50);
        let mut branches = list_branches(&directory, &search);
        branches.truncate(limit);
        http::respond_json(stream, 200, &json!(branches))
    }

    fn handle_worktrees(&self, request: &Request, stream: &mut TcpStream) -> std::io::Result<()> {
        let project = request
            .query
            .get("projectID")
            .cloned()
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        let root = fs::canonicalize(&project)
            .map(|path| path.to_string_lossy().into_owned())
            .unwrap_or_else(|_| project.clone());
        let mut rows = Vec::new();
        if let Some(output) = git_output(&project, &["worktree", "list", "--porcelain"]) {
            for line in output.lines() {
                let Some(dir) = line.strip_prefix("worktree ") else {
                    continue;
                };
                let canonical = fs::canonicalize(dir)
                    .map(|path| path.to_string_lossy().into_owned())
                    .unwrap_or_else(|_| dir.to_owned());
                if canonical == root {
                    continue;
                }
                let managed = dir.contains("/.pi/agent/worktrees/");
                let mut row = json!({ "directory": dir });
                if managed {
                    row["strategy"] = json!("pi-bridge");
                }
                rows.push(row);
            }
        }
        http::respond_json(stream, 200, &json!({ "data": rows }))
    }

    fn handle_create_worktree(
        &self,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let project = body
            .get("projectID")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| self.default_dir.to_string_lossy().into_owned());
        let from = body
            .get("from")
            .and_then(Value::as_str)
            .filter(|value| !value.is_empty())
            .map(str::to_owned)
            .unwrap_or_else(|| project.clone());
        let branch = body
            .get("branch")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
            .map(str::to_owned);
        let name = branch.clone().unwrap_or_else(|| {
            format!("worktree-{}", now_ms())
        });
        let safe_name: String = name
            .chars()
            .map(|ch| if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') { ch } else { '-' })
            .collect();
        let project_name = Path::new(&project)
            .file_name()
            .and_then(|value| value.to_str())
            .unwrap_or("project");
        let home = std::env::var("HOME").unwrap_or_default();
        let dir = PathBuf::from(home)
            .join(".pi")
            .join("agent")
            .join("worktrees")
            .join(project_name)
            .join(&safe_name);
        if let Some(parent) = dir.parent() {
            let _ = fs::create_dir_all(parent);
        }
        let dir_string = dir.to_string_lossy().into_owned();
        if !Path::new(&dir_string).exists() {
            let result = if let Some(branch) = &branch {
                let local = git_output(
                    &from,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{branch}")],
                )
                .is_some();
                let remote = git_output(
                    &from,
                    &["rev-parse", "--verify", "--quiet", &format!("refs/remotes/origin/{branch}")],
                )
                .is_some();
                if local {
                    git_status(&from, &["worktree", "add", &dir_string, branch])
                } else if remote {
                    git_status(
                        &from,
                        &["worktree", "add", "--track", "-b", branch, &dir_string, &format!("origin/{branch}")],
                    )
                } else {
                    git_status(&from, &["worktree", "add", "-b", branch, &dir_string])
                }
            } else {
                git_status(&from, &["worktree", "add", "--detach", &dir_string, "HEAD"])
            };
            if let Err(error) = result {
                return http::respond_error(stream, 500, &error);
            }
        }
        http::respond_json(stream, 200, &json!({ "data": { "directory": dir_string } }))
    }

    fn handle_remove_worktree(
        &self,
        request: &Request,
        stream: &mut TcpStream,
    ) -> std::io::Result<()> {
        let body = json_body(request);
        let project = body
            .get("projectID")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        let directory = body
            .get("directory")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned();
        if !project.is_empty() && !directory.is_empty() {
            let _ = git_status(&project, &["worktree", "remove", "--force", &directory]);
        }
        http::respond_json(stream, 200, &json!({ "data": {} }))
    }
}

fn json_body(request: &Request) -> Value {
    serde_json::from_slice(&request.body).unwrap_or(Value::Null)
}

fn read_string_list(path: &Path) -> Vec<String> {
    let Ok(bytes) = fs::read(path) else {
        return Vec::new();
    };
    serde_json::from_slice::<Vec<String>>(&bytes).unwrap_or_default()
}

fn read_json_map(path: &Path) -> HashMap<String, Value> {
    let Ok(bytes) = fs::read(path) else {
        return HashMap::new();
    };
    serde_json::from_slice::<HashMap<String, Value>>(&bytes).unwrap_or_default()
}

fn parse_model_ref(value: &Value) -> Option<ModelRef> {
    let id = value.get("id").and_then(Value::as_str).filter(|value| !value.is_empty())?;
    let provider = value
        .get("providerID")
        .and_then(Value::as_str)
        .or_else(|| value.get("provider").and_then(Value::as_str))
        .filter(|value| !value.is_empty())?;
    let variant = value
        .get("variant")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    Some(ModelRef {
        id: id.to_owned(),
        provider: provider.to_owned(),
        variant,
    })
}

fn model_ref_from_pi(value: &Value) -> Option<ModelRef> {
    let id = value.get("id").and_then(Value::as_str).filter(|value| !value.is_empty())?;
    let provider = value
        .get("provider")
        .and_then(Value::as_str)
        .or_else(|| value.get("providerID").and_then(Value::as_str))
        .filter(|value| !value.is_empty())?;
    Some(ModelRef {
        id: id.to_owned(),
        provider: provider.to_owned(),
        variant: String::new(),
    })
}

fn extract_content_text(value: &Value) -> String {
    match value {
        Value::String(text) => text.clone(),
        Value::Array(items) => items
            .iter()
            .filter_map(|item| item.get("text").and_then(Value::as_str))
            .collect::<Vec<&str>>()
            .join("\n"),
        Value::Object(object) => object
            .get("content")
            .map(extract_content_text)
            .unwrap_or_default(),
        _ => String::new(),
    }
}

fn content_from_text(text: &str) -> Value {
    if text.is_empty() {
        json!([])
    } else {
        json!([{ "type": "text", "text": text }])
    }
}

fn is_git(directory: &str) -> bool {
    git_output(directory, &["rev-parse", "--is-inside-work-tree"])
        .is_some_and(|value| value.trim() == "true")
}

fn git_output(directory: &str, args: &[&str]) -> Option<String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .output()
        .ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn git_status(directory: &str, args: &[&str]) -> Result<(), String> {
    let output = Command::new("git")
        .arg("-C")
        .arg(directory)
        .args(args)
        .output()
        .map_err(|error| error.to_string())?;
    if output.status.success() {
        Ok(())
    } else {
        Err(String::from_utf8_lossy(&output.stderr).trim().to_owned())
    }
}

fn run_shell_command(command: &str, directory: &str) -> (String, String) {
    #[cfg(windows)]
    let mut child = {
        let mut process = Command::new("cmd");
        process.arg("/C").arg(command);
        process
    };
    #[cfg(not(windows))]
    let mut child = {
        let mut process = Command::new("sh");
        process.arg("-c").arg(command);
        process
    };
    if Path::new(directory).is_dir() {
        child.current_dir(directory);
    }
    match child.output() {
        Ok(output) => {
            let mut parts = Vec::new();
            let stdout = String::from_utf8_lossy(&output.stdout);
            let stderr = String::from_utf8_lossy(&output.stderr);
            if !stdout.trim().is_empty() {
                parts.push(stdout.trim().to_owned());
            }
            if !stderr.trim().is_empty() {
                parts.push(stderr.trim().to_owned());
            }
            let text = if parts.is_empty() {
                if output.status.success() {
                    "Command completed successfully".to_owned()
                } else {
                    format!("Command failed with status {}", output.status)
                }
            } else {
                parts.join("\n")
            };
            let outcome = if output.status.success() { "fired" } else { "failed" };
            (outcome.to_owned(), text)
        }
        Err(error) => ("failed".to_owned(), error.to_string()),
    }
}

fn truncate_output(output: &str) -> String {
    const LIMIT: usize = 2_000;
    let output = output.trim();
    if output.chars().count() <= LIMIT {
        return output.to_owned();
    }
    let tail: String = output.chars().skip(output.chars().count() - LIMIT).collect();
    format!("...{tail}")
}

fn current_branch(directory: &str) -> String {
    git_output(directory, &["rev-parse", "--abbrev-ref", "HEAD"])
        .map(|value| value.trim().to_owned())
        .filter(|value| !value.is_empty() && value != "HEAD")
        .unwrap_or_default()
}

pub(crate) fn default_branch(directory: &str) -> String {
    if let Some(value) = git_output(
        directory,
        &["symbolic-ref", "--short", "refs/remotes/origin/HEAD"],
    ) {
        let value = value.trim();
        if let Some(branch) = value.strip_prefix("origin/") {
            return branch.to_owned();
        }
        if !value.is_empty() {
            return value.to_owned();
        }
    }
    for candidate in ["main", "master"] {
        if git_output(
            directory,
            &["rev-parse", "--verify", "--quiet", &format!("refs/heads/{candidate}")],
        )
        .is_some()
        {
            return candidate.to_owned();
        }
    }
    String::new()
}

fn list_branches(directory: &str, search: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    if let Some(text) = git_output(
        directory,
        &["for-each-ref", "--format=%(refname:short)", "refs/heads", "refs/remotes"],
    ) {
        for line in text.lines() {
            let name = line.trim();
            if name.is_empty() || name == "HEAD" || name.ends_with("/HEAD") {
                continue;
            }
            let name = name.strip_prefix("origin/").unwrap_or(name);
            if !out.iter().any(|existing| existing == name) {
                out.push(name.to_owned());
            }
        }
    }
    let needle = search.to_ascii_lowercase();
    if !needle.is_empty() {
        out.retain(|name| name.to_ascii_lowercase().contains(&needle));
    }
    out.sort();
    out
}

fn project_json(directory: &str, active: i64, meta: Option<&Value>) -> Value {
    let fallback = Path::new(directory)
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or(directory);
    let name = meta
        .and_then(|value| value.get("name"))
        .and_then(Value::as_str)
        .filter(|value| !value.is_empty())
        .unwrap_or(fallback);
    let start = meta
        .and_then(|value| value.get("commands"))
        .and_then(|value| value.get("start"))
        .and_then(Value::as_str)
        .unwrap_or("");
    let icon = meta
        .and_then(|value| value.get("icon"))
        .cloned()
        .unwrap_or_else(|| json!({}));
    let vcs = if is_git(directory) { "git" } else { "" };
    json!({
        "id": directory,
        "canonical": directory,
        "worktree": directory,
        "vcs": vcs,
        "name": name,
        "commands": { "start": start },
        "sandboxes": [],
        "time": { "active": active, "updated": active },
        "icon": icon,
    })
}
