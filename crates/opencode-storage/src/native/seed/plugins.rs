//! Built-in GUI plugin state migration for Official Desktop cutover.
//!
//! Migrates compatible built-in plugin stores: browser preferences (`links`, `agentPages`,
//! `advanced`, `remoteSignIns`), site permissions (`rune.sitePermissions`), the Open in editor
//! (`plugin.file/openInApp`), and Review (`diff`, `panel`).
//!
//! Renderer vs. main-process fallback rules differ in Electron:
//! - Renderer stores: `opencode.global.dat` keys `plugin.<id>.<key>` -> `extension.<id>.<key>`
//!   (`packages/app/src/runtime/plugin/stores.ts:42-70`).
//! - Main stores: `state(name = "plugin.<id>", key)` -> `state(name = "extension.<id>", key)` ->
//!   declared legacy sources (`packages/desktop/src/main/plugin/storage.ts:27-47`).
//!
//! Deliberately NOT migrated (genuinely incompatible across runtimes/builds):
//! - `plugin` table (Electron third-party plugins != Rune Psychoscript plugins with SHA-256 trust)
//! - `plugin.updater/ready` (staged Electron build receipt)
//! - `plugin.browser/{history,tabs,restore:*}` (incompatible URI schemes / `tab_<UUID>` vs `u64` IDs)
//! - `plugin.browser/preferences.welcomed` (kept unset so browser cookie-import hint remains visible)

use serde_json::{Map, Value};

use super::json;
use super::legacy::OfficialState;
use super::server::{copy_bool_keys, parse_trimmed_url};

const MAX_PLUGIN_VALUE_BYTES: usize = 128 * 1024;
const MAX_SETTINGS_V3_BYTES: usize = 512 * 1024;

fn row_cap(ns: &str, key: &str) -> usize {
    if matches!(ns, "opencode.global.dat" | "default.dat") && key == "settings.v3" {
        MAX_SETTINGS_V3_BYTES
    } else {
        MAX_PLUGIN_VALUE_BYTES
    }
}
const MAX_SITE_PERMS: usize = 512;

/// Allow-listed "Open in" app IDs (`features/open-in/src/lib.rs:45-80`,
/// `packages/gui-plugins/src/file/apps.ts:3-25`).
const ALLOWED_OPEN_IN_APPS: &[&str] = &[
    "finder",
    "vscode",
    "cursor",
    "zed",
    "textmate",
    "antigravity",
    "terminal",
    "iterm2",
    "ghostty",
    "warp",
    "xcode",
    "android-studio",
    "powershell",
    "windows-terminal",
    "pwsh",
    "sublime-text",
];

const ALLOWED_SITE_PERMISSIONS: &[&str] = &["camera", "microphone", "location", "notifications", "clipboard-read"];

/// Distinguishes a truly absent store row from one that is present but malformed/null/oversized,
/// matching `packages/desktop/src/main/plugin/storage.ts:69-99` so a broken current row never
/// resurrects stale legacy connection or consent state.
pub(super) enum RowLookup {
    Absent,
    PresentInvalid,
    Present(Value),
}

impl RowLookup {
    fn into_option(self) -> Option<Value> {
        match self {
            Self::Present(v) => Some(v),
            Self::Absent | Self::PresentInvalid => None,
        }
    }

}

/// Distinguishes an absent row, an unreadable/oversized/malformed-JSON row, and any valid JSON
/// value (including `null`, primitives, arrays, and objects), matching Official Desktop's
/// `Schema.fromJsonString(Persistence.withInitial(...))` semantics
/// (`packages/app/src/runtime/persistence/schema.ts:21-37,50-68`,
/// `packages/app/src/runtime/persistence/storage.ts:232-240,273-335`).
enum JsonLookup {
    Absent,
    Unparseable,
    Valid(Value),
}

fn lookup_json_row(state: &OfficialState<'_>, ns: &str, key: &str) -> Result<JsonLookup, String> {
    if !state.exists(ns, key)? {
        return Ok(JsonLookup::Absent);
    }
    let Some(raw) = state.get(ns, key, row_cap(ns, key))? else {
        return Ok(JsonLookup::Unparseable);
    };
    match serde_json::from_str::<Value>(&raw) {
        Ok(v) => Ok(JsonLookup::Valid(v)),
        Err(_) => Ok(JsonLookup::Unparseable),
    }
}

