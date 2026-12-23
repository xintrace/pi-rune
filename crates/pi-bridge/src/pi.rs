use std::collections::HashSet;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread;
use std::time::Duration;

use serde_json::{Value, json};

use crate::sessions::ModelRef;

pub const VERSION: &str = include_str!("../../../PI_VERSION");

#[derive(Clone, Debug)]
pub struct ModelInfo {
    pub id: String,
    pub provider: String,
    pub name: String,
    pub variants: Vec<String>,
    pub input: Vec<String>,
    pub context: Option<u64>,
    pub cost: Value,
}

#[derive(Clone, Debug)]
pub struct ProviderInfo {
    pub id: String,
    pub name: String,
}

#[derive(Clone, Debug, Default)]
pub struct Catalog {
    pub models: Vec<ModelInfo>,
    pub providers: Vec<ProviderInfo>,
    pub current: ModelRef,
    pub thinking: String,
}

impl Catalog {
    pub fn models_json(&self) -> Value {
        let models: Vec<Value> = self
            .models
            .iter()
            .map(|model| {
                let is_current =
                    model.id == self.current.id && model.provider == self.current.provider;
                let mut value = json!({
                    "id": model.id,
                    "providerID": model.provider,
                    "name": model.name,
                    "enabled": true,
                    "variants": model.variants,
                    "capabilities": {
                        "input": model.input,
                        "tools": true,
                    },
                    "cost": model.cost,
                });
                if let Some(context) = model.context {
                    value["limit"] = json!({ "context": context });
                }
                if is_current && !self.thinking.is_empty() {
                    value["experimental"] = json!({ "defaultVariant": self.thinking });
                }
                value
            })
            .collect();
        Value::Array(models)
    }

    pub fn providers_json(&self) -> Value {
        Value::Array(
            self.providers
                .iter()
                .map(|provider| json!({ "id": provider.id, "name": provider.name }))
                .collect(),
        )
    }

    pub fn default_model(&self) -> Option<ModelRef> {
        (!self.current.is_empty()).then(|| self.current.clone())
    }

    pub fn find_model(&self, provider: &str, id: &str) -> Option<&ModelInfo> {
        self.models
            .iter()
            .find(|model| model.provider == provider && model.id == id)
    }
}

pub fn pi_binary() -> String {
    if let Ok(bin) = std::env::var("PI_BIN") {
        if !bin.trim().is_empty() {
            return bin;
        }
    }
    if let Some(bundled) = bundled_pi_binary() {
        return bundled.to_string_lossy().into_owned();
    }
    let home = std::env::var("HOME").unwrap_or_default();
    let candidates = [
        format!("{home}/.local/bin/pi"),
        "/opt/homebrew/bin/pi".to_owned(),
        "/usr/local/bin/pi".to_owned(),
    ];
    for candidate in candidates {
        if Path::new(&candidate).is_file() {
            return candidate;
        }
    }
    "pi".to_owned()
}

fn bundled_pi_binary() -> Option<PathBuf> {
    let exe_dir = std::env::current_exe().ok()?.parent()?.to_path_buf();
    let name = if cfg!(windows) { "pi.exe" } else { "pi" };
    let sibling = exe_dir.join(name);
    if sibling.is_file() {
        return Some(sibling);
    }
    let resource = exe_dir.parent()?.join("Resources").join("pi").join(name);
    resource.is_file().then_some(resource)
}

#[derive(Clone)]
pub struct Worker {
    stdin: Arc<Mutex<ChildStdin>>,
    child: Arc<Mutex<Child>>,
    next_id: Arc<AtomicU64>,
}

impl Worker {
    pub fn spawn(
        cwd: &str,
        session_path: Option<&Path>,
        session_id: Option<&str>,
        on_line: impl Fn(Value) + Send + 'static,
    ) -> std::io::Result<Self> {
        Self::spawn_with_env(cwd, session_path, session_id, &[], on_line)
    }

