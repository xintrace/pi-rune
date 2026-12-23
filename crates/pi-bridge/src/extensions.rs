use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

use serde_json::{Value, json};

pub fn pi_agent_dir() -> PathBuf {
    std::env::var("PI_CODING_AGENT_DIR")
        .ok()
        .filter(|value| !value.trim().is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var("HOME")
                .ok()
                .filter(|value| !value.trim().is_empty())
                .map(|home| PathBuf::from(home).join(".pi").join("agent"))
        })
        .unwrap_or_else(|| PathBuf::from(".pi/agent"))
}

fn agent_dir() -> PathBuf {
    pi_agent_dir()
}

fn project_dir(directory: Option<&str>) -> Option<&Path> {
    directory
        .filter(|value| !value.is_empty())
        .map(Path::new)
        .filter(|path| path.is_dir())
}

fn read_json(path: &Path) -> Option<Value> {
    fs::read(path)
        .ok()
        .and_then(|bytes| serde_json::from_slice(&bytes).ok())
}

fn package_name(source: &str) -> String {
    source
        .strip_prefix("npm:")
        .unwrap_or(source)
        .trim_end_matches('/')
        .rsplit('/')
        .next()
        .unwrap_or(source)
        .to_owned()
}

fn package_version(agent: &Path, source: &str) -> Option<String> {
    package_manifest(agent, source)
        .and_then(|value| value.get("version").and_then(Value::as_str).map(str::to_owned))
        .filter(|version| !version.is_empty())
}

fn package_manifest(agent: &Path, source: &str) -> Option<Value> {
    let path = if let Some(name) = source.strip_prefix("npm:") {
        agent.join("npm").join("node_modules").join(name).join("package.json")
    } else {
        PathBuf::from(source).join("package.json")
    };
    read_json(&path)
}

fn package_description(agent: &Path, source: &str) -> Option<String> {
    package_manifest(agent, source)
        .and_then(|value| value.get("description").and_then(Value::as_str).map(str::to_owned))
        .filter(|description| !description.trim().is_empty())
}

fn package_plugin(agent: &Path, source: &str) -> Value {
    let source_json = if source.starts_with("npm:") {
        json!({
            "type": "package",
            "target": source,
            "version": package_version(agent, source),
            "outdated": false,
            "updating": false
        })
    } else {
        json!({ "type": "local", "path": source })
    };
    json!({
        "id": package_name(source),
        "description": package_description(agent, source),
        "source": source_json,
        "features": { "server": true, "tui": false, "rpc": true, "gui": false },
        "state": { "status": "active" }
    })
}

fn local_extension_plugin(path: &Path) -> Option<Value> {
    let id = path.file_stem()?.to_str()?.to_owned();
    Some(json!({
        "id": id,
        "description": local_extension_description(path),
        "source": { "type": "local", "path": path.to_string_lossy() },
        "features": { "server": true, "tui": false, "rpc": true, "gui": false },
        "state": { "status": "active" }
    }))
}

/// A local extension's own words: the first `//` comment block after any short `@tag` marker
/// comments, blank lines between comments skipped. Pi extensions carry no manifest to describe
/// them. A file with only marker comments and no prose reports no description.
fn local_extension_description(path: &Path) -> Option<String> {
    let text = fs::read_to_string(path).ok()?;
    let mut lines = text.lines().map(str::trim).skip_while(|line| line.is_empty());
    let mut words: Vec<String> = Vec::new();
    for line in lines.by_ref() {
        let Some(body) = line.strip_prefix("//") else {
            if words.is_empty() && !line.is_empty() {
                return None;
            }
            break;
        };
        let body = body.trim().trim_start_matches('!').trim();
        if body.is_empty() {
            continue;
        }
        if words.is_empty() && body.starts_with('@') && !body.contains(' ') {
            continue;
        }
        words.push(body.to_owned());
        if words.join(" ").len() >= 240 {
            break;
        }
    }
    let joined = words.join(" ");
    let sentence = joined
        .split_once(". ")
        .map_or(joined.as_str(), |(first, _)| first)
        .trim_end_matches('.');
    (!sentence.is_empty()).then(|| sentence.to_owned())
}

fn add_extensions(out: &mut Vec<Value>, seen: &mut BTreeSet<String>, directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut paths: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        if !path.is_file() {
            continue;
        }
        let supported = path
            .extension()
            .and_then(|value| value.to_str())
            .is_some_and(|ext| matches!(ext, "ts" | "js" | "mjs" | "cjs"));
        if !supported {
            continue;
        }
        let key = path.to_string_lossy().into_owned();
        if seen.insert(key) && let Some(plugin) = local_extension_plugin(&path) {
            out.push(plugin);
        }
    }
}

fn add_settings_packages(
    out: &mut Vec<Value>,
    seen: &mut BTreeSet<String>,
    agent: &Path,
    settings_path: &Path,
) {
    let Some(settings) = read_json(settings_path) else {
        return;
    };
    let Some(packages) = settings.get("packages").and_then(Value::as_array) else {
        return;
    };
    for source in packages.iter().filter_map(Value::as_str) {
        if source.trim().is_empty() {
            continue;
        }
        let key = source.to_owned();
        if seen.insert(key) {
            out.push(package_plugin(agent, source));
        }
    }
}

pub fn plugins(directory: Option<&str>) -> Value {
    let agent = agent_dir();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    add_settings_packages(&mut out, &mut seen, &agent, &agent.join("settings.json"));
    if let Some(root) = project_dir(directory) {
        add_settings_packages(
            &mut out,
            &mut seen,
            &agent,
            &root.join(".pi").join("settings.json"),
        );
    }
    add_extensions(&mut out, &mut seen, &agent.join("extensions"));
    if let Some(root) = project_dir(directory) {
        add_extensions(&mut out, &mut seen, &root.join(".pi").join("extensions"));
    }
    Value::Array(out)
}