fn lookup_row(state: &OfficialState<'_>, ns: &str, key: &str) -> Result<RowLookup, String> {
    match lookup_json_row(state, ns, key)? {
        JsonLookup::Absent => Ok(RowLookup::Absent),
        JsonLookup::Valid(v) if !v.is_null() => Ok(RowLookup::Present(v)),
        JsonLookup::Valid(_) | JsonLookup::Unparseable => Ok(RowLookup::PresentInvalid),
    }
}

fn lookup_fallback(state: &OfficialState<'_>, ns1: &str, k1: &str, ns2: &str, k2: &str) -> Result<RowLookup, String> {
    match lookup_row(state, ns1, k1)? {
        RowLookup::Absent => lookup_row(state, ns2, k2),
        other => Ok(other),
    }
}

/// Reads a renderer built-in plugin store (`opencode.global.dat`: `plugin.<id>.<key>`, falling
/// back to `extension.<id>.<key>` ONLY when the current row is strictly absent).
pub(super) fn read_renderer_plugin(state: &OfficialState<'_>, plugin_id: &str, key: &str) -> Result<Option<Value>, String> {
    Ok(lookup_fallback(
        state,
        "opencode.global.dat",
        &format!("plugin.{plugin_id}.{key}"),
        "opencode.global.dat",
        &format!("extension.{plugin_id}.{key}"),
    )?
    .into_option())
}

/// Reads a main-process built-in plugin store (`state(name="plugin.<id>", key)`, falling back to
/// `"extension.<id>"` ONLY when the current row is strictly absent).
fn read_main_plugin_strict(state: &OfficialState<'_>, plugin_id: &str, key: &str) -> Result<RowLookup, String> {
    lookup_fallback(state, &format!("plugin.{plugin_id}"), key, &format!("extension.{plugin_id}"), key)
}

/// Unwraps a legacy JSON value.
fn unwrap_json_string(v: Value) -> Value {
    match v {
        Value::String(ref s) => serde_json::from_str::<Value>(s.strip_prefix('\u{feff}').unwrap_or(s)).unwrap_or(v),
        other => other,
    }
}

fn parse_bool_or_enabled(v: Value) -> Option<bool> {
    v.as_bool().or_else(|| v.get("enabled")?.as_bool())
}

/// Collects compatible built-in plugin stores: browser preferences, site permissions, file
/// open-in, and review preferences.
pub(super) fn collect_plugin_prefs(
    state: &OfficialState<'_>,
    native_settings: &Value,
    raw_layout: Option<&Value>,
    raw_review_panel: Option<&Value>,
    budget: &mut usize,
    notes: &mut Vec<String>,
) -> Result<Vec<(String, String, String)>, String> {
    let mut rows = Vec::new();
    let mut push = |ns: &str, key: &str, val: Value| {
        let text = val.to_string();
        if text.len() <= *budget && text.len() <= MAX_PLUGIN_VALUE_BYTES {
            *budget -= text.len();
            rows.push((ns.to_owned(), key.to_owned(), text));
        } else {
            notes.push(format!("skipped {ns}/{key}: plugin byte limit reached"));
        }
    };

    // 5. `plugin.file.app` (`{ app }`, fallback `open.app`) -> `plugin.file / openInApp` (JSON string)
    let open_app = read_renderer_plugin(state, "file", "app")?
        .and_then(|v| v.get("app")?.as_str().map(str::to_owned))
        .or_else(|| {
            state
                .get("opencode.global.dat", "open.app", 1024)
                .ok()
                .flatten()
                .and_then(|raw| serde_json::from_str::<Value>(&raw).ok())
                .and_then(|v| v.get("app").and_then(Value::as_str).or_else(|| v.as_str()).map(str::to_owned))
        });
    if let Some(app) = open_app.filter(|a| ALLOWED_OPEN_IN_APPS.contains(&a.as_str())) {
        push("plugin.file", "openInApp", Value::String(app));
    }

    // 6. `plugin.review.diff` (fallback `layout.review.diffStyle`) -> `plugin.review / diff`
    let diff_style = read_renderer_plugin(state, "review", "diff")?
        .and_then(|v| v.get("diffStyle")?.as_str().map(str::to_owned))
        .or_else(|| raw_layout.and_then(|l| l.get("review")?.get("diffStyle")?.as_str().map(str::to_owned)));
    if let Some(ds) = diff_style.filter(|s| matches!(s.as_str(), "unified" | "split")) {
        push("plugin.review", "diff", json::pair("diffStyle", Value::String(ds)));
    }

    // 7. `plugin.review.panel` (fallback `review-panel-v2.expandMode`) -> `plugin.review / panel`
    let expand_mode = read_renderer_plugin(state, "review", "panel")?
        .and_then(|v| v.get("expandMode")?.as_str().map(str::to_owned))
        .or_else(|| raw_review_panel.and_then(|r| r.get("expandMode")?.as_str().map(str::to_owned)));
    if let Some(em) = expand_mode.filter(|s| matches!(s.as_str(), "expand" | "collapse")) {
        push("plugin.review", "panel", json::pair("expandMode", Value::String(em)));
    }

    // 9. `plugin.browser`: preferences (`links`, `agentPages`, `advanced`, `remoteSignIns`) + `rune.sitePermissions`
    let mut browser_prefs = Map::new();
    if let Some(bp) = read_renderer_plugin(state, "browser", "preferences")?
        && let Some(obj) = bp.as_object()
    {
        copy_bool_keys(obj, &mut browser_prefs, &["links", "agentPages", "advanced"]);
    }
    if let Some(on) = read_main_plugin_strict(state, "browser", "remote-sign-ins")?.into_option().and_then(parse_bool_or_enabled) {
        browser_prefs.insert("remoteSignIns".into(), Value::Bool(on));
    }
    if !browser_prefs.is_empty() {
        push("plugin.browser", "preferences", Value::Object(browser_prefs));
    }
    if let Some(sp) = read_main_plugin_strict(state, "browser", "site-permissions")?.into_option()
        && let Some(clean) = sanitize_site_permissions(&sp)
    {
        push("plugin.browser", "rune.sitePermissions", clean);
    }

    Ok(rows)
}