    pub fn spawn_with_env(
        cwd: &str,
        session_path: Option<&Path>,
        session_id: Option<&str>,
        env: &[(&str, &str)],
        on_line: impl Fn(Value) + Send + 'static,
    ) -> std::io::Result<Self> {
        let mut command = Command::new(pi_binary());
        command.arg("--mode").arg("rpc");
        if let Some(path) = session_path {
            command.arg("--session").arg(path);
        } else if let Some(id) = session_id {
            command.arg("--session-id").arg(id);
        } else {
            command.arg("--no-session");
        }
        if Path::new(cwd).is_dir() {
            command.current_dir(cwd);
        }
        for (key, value) in env {
            command.env(key, value);
        }
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command.spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("pi stdin unavailable"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("pi stdout unavailable"))?;
        let stderr = child.stderr.take();

        thread::Builder::new()
            .name("pi-bridge-rpc-stdout".to_owned())
            .spawn(move || {
                let mut reader = BufReader::new(stdout);
                let mut buffer = Vec::new();
                loop {
                    buffer.clear();
                    match reader.read_until(b'\n', &mut buffer) {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {
                            while matches!(buffer.last(), Some(b'\n' | b'\r')) {
                                buffer.pop();
                            }
                            if buffer.is_empty() {
                                continue;
                            }
                            if let Ok(value) = serde_json::from_slice::<Value>(&buffer) {
                                on_line(value);
                            }
                        }
                    }
                }
            })
            .ok();

        if let Some(mut stderr) = stderr {
            thread::Builder::new()
                .name("pi-bridge-rpc-stderr".to_owned())
                .spawn(move || {
                    let mut sink = [0u8; 2048];
                    while stderr.read(&mut sink).map(|n| n > 0).unwrap_or(false) {}
                })
                .ok();
        }

        Ok(Self {
            stdin: Arc::new(Mutex::new(stdin)),
            child: Arc::new(Mutex::new(child)),
            next_id: Arc::new(AtomicU64::new(1)),
        })
    }

    pub fn reserve_id(&self) -> u64 {
        self.next_id.fetch_add(1, Ordering::SeqCst)
    }

