use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::Mutex;

#[cfg(unix)]
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};

use serde_json::{Map, Value, json};

use crate::pi::{OFFICIAL_PROVIDERS, OfficialProvider, integration_entries, provider_label};

static AUTH_LOCK: Mutex<()> = Mutex::new(());

fn agent_dir() -> PathBuf {
    crate::extensions::pi_agent_dir()
}

fn auth_path() -> PathBuf {
    agent_dir().join("auth.json")
}

fn models_path() -> PathBuf {
    agent_dir().join("models.json")
}

fn labels_path() -> PathBuf {
    agent_dir().join("pi-bridge-credential-labels.json")
}

fn read_json(path: &Path) -> Option<Value> {
    let raw = fs::read(path).ok()?;
    serde_json::from_slice(&raw).ok()
}

fn auth_map() -> Map<String, Value> {
    read_json(&auth_path())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn custom_map() -> Map<String, Value> {
    read_json(&models_path())
        .and_then(|root| root.get("providers").and_then(Value::as_object).cloned())
        .unwrap_or_default()
}

fn credential_labels() -> Map<String, Value> {
    read_json(&labels_path())
        .and_then(|value| value.as_object().cloned())
        .unwrap_or_default()
}

fn official(id: &str) -> Option<&'static OfficialProvider> {
    OFFICIAL_PROVIDERS.iter().find(|provider| provider.id == id)
}

fn is_custom(id: &str) -> bool {
    custom_map().contains_key(id)
}

fn env_present(name: &str) -> bool {
    std::env::var(name).map(|value| !value.trim().is_empty()).unwrap_or(false)
}

fn api_key_method(id: &str) -> Option<Value> {
    if is_custom(id) {
        return Some(json!({ "type": "key", "label": provider_label(id) }));
    }
    let provider = official(id)?;
    if provider.id == "openai-codex" {
        return None;
    }
    Some(json!({ "type": "key", "id": provider.id, "label": provider_label(id) }))
}

fn offers_key(id: &str) -> bool {
    is_custom(id) || api_key_method(id).is_some()
}

fn env_connections(provider: &OfficialProvider) -> Vec<Value> {
    provider
        .env_vars
        .iter()
        .filter(|name| env_present(name))
        .map(|name| json!({ "type": "env", "name": name }))
        .collect()
}

fn credential(id: &str, value: &Value) -> Value {
    let kind = value.get("type").and_then(Value::as_str).unwrap_or("api_key");
    let custom = is_custom(id);
    let label = credential_labels()
        .get(id)
        .and_then(Value::as_str)
        .filter(|label| !label.is_empty())
        .map(str::to_owned)
        .unwrap_or_else(|| provider_label(id));
    json!({
        "type": "credential",
        "id": if custom { format!("custom:{id}") } else { id.to_owned() },
        "providerID": id,
        "label": label,
        "method": if kind == "oauth" { "oauth" } else { "key" }
    })
}

fn integration(id: &str, name: String) -> Value {
    let auth = auth_map();
    let mut methods = Vec::new();
    let mut connections = Vec::new();

    if let Some(method) = api_key_method(id) {
        methods.push(method);
    }
    if let Some(provider) = official(id) {
        connections.extend(env_connections(provider));
    }
    if let Some(value) = auth.get(id) {
        connections.insert(0, credential(id, value));
    }

    json!({
        "id": id,
        "name": name,
        "methods": methods,
        "connections": connections
    })
}

/// All official Pi providers plus the custom providers configured in `models.json`.
pub fn list() -> Value {
    let custom = custom_map();
    let auth = auth_map();
    let mut result = Vec::new();

    result.extend(
        custom
            .keys()
            .map(|id| integration(id, provider_label(id))),
    );
    result.extend(
        OFFICIAL_PROVIDERS
            .iter()
            .map(|provider| integration(provider.id, provider.name.to_owned())),
    );

    result.sort_by_key(|value| {
        let id = value.get("id").and_then(Value::as_str).unwrap_or("");
        let connected = auth.contains_key(id)
            || value
                .get("connections")
                .and_then(Value::as_array)
                .is_some_and(|connections| !connections.is_empty());
        if connected { 0 } else { 1 }
    });
    Value::Array(result)
}

pub fn find(id: &str) -> Option<Value> {
    integration_entries(id).then(|| integration(id, provider_label(id)))
}