fn parse_clean_origin_url(raw: &str, max_len: usize) -> Option<(&str, url::Url)> {
    let (trimmed, parsed) = parse_trimmed_url(raw, max_len)?;
    if !parsed.username().is_empty()
        || parsed.password().is_some()
        || parsed.query().is_some()
        || parsed.fragment().is_some()
    {
        return None;
    }
    Some((trimmed, parsed))
}

fn sanitize_site_permissions(v: &Value) -> Option<Value> {
    let out: Vec<Value> = v
        .as_array()?
        .iter()
        .take(MAX_SITE_PERMS)
        .filter_map(|item| {
            let obj = item.as_object()?;
            let origin = canonical_persistable_origin(obj.get("origin")?.as_str()?)?;
            let perm = obj.get("permission")?.as_str().filter(|p| ALLOWED_SITE_PERMISSIONS.contains(p))?;
            let setting = obj.get("setting")?.as_str().filter(|s| matches!(*s, "allow" | "block"))?;
            Some(json::obj(&mut [("origin", Value::String(origin)), ("permission", Value::from(perm)), ("setting", Value::from(setting))]))
        })
        .collect();
    (!out.is_empty()).then_some(Value::Array(out))
}

/// Matches Rune's persistence gate (`crates/browser-pane/src/prompts/store.rs:270-272`):
/// - Rejects `oc-preview:`, non-loopback `http:`, userinfo, query, fragment, backslash, and paths.
/// - Allows `https:` or loopback `http:` (`localhost`, `<label>.localhost`, `127.0.0.0/8`, `[::1]`).
/// - Returns canonical `origin.ascii_serialization()`.
fn canonical_persistable_origin(raw: &str) -> Option<String> {
    let (trimmed, parsed) = parse_clean_origin_url(raw, 512)?;
    if (parsed.path() != "/" && !parsed.path().is_empty()) || trimmed.ends_with('/') {
        return None;
    }
    let host = parsed.host()?;
    let allowed = match parsed.scheme() {
        "https" => true,
        "http" => match host {
            url::Host::Ipv4(v4) => v4.is_loopback(),
            url::Host::Ipv6(v6) => v6.is_loopback(),
            url::Host::Domain(d) => {
                d.eq_ignore_ascii_case("localhost")
                    || (d.len() > ".localhost".len() && d.as_bytes()[d.len() - ".localhost".len()..].eq_ignore_ascii_case(b".localhost") && !d.starts_with('.'))
            }
        },
        _ => false,
    };
    if !allowed {
        return None;
    }
    let canon = parsed.origin().ascii_serialization();
    (canon != "null" && trimmed.eq_ignore_ascii_case(&canon)).then_some(canon)
}