    pub fn send_with_id(&self, id: u64, command: &str, mut fields: Value) -> std::io::Result<()> {
        let object = fields
            .as_object_mut()
            .ok_or_else(|| std::io::Error::other("pi command fields must be an object"))?;
        object.insert("id".to_owned(), json!(id));
        object.insert("type".to_owned(), json!(command));
        let mut line = serde_json::to_vec(&fields).map_err(std::io::Error::other)?;
        line.push(b'\n');
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| std::io::Error::other("pi stdin lock poisoned"))?;
        stdin.write_all(&line)?;
        stdin.flush()?;
        Ok(())
    }

    pub fn send(&self, command: &str, fields: Value) -> std::io::Result<u64> {
        let id = self.reserve_id();
        self.send_with_id(id, command, fields)?;
        Ok(id)
    }

    pub fn send_raw(&self, value: Value) -> std::io::Result<()> {
        let mut line = serde_json::to_vec(&value).map_err(std::io::Error::other)?;
        line.push(b'\n');
        let mut stdin = self
            .stdin
            .lock()
            .map_err(|_| std::io::Error::other("pi stdin lock poisoned"))?;
        stdin.write_all(&line)?;
        stdin.flush()?;
        Ok(())
    }

    pub fn kill(&self) {
        if let Ok(mut child) = self.child.lock() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn provider_name(id: &str) -> String {
    match id {
        "magpie" => "Magpie".to_owned(),
        "openai" => "OpenAI".to_owned(),
        "anthropic" => "Anthropic".to_owned(),
        "google" => "Google".to_owned(),
        "google-antigravity" => "Google Antigravity".to_owned(),
        "github-copilot" => "GitHub Copilot".to_owned(),
        "openrouter" => "OpenRouter".to_owned(),
        "vercel" => "Vercel".to_owned(),
        "deepseek" => "DeepSeek".to_owned(),
        "xai" => "xAI".to_owned(),
        other => {
            let mut chars = other.chars();
            match chars.next() {
                Some(first) => first.to_uppercase().collect::<String>() + chars.as_str(),
                None => String::new(),
            }
        }
    }
}

fn variants_of(model: &Value) -> Vec<String> {
    let Some(map) = model.get("thinkingLevelMap").and_then(Value::as_object) else {
        return Vec::new();
    };
    let order = ["minimal", "low", "medium", "high", "xhigh", "max"];
    order
        .iter()
        .filter(|level| map.get(**level).is_some_and(|value| !value.is_null()))
        .map(|level| (*level).to_owned())
        .collect()
}

fn catalog_from_responses(state: Option<&Value>, models: Option<&Value>) -> Catalog {
    let current_data = state.and_then(|value| value.get("data")).unwrap_or(&Value::Null);
    let current_model = current_data.get("model").unwrap_or(&Value::Null);
    let current = ModelRef {
        id: current_model
            .get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        provider: current_model
            .get("provider")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
        variant: current_data
            .get("thinkingLevel")
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_owned(),
    };
    let thinking = current.variant.clone();
    let mut models_out = Vec::new();
    if let Some(items) = models
        .and_then(|value| value.get("data"))
        .and_then(|data| data.get("models"))
        .and_then(Value::as_array)
    {
        for model in items {
            let Some(id) = model.get("id").and_then(Value::as_str) else { continue };
            let Some(provider) = model.get("provider").and_then(Value::as_str) else { continue };
            let input = model
                .get("input")
                .and_then(Value::as_array)
                .map(|items| {
                    items
                        .iter()
                        .filter_map(Value::as_str)
                        .map(str::to_owned)
                        .collect()
                })
                .unwrap_or_default();
            let cost = model.get("cost").cloned().unwrap_or_else(|| json!({}));
            models_out.push(ModelInfo {
                id: id.to_owned(),
                provider: provider.to_owned(),
                name: model
                    .get("name")
                    .and_then(Value::as_str)
                    .unwrap_or(id)
                    .to_owned(),
                variants: variants_of(model),
                input,
                context: model.get("contextWindow").and_then(Value::as_u64),
                cost,
            });
        }
    }
    let mut provider_order: Vec<String> = Vec::new();
    if models_out.iter().any(|model| model.provider == "magpie") {
        provider_order.push("magpie".to_owned());
    }
    for model in &models_out {
        if !provider_order.iter().any(|provider| provider == &model.provider) {
            provider_order.push(model.provider.clone());
        }
    }
    let providers = provider_order
        .iter()
        .map(|id| ProviderInfo {
            id: id.clone(),
            name: provider_label(id),
        })
        .collect();
    let mut ordered = Vec::with_capacity(models_out.len());
    for provider in &provider_order {
        ordered.extend(models_out.iter().filter(|m| &m.provider == provider).cloned());
    }
    Catalog {
        models: ordered,
        providers,
        current,
        thinking,
    }
}

pub fn probe_catalog(cwd: &str) -> Catalog {
    let (sender, receiver) = mpsc::channel::<Value>();
    let Ok(worker) = Worker::spawn(cwd, None, None, move |value| {
        let _ = sender.send(value);
    }) else {
        return Catalog::default();
    };
    let _ = worker.send("get_state", json!({}));
    let _ = worker.send("get_available_models", json!({}));
    let mut state = None;
    let mut models = None;
    let deadline = std::time::Instant::now() + Duration::from_secs(35);
    while std::time::Instant::now() < deadline && (state.is_none() || models.is_none()) {
        let Ok(value) = receiver.recv_timeout(Duration::from_millis(500)) else { continue };
        if value.get("type").and_then(Value::as_str) != Some("response") {
            continue;
        }
        if value.get("success").and_then(Value::as_bool) != Some(true) {
            continue;
        }
        match value.get("command").and_then(Value::as_str) {
            Some("get_state") => state = Some(value),
            Some("get_available_models") => models = Some(value),
            _ => {}
        }
    }
    worker.kill();
    catalog_from_responses(state.as_ref(), models.as_ref())
}

pub fn probe_commands(cwd: &str) -> Vec<Value> {
    let (sender, receiver) = mpsc::channel::<Value>();
    let Ok(worker) = Worker::spawn(cwd, None, None, move |value| {
        let _ = sender.send(value);
    }) else {
        return Vec::new();
    };
    let _ = worker.send("get_commands", json!({}));
    let mut commands = Vec::new();
    // Below the composer's 15 s `/api/command` read timeout so a slow probe still answers.
    let deadline = std::time::Instant::now() + Duration::from_secs(12);
    while std::time::Instant::now() < deadline {
        let Ok(value) = receiver.recv_timeout(Duration::from_millis(500)) else {
            continue;
        };
        if value.get("type").and_then(Value::as_str) != Some("response")
            || value.get("command").and_then(Value::as_str) != Some("get_commands")
        {
            continue;
        }
        if value.get("success").and_then(Value::as_bool) == Some(true) {
            let mut names = HashSet::new();
            if let Some(items) = value.pointer("/data/commands").and_then(Value::as_array) {
                for item in items {
                    let Some(name) = item
                        .get("name")
                        .and_then(Value::as_str)
                        .map(str::trim)
                        .filter(|name| !name.is_empty())
                    else {
                        continue;
                    };
                    if !names.insert(name.to_owned()) {
                        continue;
                    }
                    commands.push(json!({
                        "name": name,
                        "description": item.get("description").and_then(Value::as_str).unwrap_or(""),
                    }));
                }
            }
        }
        break;
    }
    worker.kill();
    commands
}

pub fn model_from_message(message: &Value) -> Option<ModelRef> {
    let id = message.get("model").and_then(Value::as_str).filter(|s| !s.is_empty())?;
    let provider = message
        .get("provider")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())?;
    Some(ModelRef {
        id: id.to_owned(),
        provider: provider.to_owned(),
        variant: String::new(),
    })
}

