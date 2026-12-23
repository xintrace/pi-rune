mod extension;
mod schedule;

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use serde_json::{Map, Value, json};

use crate::sessions::Session;

pub use extension::install as install_extension;
pub use schedule::{next_cron_ms, next_every_ms, parse_every_ms, parse_time_ms};

const STATE_FILE: &str = "pi-bridge-automations.json";
static NEXT_ID: AtomicU64 = AtomicU64::new(1);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Trigger {
    At {
        at: String,
        tz: Option<String>,
    },
    Every {
        every: String,
        tz: Option<String>,
    },
    Cron {
        cron: String,
        tz: Option<String>,
    },
    Event {
        server: String,
        event: String,
        args: Option<Map<String, Value>>,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Target {
    Session(String),
    Subagent {
        agent: String,
        model: Option<String>,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub enum Action {
    Prompt { prompt: String, to: Target },
    Code { code: String, args: Option<Value> },
    Shell { command: String },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Status {
    Active,
    Paused,
    Done,
}

impl Status {
    fn as_str(self) -> &'static str {
        match self {
            Self::Active => "active",
            Self::Paused => "paused",
            Self::Done => "done",
        }
    }

    fn parse(raw: &str) -> Option<Self> {
        match raw {
            "active" => Some(Self::Active),
            "paused" => Some(Self::Paused),
            "done" => Some(Self::Done),
            _ => None,
        }
    }
}

#[derive(Clone, Debug)]
pub struct Automation {
    pub id: String,
    pub name: String,
    pub project_id: String,
    pub session_id: Option<String>,
    pub directory: String,
    pub trigger: Trigger,
    pub tz: String,
    pub action: Action,
    pub expires: Option<i64>,
    pub status: Status,
    pub next_due_at: Option<i64>,
    pub run_count: u64,
    pub last_run_at: Option<i64>,
    pub last_outcome: Option<String>,
    pub last_output: Option<String>,
    pub running: bool,
    pub created: i64,
    pub updated: i64,
}

impl Automation {
    pub fn to_json(&self) -> Value {
        json!({
            "id": self.id,
            "name": self.name,
            "projectID": self.project_id,
            "sessionID": self.session_id,
            "directory": self.directory,
            "trigger": trigger_json(&self.trigger),
            "tz": self.tz,
            "action": action_json(&self.action),
            "expires": self.expires,
            "status": self.status.as_str(),
            "nextDueAt": self.next_due_at,
            "runCount": self.run_count,
            "lastRunAt": self.last_run_at,
            "lastOutcome": self.last_outcome,
            "lastOutput": self.last_output,
            "running": self.running,
            "time": { "created": self.created, "updated": self.updated },
        })
    }

    fn from_json(value: &Value) -> Option<Self> {
        let trigger = Trigger::from_json(value.get("trigger")?)?;
        let action = Action::from_json(value.get("action")?)?;
        Some(Self {
            id: text(value, "id")?,
            name: text(value, "name").unwrap_or_else(|| "Automation".to_owned()),
            project_id: text(value, "projectID").unwrap_or_default(),
            session_id: optional_text(value, "sessionID"),
            directory: text(value, "directory").unwrap_or_default(),
            trigger,
            tz: text(value, "tz").unwrap_or_else(|| "UTC".to_owned()),
            action,
            expires: value.get("expires").and_then(Value::as_i64),
            status: value
                .get("status")
                .and_then(Value::as_str)
                .and_then(Status::parse)
                .unwrap_or(Status::Active),
            next_due_at: value.get("nextDueAt").and_then(Value::as_i64),
            run_count: value.get("runCount").and_then(Value::as_u64).unwrap_or(0),
            last_run_at: value.get("lastRunAt").and_then(Value::as_i64),
            last_outcome: optional_text(value, "lastOutcome"),
            last_output: optional_text(value, "lastOutput"),
            running: false,
            created: value
                .pointer("/time/created")
                .and_then(Value::as_i64)
                .unwrap_or(0),
            updated: value
                .pointer("/time/updated")
                .and_then(Value::as_i64)
                .unwrap_or(0),
        })
    }
}

pub struct Store {
    path: PathBuf,
    items: Vec<Automation>,
}

impl Store {
    pub fn load(state_dir: &Path) -> Self {
        let path = state_dir.join(STATE_FILE);
        let items = fs::read(&path)
            .ok()
            .and_then(|bytes| serde_json::from_slice::<Value>(&bytes).ok())
            .and_then(|value| value.as_array().cloned())
            .map(|rows| rows.iter().filter_map(Automation::from_json).collect())
            .unwrap_or_default();
        Self { path, items }
    }

    pub fn list_json(&self) -> Vec<Value> {
        self.items.iter().map(Automation::to_json).collect()
    }

    pub fn create(
        &mut self,
        body: &Value,
        now: i64,
        session: Option<&Session>,
        default_dir: &str,
    ) -> Result<Automation, String> {
        let body = body
            .get("data")
            .filter(|value| value.is_object())
            .unwrap_or(body);
        if !body.is_object() {
            return Err("automation body must be a JSON object".to_owned());
        }
        let mut trigger = Trigger::from_json(body.get("trigger").ok_or("missing trigger")?)
            .ok_or_else(|| "invalid automation trigger".to_owned())?;
        let trigger_tz = trigger_timezone(&trigger).map(str::to_owned);
        let tz = text(body, "tz")
            .filter(|value| !value.trim().is_empty())
            .or(trigger_tz)
            .unwrap_or_else(|| "UTC".to_owned());
        if let Trigger::At { tz: slot, .. }
        | Trigger::Every { tz: slot, .. }
        | Trigger::Cron { tz: slot, .. } = &mut trigger
        {
            *slot = Some(tz.clone());
        }
        let directory = text(body, "directory")
            .filter(|value| !value.trim().is_empty())
            .or_else(|| session.map(|value| value.cwd.clone()))
            .unwrap_or_else(|| default_dir.to_owned());
        let mut action = Action::from_json(body.get("action").ok_or("missing action")?)
            .ok_or_else(|| "invalid automation action".to_owned())?;
        let session_id = optional_text(body, "sessionID")
            .or_else(|| session.map(|value| value.id.clone()))
            .or_else(|| prompt_session(&action).map(str::to_owned));
        if let Action::Prompt {
            to: Target::Session(target),
            ..
        } = &mut action
            && target.trim().is_empty()
        {
            *target = session_id
                .clone()
                .ok_or("prompt automation needs a target session")?;
        }
        validate_action(&action)?;
        let project_id = text(body, "projectID")
            .filter(|value| !value.trim().is_empty())
            .or_else(|| session.map(|value| value.cwd.clone()))
            .unwrap_or_else(|| directory.clone());
        let expires = parse_expires(body.get("expires"), &tz)?;
        if expires.is_some_and(|at| at <= now) {
            return Err("automation expiry must be in the future".to_owned());
        }
        let next_due_at = next_due(&trigger, &tz, now)?;
        let summary = action_summary(&action);
        let name = text(body, "name")
            .filter(|value| !value.trim().is_empty())
            .unwrap_or_else(|| summarize(&summary));
        let seq = NEXT_ID.fetch_add(1, Ordering::Relaxed);
        let row = Automation {
            id: format!("auto_{now}_{seq}"),
            name: name.trim().to_owned(),
            project_id,
            session_id,
            directory,
            trigger,
            tz,
            action,
            expires,
            status: Status::Active,
            next_due_at,
            run_count: 0,
            last_run_at: None,
            last_outcome: None,
            last_output: None,
            running: false,
            created: now,
            updated: now,
        };
        self.items.push(row.clone());
        if let Err(error) = self.persist() {
            self.items.pop();
            return Err(error);
        }
        Ok(row)
    }

    pub fn update(&mut self, id: &str, body: &Value, now: i64) -> Result<Automation, String> {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return Err("automation not found".to_owned());
        };
        let old = self.items[index].clone();
        let mut row = old.clone();
        if let Some(name) = body.get("name").and_then(Value::as_str) {
            if name.trim().is_empty() {
                return Err("automation name cannot be empty".to_owned());
            }
            row.name = name.trim().to_owned();
        }
        if let Some(tz) = body
            .get("tz")
            .and_then(Value::as_str)
            .filter(|value| !value.trim().is_empty())
        {
            row.tz = tz.to_owned();
        }
        if let Some(value) = body.get("trigger") {
            let mut trigger =
                Trigger::from_json(value).ok_or_else(|| "invalid automation trigger".to_owned())?;
            if let Trigger::At { tz: slot, .. }
            | Trigger::Every { tz: slot, .. }
            | Trigger::Cron { tz: slot, .. } = &mut trigger
            {
                *slot = Some(row.tz.clone());
            }
            row.next_due_at = next_due(&trigger, &row.tz, now)?;
            row.trigger = trigger;
        }
        if let Some(value) = body.get("action") {
            let mut action =
                Action::from_json(value).ok_or_else(|| "invalid automation action".to_owned())?;
            if let Action::Prompt {
                to: Target::Session(target),
                ..
            } = &mut action
                && target.trim().is_empty()
            {
                *target = row
                    .session_id
                    .clone()
                    .ok_or("prompt automation needs a target session")?;
            }
            validate_action(&action)?;
            row.action = action;
        }
        if body.get("expires").is_some() {
            let expires = parse_expires(body.get("expires"), &row.tz)?;
            if expires.is_some_and(|at| at <= now) {
                return Err("automation expiry must be in the future".to_owned());
            }
            row.expires = expires;
        }
        row.updated = now;
        self.items[index] = row.clone();
        if let Err(error) = self.persist() {
            self.items[index] = old;
            return Err(error);
        }
        Ok(row)
    }

    pub fn delete(&mut self, id: &str) -> Result<(), String> {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return Err("automation not found".to_owned());
        };
        let old = self.items.remove(index);
        if let Err(error) = self.persist() {
            self.items.insert(index, old);
            return Err(error);
        }
        Ok(())
    }

    pub fn pause(&mut self, id: &str, now: i64) -> Result<Automation, String> {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return Err("automation not found".to_owned());
        };
        let old = self.items[index].clone();
        let row = &mut self.items[index];
        if row.status == Status::Done {
            return Err("automation has already finished".to_owned());
        }
        row.status = Status::Paused;
        row.updated = now;
        let result = row.clone();
        if let Err(error) = self.persist() {
            self.items[index] = old;
            return Err(error);
        }
        Ok(result)
    }

    pub fn resume(&mut self, id: &str, now: i64) -> Result<Automation, String> {
        let Some(index) = self.items.iter().position(|item| item.id == id) else {
            return Err("automation not found".to_owned());
        };
        let old = self.items[index].clone();
        let mut row = old.clone();
        if row.status == Status::Done {
            return Err("automation has already finished".to_owned());
        }
        row.status = Status::Active;
        row.updated = now;
        let due = match &row.trigger {
            Trigger::Every { every, .. } if row.next_due_at.is_none_or(|at| at <= now) => {
                let interval = parse_every_ms(every)
                    .ok_or_else(|| "invalid automation interval".to_owned())?;
                Some(next_every_ms(interval, now))
            }
            Trigger::Cron { cron, .. } if row.next_due_at.is_none_or(|at| at <= now) => {
                Some(next_cron_ms(cron, &row.tz, now)?)
            }
            _ => row.next_due_at,
        };
        row.next_due_at = due;
        self.items[index] = row.clone();
        if let Err(error) = self.persist() {
            self.items[index] = old;
            return Err(error);
        }
        Ok(row)
    }

    pub fn expire_and_due(&mut self, now: i64) -> Vec<String> {
        let mut expired = false;
        let mut due = Vec::new();
        for row in &mut self.items {
            if row.status != Status::Active || row.running {
                continue;
            }
            if row.expires.is_some_and(|at| at <= now) {
                row.status = Status::Done;
                row.next_due_at = None;
                row.last_outcome = Some("expired".to_owned());
                row.updated = now;
                expired = true;
            } else if row.next_due_at.is_some_and(|at| at <= now) {
                due.push(row.id.clone());
            }
        }
        if expired {
            let _ = self.persist();
        }
        due
    }

    pub fn item_mut(&mut self, id: &str) -> Option<&mut Automation> {
        self.items.iter_mut().find(|item| item.id == id)
    }

    pub fn persist(&self) -> Result<(), String> {
        let bytes = serde_json::to_vec_pretty(&self.list_json())
            .map_err(|error| format!("could not encode automations: {error}"))?;
        if let Some(parent) = self.path.parent() {
            fs::create_dir_all(parent)
                .map_err(|error| format!("could not create automation directory: {error}"))?;
        }
        let temporary = self
            .path
            .with_extension(format!("json.tmp-{}", std::process::id()));
        fs::write(&temporary, bytes)
            .map_err(|error| format!("could not save automations: {error}"))?;
        if let Err(error) = fs::rename(&temporary, &self.path) {
            #[cfg(not(windows))]
            return Err(format!("could not replace automation store: {error}"));
            #[cfg(windows)]
            {
                let _ = fs::remove_file(&self.path);
                fs::rename(&temporary, &self.path)
                    .map_err(|replace| format!("could not replace automation store: {replace}"))?;
            }
        }
        Ok(())
    }
}

pub fn next_due(trigger: &Trigger, tz: &str, now: i64) -> Result<Option<i64>, String> {
    match trigger {
        Trigger::At { at, tz: zone } => {
            let at = parse_time_ms(at, zone.as_deref().unwrap_or(tz))
                .ok_or_else(|| format!("invalid automation time: {at}"))?;
            if at <= now {
                return Err("automation time must be in the future".to_owned());
            }
            Ok(Some(at))
        }
        Trigger::Every { every, .. } => {
            let interval = parse_every_ms(every)
                .ok_or_else(|| format!("invalid automation interval: {every}"))?;
            Ok(Some(next_every_ms(interval, now)))
        }
        Trigger::Cron { cron, .. } => next_cron_ms(cron, tz, now).map(Some),
        Trigger::Event { .. } => Ok(None),
    }
}

pub fn next_recurring(trigger: &Trigger, tz: &str, now: i64) -> Result<Option<i64>, String> {
    match trigger {
        Trigger::At { .. } | Trigger::Event { .. } => Ok(None),
        Trigger::Every { every, .. } => {
            let interval = parse_every_ms(every)
                .ok_or_else(|| format!("invalid automation interval: {every}"))?;
            Ok(Some(next_every_ms(interval, now)))
        }
        Trigger::Cron { cron, .. } => next_cron_ms(cron, tz, now).map(Some),
    }
}

pub fn is_one_shot(trigger: &Trigger) -> bool {
    matches!(trigger, Trigger::At { .. })
}

pub fn prompt_session(action: &Action) -> Option<&str> {
    match action {
        Action::Prompt {
            to: Target::Session(id),
            ..
        } => Some(id),
        _ => None,
    }
}

fn trigger_json(trigger: &Trigger) -> Value {
    let mut out = Map::new();
    match trigger {
        Trigger::At { at, tz } => {
            out.insert("type".into(), json!("at"));
            out.insert("at".into(), json!(at));
            insert_tz(&mut out, tz);
        }
        Trigger::Every { every, tz } => {
            out.insert("type".into(), json!("every"));
            out.insert("every".into(), json!(every));
            insert_tz(&mut out, tz);
        }
        Trigger::Cron { cron, tz } => {
            out.insert("type".into(), json!("cron"));
            out.insert("cron".into(), json!(cron));
            insert_tz(&mut out, tz);
        }
        Trigger::Event {
            server,
            event,
            args,
        } => {
            out.insert("type".into(), json!("event"));
            out.insert("server".into(), json!(server));
            out.insert("event".into(), json!(event));
            if let Some(args) = args {
                out.insert("args".into(), Value::Object(args.clone()));
            }
        }
    }
    Value::Object(out)
}

fn insert_tz(out: &mut Map<String, Value>, tz: &Option<String>) {
    if let Some(tz) = tz {
        out.insert("tz".into(), json!(tz));
    }
}

fn action_json(action: &Action) -> Value {
    match action {
        Action::Prompt { prompt, to } => {
            let target = match to {
                Target::Session(id) => json!({ "session": id }),
                Target::Subagent { agent, model } => {
                    let mut out = Map::new();
                    out.insert("subagent".into(), json!(agent));
                    if let Some(model) = model {
                        out.insert("model".into(), json!(model));
                    }
                    Value::Object(out)
                }
            };
            json!({ "type": "prompt", "prompt": prompt, "to": target })
        }
        Action::Code { code, args } => {
            let mut out = Map::new();
            out.insert("type".into(), json!("code"));
            out.insert("code".into(), json!(code));
            if let Some(args) = args {
                out.insert("args".into(), args.clone());
            }
            Value::Object(out)
        }
        Action::Shell { command } => json!({ "type": "shell", "command": command }),
    }
}

impl Trigger {
    fn from_json(value: &Value) -> Option<Self> {
        let tz = value.get("tz").and_then(Value::as_str).map(str::to_owned);
        match value.get("type")?.as_str()? {
            "at" => Some(Self::At {
                at: value.get("at")?.as_str()?.to_owned(),
                tz,
            }),
            "every" => Some(Self::Every {
                every: value.get("every")?.as_str()?.to_owned(),
                tz,
            }),
            "cron" => Some(Self::Cron {
                cron: value.get("cron")?.as_str()?.to_owned(),
                tz,
            }),
            "event" => Some(Self::Event {
                server: value.get("server")?.as_str()?.to_owned(),
                event: value.get("event")?.as_str()?.to_owned(),
                args: value.get("args").and_then(Value::as_object).cloned(),
            }),
            _ => None,
        }
    }
}

impl Action {
    fn from_json(value: &Value) -> Option<Self> {
        match value.get("type")?.as_str()? {
            "prompt" => {
                let target = value.get("to")?;
                let to = if let Some(id) = target.get("session").and_then(Value::as_str) {
                    Target::Session(id.to_owned())
                } else {
                    Target::Subagent {
                        agent: target.get("subagent")?.as_str()?.to_owned(),
                        model: target
                            .get("model")
                            .and_then(Value::as_str)
                            .map(str::to_owned),
                    }
                };
                Some(Self::Prompt {
                    prompt: value.get("prompt")?.as_str()?.to_owned(),
                    to,
                })
            }
            "code" => Some(Self::Code {
                code: value.get("code")?.as_str()?.to_owned(),
                args: value.get("args").filter(|value| !value.is_null()).cloned(),
            }),
            "shell" => Some(Self::Shell {
                command: value.get("command")?.as_str()?.to_owned(),
            }),
            _ => None,
        }
    }
}

fn trigger_timezone(trigger: &Trigger) -> Option<&str> {
    match trigger {
        Trigger::At { tz, .. } | Trigger::Every { tz, .. } | Trigger::Cron { tz, .. } => {
            tz.as_deref()
        }
        Trigger::Event { .. } => None,
    }
}

fn parse_expires(value: Option<&Value>, tz: &str) -> Result<Option<i64>, String> {
    match value {
        None | Some(Value::Null) | Some(Value::Bool(false)) => Ok(None),
        Some(Value::Number(number)) => number
            .as_i64()
            .map(Some)
            .ok_or_else(|| "invalid automation expiry".to_owned()),
        Some(Value::String(raw)) => parse_time_ms(raw, tz)
            .map(Some)
            .ok_or_else(|| format!("invalid automation expiry: {raw}")),
        _ => Err("invalid automation expiry".to_owned()),
    }
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn optional_text(value: &Value, key: &str) -> Option<String> {
    text(value, key).filter(|value| !value.trim().is_empty())
}

fn action_summary(action: &Action) -> String {
    match action {
        Action::Prompt { prompt, .. } => prompt.clone(),
        Action::Code { code, .. } => code.clone(),
        Action::Shell { command } => command.clone(),
    }
}

fn validate_action(action: &Action) -> Result<(), String> {
    match action {
        Action::Prompt { prompt, to } => {
            if prompt.trim().is_empty() {
                return Err("prompt automation needs a prompt".to_owned());
            }
            if matches!(to, Target::Session(id) if id.trim().is_empty()) {
                return Err("prompt automation needs a target session".to_owned());
            }
        }
        Action::Code { code, .. } if code.trim().is_empty() => {
            return Err("code automation needs code".to_owned());
        }
        Action::Shell { command } if command.trim().is_empty() => {
            return Err("shell automation needs a command".to_owned());
        }
        Action::Code { .. } | Action::Shell { .. } => {}
    }
    Ok(())
}

fn summarize(value: &str) -> String {
    let trimmed = value.trim();
    let mut out: String = trimmed.chars().take(48).collect();
    if trimmed.chars().count() > 48 {
        out.push_str("...");
    }
    if out.is_empty() {
        "Automation".to_owned()
    } else {
        out
    }
}