fn write_private(path: &Path, value: &Value) -> Result<(), String> {
    let parent = path.parent().ok_or_else(|| "invalid config path".to_owned())?;
    fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    let temp = parent.join(format!(".{}.{}.tmp", path.file_name().and_then(|name| name.to_str()).unwrap_or("pi"), std::process::id()));
    let mut options = fs::OpenOptions::new();
    options.create(true).truncate(true).write(true);
    #[cfg(unix)]
    options.mode(0o600);
    let mut file = options.open(&temp).map_err(|error| error.to_string())?;
    let raw = serde_json::to_vec_pretty(value).map_err(|error| error.to_string())?;
    file.write_all(&raw).map_err(|error| error.to_string())?;
    file.write_all(b"\n").map_err(|error| error.to_string())?;
    file.sync_all().map_err(|error| error.to_string())?;
    #[cfg(unix)]
    fs::set_permissions(&temp, fs::Permissions::from_mode(0o600)).map_err(|error| error.to_string())?;
    fs::rename(&temp, path).map_err(|error| error.to_string())?;
    Ok(())
}

fn store_auth(mut auth: Map<String, Value>) -> Result<(), String> {
    let value = Value::Object(std::mem::take(&mut auth));
    write_private(&auth_path(), &value)
}

fn store_labels(labels: Map<String, Value>) -> Result<(), String> {
    write_private(&labels_path(), &Value::Object(labels))
}

fn remove_label(id: &str) {
    let mut labels = credential_labels();
    if labels.remove(id).is_some() {
        let _ = store_labels(labels);
    }
}

/// Saves an API key into Pi's own `auth.json` without discarding any existing entries.
pub fn connect_key(id: &str, key: &str) -> Result<(), String> {
    let _guard = AUTH_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    if !integration_entries(id) {
        return Err(format!("unknown provider: {id}"));
    }
    if !offers_key(id) {
        return Err("This provider only supports an interactive sign-in with Pi".to_owned());
    }
    let key = key.trim();
    if key.is_empty() {
        return Err("API key is required".to_owned());
    }
    let mut auth = auth_map();
    auth.insert(id.to_owned(), json!({ "type": "api_key", "key": key }));
    store_auth(auth)?;
    remove_label(id);
    Ok(())
}

pub fn providers_json(catalog: &Value) -> Value {
    let mut providers: Vec<Value> = catalog
        .as_array()
        .into_iter()
        .flatten()
        .filter(|provider| provider.get("id").and_then(Value::as_str).is_some())
        .cloned()
        .collect();
    for provider in crate::pi::available_providers() {
        if !providers.iter().any(|entry| entry.get("id").and_then(Value::as_str) == Some(&provider.id)) {
            providers.push(json!({
                "id": provider.id,
                "name": provider_label(&provider.id)
            }));
        }
    }
    for provider in &mut providers {
        let id = provider.get("id").and_then(Value::as_str).unwrap_or("").to_owned();
        if let Some(object) = provider.as_object_mut() {
            object.insert("name".to_owned(), Value::String(provider_label(&id)));
            object.insert("integrationID".to_owned(), Value::String(id));
        }
    }
    Value::Array(providers)
}

/// Removes only the credential stored in Pi's `auth.json`; environment and `models.json`
/// configuration remain untouched.
pub fn remove_credential(id: &str) -> Result<bool, String> {
    if id.starts_with("config:") {
        return Err("This credential is configured in models.json; remove its apiKey there instead".to_owned());
    }
    let id = id.strip_prefix("custom:").unwrap_or(id);
    let _guard = AUTH_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let mut auth = auth_map();
    if auth.remove(id).is_none() {
        return Ok(false);
    }
    store_auth(auth)?;
    remove_label(id);
    Ok(true)
}

pub fn activate_credential(id: &str) -> bool {
    let id = id.strip_prefix("custom:").unwrap_or(id);
    auth_map().contains_key(id)
}

pub fn rename_credential(id: &str, label: &str) -> Result<bool, String> {
    let id = id.strip_prefix("custom:").unwrap_or(id);
    let _guard = AUTH_LOCK.lock().unwrap_or_else(|error| error.into_inner());
    let label = label.trim();
    if label.is_empty() {
        return Err("Account name is required".to_owned());
    }
    if !auth_map().contains_key(id) {
        return Ok(false);
    }
    let mut labels = credential_labels();
    labels.insert(id.to_owned(), Value::String(label.to_owned()));
    store_labels(labels)?;
    Ok(true)
}