pub fn tokens_from_usage(usage: &Value) -> Value {
    json!({
        "input": usage.get("input").and_then(Value::as_u64).unwrap_or(0),
        "output": usage.get("output").and_then(Value::as_u64).unwrap_or(0),
        "cache": {
            "read": usage.get("cacheRead").and_then(Value::as_u64).unwrap_or(0),
            "write": usage.get("cacheWrite").and_then(Value::as_u64).unwrap_or(0),
        },
        "reasoning": usage.get("reasoning").and_then(Value::as_u64).unwrap_or(0),
    })
}

pub fn unique_ids(values: impl IntoIterator<Item = String>) -> Vec<String> {
    let mut seen = HashSet::new();
    values
        .into_iter()
        .filter(|value| seen.insert(value.clone()))
        .collect()
}

pub fn sessions_root() -> PathBuf {
    crate::sessions::sessions_dir()
}
pub struct OfficialProvider {
    pub id: &'static str,
    pub name: &'static str,
    pub env_vars: &'static [&'static str],
    pub oauth: bool,
}

/// Providers Pi supports out of the box (Pi 1.7.0 `@earendil-works/pi-ai` builtins).
pub const OFFICIAL_PROVIDERS: &[OfficialProvider] = &[
    OfficialProvider { id: "openai", name: "OpenAI", env_vars: &["OPENAI_API_KEY"], oauth: true },
    OfficialProvider { id: "anthropic", name: "Anthropic", env_vars: &["ANTHROPIC_API_KEY", "ANTHROPIC_AUTH_TOKEN", "ANTHROPIC_OAUTH_TOKEN"], oauth: true },
    OfficialProvider { id: "google", name: "Google", env_vars: &["GEMINI_API_KEY"], oauth: false },
    OfficialProvider { id: "openrouter", name: "OpenRouter", env_vars: &["OPENROUTER_API_KEY"], oauth: true },
    OfficialProvider { id: "deepseek", name: "DeepSeek", env_vars: &["DEEPSEEK_API_KEY"], oauth: false },
    OfficialProvider { id: "xai", name: "xAI", env_vars: &["XAI_API_KEY"], oauth: true },
    OfficialProvider { id: "groq", name: "Groq", env_vars: &["GROQ_API_KEY"], oauth: false },
    OfficialProvider { id: "github-copilot", name: "GitHub Copilot", env_vars: &["COPILOT_GITHUB_TOKEN"], oauth: true },
    OfficialProvider { id: "mistral", name: "Mistral", env_vars: &["MISTRAL_API_KEY"], oauth: false },
    OfficialProvider { id: "vercel-ai-gateway", name: "Vercel AI Gateway", env_vars: &["AI_GATEWAY_API_KEY"], oauth: false },
    OfficialProvider { id: "amazon-bedrock", name: "Amazon Bedrock", env_vars: &["AWS_PROFILE", "AWS_ACCESS_KEY_ID", "AWS_BEARER_TOKEN_BEDROCK"], oauth: false },
    OfficialProvider { id: "ant-ling", name: "Ant Ling", env_vars: &["ANT_LING_API_KEY"], oauth: false },
    OfficialProvider { id: "azure", name: "Azure", env_vars: &["AZURE_OPENAI_API_KEY"], oauth: false },
    OfficialProvider { id: "baseten", name: "Baseten", env_vars: &["BASETEN_API_KEY"], oauth: false },
    OfficialProvider { id: "cerebras", name: "Cerebras", env_vars: &["CEREBRAS_API_KEY"], oauth: false },
    OfficialProvider { id: "cloudflare-ai-gateway", name: "Cloudflare AI Gateway", env_vars: &["CLOUDFLARE_API_KEY"], oauth: false },
    OfficialProvider { id: "cloudflare-workers-ai", name: "Cloudflare Workers AI", env_vars: &["CLOUDFLARE_API_KEY"], oauth: false },
    OfficialProvider { id: "fireworks", name: "Fireworks", env_vars: &["FIREWORKS_API_KEY"], oauth: false },
    OfficialProvider { id: "google-vertex", name: "Google Vertex AI", env_vars: &["GOOGLE_CLOUD_API_KEY", "GOOGLE_APPLICATION_CREDENTIALS"], oauth: false },
    OfficialProvider { id: "huggingface", name: "Hugging Face", env_vars: &["HF_TOKEN"], oauth: false },
    OfficialProvider { id: "kimi-coding", name: "Kimi For Coding", env_vars: &["KIMI_API_KEY"], oauth: true },
    OfficialProvider { id: "meta", name: "Meta", env_vars: &["META_API_KEY"], oauth: true },
    OfficialProvider { id: "minimax", name: "MiniMax", env_vars: &["MINIMAX_API_KEY"], oauth: false },
    OfficialProvider { id: "minimax-cn", name: "MiniMax CN", env_vars: &["MINIMAX_CN_API_KEY"], oauth: false },
    OfficialProvider { id: "moonshotai", name: "Moonshot AI", env_vars: &["MOONSHOT_API_KEY"], oauth: false },
    OfficialProvider { id: "moonshotai-cn", name: "Moonshot AI CN", env_vars: &["MOONSHOT_API_KEY"], oauth: false },
    OfficialProvider { id: "nvidia", name: "NVIDIA", env_vars: &["NVIDIA_API_KEY"], oauth: false },
    OfficialProvider { id: "openai-codex", name: "OpenAI Codex", env_vars: &[], oauth: true },
    OfficialProvider { id: "opencode", name: "OpenCode Zen", env_vars: &["OPENCODE_API_KEY"], oauth: false },
    OfficialProvider { id: "opencode-go", name: "OpenCode Go", env_vars: &["OPENCODE_API_KEY"], oauth: false },
    OfficialProvider { id: "qwen-token-plan", name: "Qwen Token Plan Team", env_vars: &["QWEN_TOKEN_PLAN_TEAM_API_KEY", "QWEN_TOKEN_PLAN_API_KEY"], oauth: false },
    OfficialProvider { id: "qwen-token-plan-cn", name: "Qwen Token Plan Team CN", env_vars: &["QWEN_TOKEN_PLAN_TEAM_CN_API_KEY", "QWEN_TOKEN_PLAN_CN_API_KEY"], oauth: false },
    OfficialProvider { id: "qwen-token-plan-individual", name: "Qwen Token Plan Individual", env_vars: &["QWEN_TOKEN_PLAN_INDIVIDUAL_API_KEY", "QWEN_TOKEN_PLAN_API_KEY"], oauth: false },
    OfficialProvider { id: "qwen-token-plan-individual-cn", name: "Qwen Token Plan Individual CN", env_vars: &["QWEN_TOKEN_PLAN_INDIVIDUAL_CN_API_KEY", "QWEN_TOKEN_PLAN_CN_API_KEY"], oauth: false },
    OfficialProvider { id: "radius", name: "Radius", env_vars: &["RADIUS_API_KEY"], oauth: true },
    OfficialProvider { id: "together", name: "Together", env_vars: &["TOGETHER_API_KEY"], oauth: false },
    OfficialProvider { id: "typesafe", name: "TypeSafe", env_vars: &["TYPESAFE_API_KEY"], oauth: false },
    OfficialProvider { id: "xiaomi", name: "Xiaomi", env_vars: &["XIAOMI_API_KEY"], oauth: false },
    OfficialProvider { id: "xiaomi-token-plan-ams", name: "Xiaomi Token Plan AMS", env_vars: &["XIAOMI_TOKEN_PLAN_AMS_API_KEY"], oauth: false },
    OfficialProvider { id: "xiaomi-token-plan-cn", name: "Xiaomi Token Plan CN", env_vars: &["XIAOMI_TOKEN_PLAN_CN_API_KEY"], oauth: false },
    OfficialProvider { id: "xiaomi-token-plan-sgp", name: "Xiaomi Token Plan SGP", env_vars: &["XIAOMI_TOKEN_PLAN_SGP_API_KEY"], oauth: false },
    OfficialProvider { id: "zai", name: "Z.AI", env_vars: &["ZAI_API_KEY"], oauth: false },
    OfficialProvider { id: "zai-coding-cn", name: "Z.AI Coding CN", env_vars: &["ZAI_CODING_CN_API_KEY"], oauth: false },
];