fn skill_name(path: &Path) -> String {
    fs::read_to_string(path)
        .ok()
        .and_then(|content| {
            let mut lines = content.lines();
            if lines.next().is_some_and(|line| line.trim() == "---") {
                lines
                    .take_while(|line| line.trim() != "---")
                    .find_map(|line| line.strip_prefix("name:").map(str::trim))
                    .filter(|name| !name.is_empty())
                    .map(str::to_owned)
            } else {
                None
            }
        })
        .or_else(|| {
            path.parent()
                .and_then(Path::file_name)
                .and_then(|name| name.to_str())
                .map(str::to_owned)
        })
        .unwrap_or_default()
}

fn add_skills(out: &mut Vec<Value>, seen: &mut BTreeSet<String>, directory: &Path) {
    let Ok(entries) = fs::read_dir(directory) else {
        return;
    };
    let mut roots: Vec<PathBuf> = entries.flatten().map(|entry| entry.path()).collect();
    roots.sort();
    for root in roots {
        let skill_file = if root.is_dir() {
            root.join("SKILL.md")
        } else if root.file_name().and_then(|name| name.to_str()) == Some("SKILL.md") {
            root
        } else {
            continue;
        };
        if !skill_file.is_file() {
            continue;
        }
        let path = skill_file.to_string_lossy().into_owned();
        if !seen.insert(path.clone()) {
            continue;
        }
        let name = skill_name(&skill_file);
        if !name.is_empty() {
            out.push(json!({ "id": path, "name": name, "path": path }));
        }
    }
}

pub fn skills(directory: Option<&str>) -> Value {
    let agent = agent_dir();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    add_skills(&mut out, &mut seen, &agent.join("skills"));
    if let Some(root) = project_dir(directory) {
        add_skills(&mut out, &mut seen, &root.join(".pi").join("skills"));
    }
    Value::Array(out)
}

fn command_available(command: &str) -> bool {
    if command.contains('/') {
        return Path::new(command).is_file();
    }
    std::env::var_os("PATH")
        .into_iter()
        .flat_map(|paths| std::env::split_paths(&paths).collect::<Vec<_>>())
        .any(|directory| directory.join(command).is_file())
}

fn mcp_status(server: &Value) -> Value {
    if server.get("enabled").and_then(Value::as_bool) == Some(false)
        || server.get("disabled").and_then(Value::as_bool) == Some(true)
    {
        return json!({ "status": "disabled" });
    }
    let command = server.get("command").and_then(Value::as_str);
    let url = server.get("url").and_then(Value::as_str);
    if command.is_some_and(command_available) || url.is_some() {
        json!({ "status": "connected" })
    } else {
        json!({ "status": "failed", "error": "command not found" })
    }
}

fn add_mcp_file(out: &mut Vec<Value>, seen: &mut BTreeSet<String>, path: &Path) {
    let Some(config) = read_json(path) else {
        return;
    };
    let Some(servers) = config.get("mcpServers").and_then(Value::as_object) else {
        return;
    };
    for (name, server) in servers {
        if !seen.insert(name.clone()) {
            continue;
        }
        out.push(json!({
            "name": name,
            "status": mcp_status(server),
            "integrationID": null
        }));
    }
}

pub fn mcps(directory: Option<&str>) -> Value {
    let agent = agent_dir();
    let mut out = Vec::new();
    let mut seen = BTreeSet::new();
    add_mcp_file(&mut out, &mut seen, &agent.join("mcp.json"));
    if let Some(root) = project_dir(directory) {
        add_mcp_file(&mut out, &mut seen, &root.join(".pi").join("mcp.json"));
    }
    Value::Array(out)
}

fn config_doc(path: &Path, info: Value) -> Value {
    json!({
        "type": "document",
        "path": path.to_string_lossy(),
        "info": info,
    })
}

fn settings_doc(path: &Path, model: Option<&Value>) -> Value {
    let settings = read_json(path).unwrap_or(Value::Null);
    let mut info = serde_json::Map::new();
    if let Some(model) = model {
        info.insert("model".to_owned(), model.clone());
    }
    if let Some(packages) = settings.get("packages").and_then(Value::as_array) {
        info.insert("plugins".to_owned(), Value::Array(packages.clone()));
    }
    config_doc(path, Value::Object(info))
}

fn mcp_doc(path: &Path) -> Value {
    let servers = read_json(path)
        .and_then(|config| config.get("mcpServers").cloned())
        .filter(Value::is_object)
        .unwrap_or_else(|| json!({}));
    config_doc(path, json!({ "mcp": { "servers": servers } }))
}

/// `GET /api/config`: the Pi agent's settings and MCP documents, then the project's `.pi` ones,
/// so the last document naming a service wins.
pub fn config(model: Option<Value>, directory: Option<&str>) -> Value {
    let agent = agent_dir();
    let mut docs = Vec::new();
    let settings = agent.join("settings.json");
    if settings.is_file() {
        docs.push(settings_doc(&settings, model.as_ref()));
    }
    let mcp = agent.join("mcp.json");
    if mcp.is_file() {
        docs.push(mcp_doc(&mcp));
    }
    if let Some(root) = project_dir(directory) {
        let settings = root.join(".pi").join("settings.json");
        if settings.is_file() {
            docs.push(settings_doc(&settings, None));
        }
        let mcp = root.join(".pi").join("mcp.json");
        if mcp.is_file() {
            docs.push(mcp_doc(&mcp));
        }
    }
    Value::Array(docs)
}