/// Providers the UI lists under "Popular" before the rest of `OFFICIAL_PROVIDERS`.
pub const POPULAR_PROVIDERS: &[&str] = &[
    "openai",
    "anthropic",
    "google",
    "openrouter",
    "deepseek",
    "xai",
    "groq",
    "github-copilot",
    "mistral",
];

#[derive(Clone, Debug)]
pub struct ProviderStatus {
    pub id: String,
    pub name: String,
}

fn agent_dir() -> PathBuf {
    crate::extensions::pi_agent_dir()
}

fn read_json_file(path: &Path) -> Option<Value> {
    let raw = std::fs::read_to_string(path).ok()?;
    serde_json::from_str::<Value>(&raw).ok()
}

fn custom_providers() -> Vec<ProviderStatus> {
    let Some(root) = read_json_file(&agent_dir().join("models.json")) else {
        return Vec::new();
    };
    let providers = root.get("providers").and_then(Value::as_object).cloned().unwrap_or_default();
    providers
        .keys()
        .map(|id| ProviderStatus { id: id.clone(), name: provider_name(id) })
        .collect()
}

/// Whether Pi resolves a credential for `id`: auth.json entry, an official env var, or a
/// models.json `apiKey`.
fn has_credential(id: &str, auth: &serde_json::Map<String, Value>) -> bool {
    if auth.contains_key(id) {
        return true;
    }
    if let Some(entry) = custom_providers_map().get(id)
        && entry.get("apiKey").and_then(Value::as_str).is_some_and(|key| !key.trim().is_empty())
    {
        return true;
    }
    OFFICIAL_PROVIDERS
        .iter()
        .find(|provider| provider.id == id)
        .is_some_and(|provider| {
            provider.env_vars.iter().any(|name| {
                std::env::var(name).map(|value| !value.trim().is_empty()).unwrap_or(false)
            })
        })
}

fn custom_providers_map() -> serde_json::Map<String, Value> {
    read_json_file(&agent_dir().join("models.json"))
        .and_then(|root| root.get("providers").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

fn auth_map() -> serde_json::Map<String, Value> {
    read_json_file(&agent_dir().join("auth.json"))
        .and_then(|root| root.as_object().cloned())
        .unwrap_or_default()
}

/// Every provider the settings page lists: built-in Pi providers plus custom ones. Only
/// providers Pi can authenticate right now are returned for display as available; the rest
/// are still exposed through `pinned_provider` for the official UI.
pub fn available_providers() -> Vec<ProviderStatus> {
    let auth = auth_map();
    let mut list = Vec::new();
    let mut push = |id: &str, name: String| {
        if !list.iter().any(|p: &ProviderStatus| p.id == id) {
            list.push(ProviderStatus { id: id.to_owned(), name });
        }
    };
    for custom in custom_providers() {
        if has_credential(&custom.id, &auth) {
            push(&custom.id, custom.name);
        }
    }
    for provider in OFFICIAL_PROVIDERS {
        if has_credential(provider.id, &auth) {
            push(provider.id, provider.name.to_owned());
        }
    }
    list
}

pub fn is_official_provider(id: &str) -> bool {
    OFFICIAL_PROVIDERS.iter().any(|provider| provider.id == id)
}

pub fn provider_label(id: &str) -> String {
    OFFICIAL_PROVIDERS
        .iter()
        .find(|provider| provider.id == id)
        .map(|provider| provider.name.to_owned())
        .unwrap_or_else(|| provider_name(id))
}

pub(crate) fn integration_entries(id: &str) -> bool {
    is_official_provider(id) || custom_providers_map().contains_key(id)
}
