//! Live look-and-feel sliders: ⌥⇧⌘K, pick a region, drag a knob, and Copy puts the values on the
//! clipboard to paste back to an agent.

#[cfg(feature = "knobs")]
use opencode_ui::keymap::{Bind, is_bare_escape};
#[cfg(feature = "knobs")]
use rune::{KeyEvent, Tx};
#[cfg(feature = "knobs")]
use rune_knobs::Group;
use rune_knobs::Knob;

#[allow(unused_imports)]
pub use super::adapter::{CAPSULE_FILL, CAPSULE_RING};
pub use super::adapter::{
    knobs_apply_arg as apply_arg, knobs_apply_preset as apply_preset, knobs_key as key,
    knobs_layer as layer, knobs_open_key as open_key,
    knobs_persist as persist, knobs_restore as restore, knobs_time_scale as time_scale,
    knobs_toggle as toggle,
};
use super::host::{self, AppearanceHost};

/// The panel's knobs as agents read and move them (`knobs_list`, `knobs_set`, `knobs_reset`).
#[cfg(feature = "knobs")]
pub(crate) mod agent;

#[allow(unused_imports)]
pub use session_view::knobs::*;

/// The window's animation clock (Desktop's `motionGlobals.speed`): below 1 every animation runs
/// slower. The debug bar's SPEED cell steps it through 0.5x and 0.25x.
pub const SPEED: Knob = Knob::new("Speed", 0.25, 4.0, 1.0).step(0.05).about("Global animation speed");
/// Every animation at a quarter of its speed, on top of Speed (`motionGlobals.slow`).
pub const SLOW: Knob = Knob::choice("Slow motion (0.25x)", &["Off", "On"], 0).about("Run every animation at a quarter speed")
    .hints(&["Use the selected speed", "Slow the selected speed fourfold"]);

fn is_on(v: f32) -> bool { v > 0.5 }

/// Per-window persistence state for `s.diag.knobs`: last synced `(cell_id, version)` stamps so
/// idle frames do zero work, and launch CLI overrides (`--knob`, `--preset`, `--table-look`) so
/// one-shot launch flags never leak to disk unless the user moves a knob off its CLI value.
#[cfg(feature = "knobs")]
#[derive(Default)]
pub(crate) struct SavedKnobs {
    synced: std::cell::Cell<(u64, u64)>,
    cli: Vec<(&'static str, &'static str, f32)>,
}

/// Zero-sized placeholder when the `knobs` feature is disabled so `SAVED_KNOBS` remains registered.
#[cfg(not(feature = "knobs"))]
#[derive(Default)]
pub(crate) struct SavedKnobs;

pub(crate) static SAVED_KNOBS: opencode_kernel::Slot<SavedKnobs> = opencode_kernel::Slot::new();

const STORAGE_KEY: &str = "knobs";

/// What the window's animation clock runs at, from Speed and Slow motion.
#[cfg(feature = "knobs")]
pub(super) fn time_scale_host(host: &dyn AppearanceHost) -> f32 {
    host.knobs().get(&SPEED) * if host.knobs().get(&SLOW) > 0.5 { 0.25 } else { 1.0 }
}

#[cfg(feature = "knobs")]
const TABLES_GROUP: Group =
    Group::new("Tables", "timeline", &[TABLE_SURFACE, TABLE_WIDTH]);
#[cfg(feature = "knobs")]
const TILES_GROUP: Group =
    Group::new("Tiles", "timeline", &[TILE_STYLE, TILE_RUNNING]);

/// Core knob groups in canonical panel order. Listing them explicitly instead of using
/// `rune_register` keeps the registry populated on `wasm32` too, where `linkme` falls back to an
/// empty slice. Cross-feature groups are appended from `adapter::EXTRA_KNOB_GROUPS`.
#[cfg(feature = "knobs")]
const BASE_GROUPS: &[Group] = &[
    Group::new("Global", "window", &[SPEED, SLOW]),
    session_view::jump::GROUP,
    opencode_pickers::knobs::CHROME,
    TABLES_GROUP,
    TILES_GROUP,
    session_view::media::knobs::GROUP,
];

#[cfg(feature = "knobs")]
fn build_groups() -> Vec<Group> {
    let extra = super::adapter::EXTRA_KNOB_GROUPS;
    let mut all = Vec::with_capacity(BASE_GROUPS.len() + extra.len());
    all.extend_from_slice(BASE_GROUPS);
    all.extend_from_slice(extra);
    all
}

/// The knob groups the panel shows, in order. Each is defined in the module it tunes.
#[cfg(feature = "knobs")]
pub fn groups() -> &'static [Group] {
    static ALL: std::sync::OnceLock<Vec<Group>> = std::sync::OnceLock::new();
    ALL.get_or_init(build_groups)
}

/// Active knob groups for `host`.
#[cfg(feature = "knobs")]
pub(super) fn visible_groups(_: &dyn AppearanceHost) -> &'static [Group] {
    groups()
}

#[cfg(feature = "knobs")]
fn persists_knob(group: &Group, knob: &Knob) -> bool {
    group.name != "Global"
        && !super::adapter::NON_PERSISTED_KNOBS.contains(&knob.name)
}

#[cfg(feature = "knobs")]
fn stored_value(knobs: &rune_knobs::Knobs, knob: &Knob) -> f32 {
    knobs.get(knob)
}

#[cfg(feature = "knobs")]
fn note_cli_override(host: &mut dyn AppearanceHost, group: &Group, knob: &Knob) {
    if !persists_knob(group, knob) {
        return;
    }
    let val = stored_value(host.knobs_untracked(), knob);
    let cli = &mut host.saved_knobs_mut().cli;
    if let Some(entry) = cli.iter_mut().find(|(g, k, _)| *g == group.name && *k == knob.name) {
        entry.2 = val;
    } else {
        cli.push((group.name, knob.name, val));
    }
}

#[cfg(feature = "knobs")]
fn set_cli_knob(host: &mut dyn AppearanceHost, group: &Group, knob: &Knob, value: f32) {
    host.knobs_mut().set(knob, value);
    note_cli_override(host, group, knob);
}

/// Removes any legacy `Sources` entry from `rune.dev` (`knobs`) and migrates valid values into
/// `settings.sources` when unset, returning `true` if the key was present.
fn migrate_legacy_sources(
    host: &mut dyn AppearanceHost,
    map: &mut serde_json::Map<String, serde_json::Value>,
) -> bool {
    let legacy_sources = map.remove(SOURCES_ENABLED.name);
    if let Some(raw) = &legacy_sources
        && host.settings().sources.is_none()
        && let Some(v) = raw.as_f64().map(|v| v as f32)
        && v.is_finite()
        && (SOURCES_ENABLED.min..=SOURCES_ENABLED.max).contains(&v)
    {
        host::change_settings(host, |x| x.sources = Some(is_on(v)));
    }
    legacy_sources.is_some()
}

fn write_or_delete_knobs(
    host: &dyn AppearanceHost,
    map: serde_json::Map<String, serde_json::Value>,
) {
    if map.is_empty() {
        host.dev_storage_delete(STORAGE_KEY);
    } else {
        host.dev_storage_set_json_owned(STORAGE_KEY, serde_json::Value::Object(map));
    }
}

/// Restores saved non-default ⌥⇧⌘K knob overrides from `rune.dev` (`knobs`) on live launches.
/// Out-of-range choice indices (such as options pruned after a bakeoff) stay at `knob.default`
/// instead of clamping to the last surviving option.
#[cfg(feature = "knobs")]
pub(super) fn restore_host(host: &mut dyn AppearanceHost) {
    if let Some(serde_json::Value::Object(mut map)) = host.dev_storage_json(STORAGE_KEY) {
        let migrated = migrate_legacy_sources(host, &mut map);
        for g in groups() {
            for knob in g.knobs {
                if persists_knob(g, knob)
                    && let Some(v) = map.get(knob.name).and_then(serde_json::Value::as_f64)
                {
                    let v = v as f32;
                    if !v.is_finite()
                        || (!knob.labels.is_empty() && !(knob.min..=knob.max).contains(&v))
                    {
                        continue;
                    }
                    host.knobs_mut().set(knob, v);
                }
            }
        }
        if migrated {
            write_or_delete_knobs(host, map);
        }
    }
    host.saved_knobs_untracked().synced.set(host.knobs_stamp());
}

/// Migrates any legacy `Sources` entry from `rune.dev` (`knobs`) into `settings.sources` when the
/// `knobs` feature is disabled, leaving all other stored knob entries untouched.
#[cfg(not(feature = "knobs"))]
pub(super) fn restore_host(host: &mut dyn AppearanceHost) {
    if let Some(serde_json::Value::Object(mut map)) = host.dev_storage_json(STORAGE_KEY)
        && migrate_legacy_sources(host, &mut map)
    {
        write_or_delete_knobs(host, map);
    }
}

/// Marks the current `knobs` and `settings` versions as synced so startup CLI overrides
/// apply only to this run without overwriting saved overrides on disk.
/// Saves non-default ⌥⇧⌘K knob overrides to `rune.dev` (`knobs`) when `knobs` changes,
/// skipping any knob still at its launch CLI override
/// (`--knob`, `--preset`, `--table-look`). `Reset` (returning knobs to defaults) deletes the
/// stored entry cleanly.
#[cfg(feature = "knobs")]
pub(super) fn persist_host(host: &dyn AppearanceHost) {
    let mark = host.knobs_stamp();
    let saved = host.saved_knobs_untracked();
    if saved.synced.get() == mark {
        return;
    }
    saved.synced.set(mark);
    let knobs = host.knobs_untracked();
    let mut out = serde_json::Map::new();
    for g in groups() {
        for knob in g.knobs {
            if !persists_knob(g, knob) {
                continue;
            }
            let v = stored_value(knobs, knob);
            if !v.is_finite()
                || (v - knob.default).abs() <= 1e-4
                || saved
                    .cli
                    .iter()
                    .any(|(cg, ck, cv)| *cg == g.name && *ck == knob.name && (v - *cv).abs() <= 1e-4)
            {
                continue;
            }
            if let Some(num) = serde_json::Number::from_f64(f64::from(v)) {
                out.insert(knob.name.to_owned(), serde_json::Value::Number(num));
            }
        }
    }
    if out.is_empty() {
        host.dev_storage_delete(STORAGE_KEY);
    } else {
        host.dev_storage_set_json_owned(STORAGE_KEY, serde_json::Value::Object(out));
    }
}

/// Applies `--table-look <name>` at launch without persisting the one-shot CLI choice.
#[cfg(feature = "knobs")]
pub(super) fn apply_table_look_host(host: &mut dyn AppearanceHost, name: &str) {
    use opencode_ui::readability::TableLook;
    let idx = match TableLook::parse(name) {
        TableLook::Flat => 0.0,
        TableLook::ConsoleV2 => 1.0,
        TableLook::TonalTray => 2.0,
        TableLook::Hairline => 3.0,
        TableLook::LegacyTray => {
            opencode_ui::readability::set_default_table_look(TableLook::LegacyTray);
            return;
        }
    };
    set_cli_knob(host, &TABLES_GROUP, &TABLE_SURFACE, idx);
}

#[cfg(all(not(feature = "knobs"), not(target_arch = "wasm32")))]
pub(super) fn apply_table_look_host(_host: &mut dyn AppearanceHost, name: &str) {
    use opencode_ui::readability::TableLook;
    if matches!(TableLook::parse(name), TableLook::LegacyTray) {
        opencode_ui::readability::set_default_table_look(TableLook::LegacyTray);
    }
}

#[cfg(all(not(feature = "knobs"), target_arch = "wasm32"))]
#[inline]
pub(super) fn apply_table_look_host(_host: &mut dyn AppearanceHost, _name: &str) {}

/// Applies a preset by name (`--preset` on the command line) when an active group declares one.
#[cfg(feature = "knobs")]
pub(super) fn apply_preset_host(host: &mut dyn AppearanceHost, name: &str) {
    let name = if name.eq_ignore_ascii_case("desktop") { "Default" } else { name };
    let Some(g) = groups().iter().find(|g| !g.presets.is_empty() && host.knobs().preset(g, name).is_some()) else {
        return;
    };
    host.knobs_mut().apply(g, name);
    for knob in g.knobs {
        note_cli_override(host, g, knob);
    }
}

/// Sets one knob from `--knob <name>=<value>`: `name` is its key (`Sources`) or its panel label,
/// `value` a choice's label (`On`) or a number. An unknown knob or value changes nothing.
#[cfg(feature = "knobs")]
pub(super) fn apply_arg_host(host: &mut dyn AppearanceHost, pair: &str) {
    let Some((name, value)) = pair.split_once('=') else { return };
    let matches_name = |k: &Knob| k.name.eq_ignore_ascii_case(name) || k.label.eq_ignore_ascii_case(name);
    let found = groups()
        .iter()
        .flat_map(|g| g.knobs.iter().map(move |k| (g, k)))
        .find(|(_, k)| matches_name(k))
        .or_else(|| host.story_knob(name));
    let Some((group, knob)) = found else { return };
    let v = knob
        .labels
        .iter()
        .position(|l| l.eq_ignore_ascii_case(value))
        .map(|i| i as f32)
        .or_else(|| value.parse::<f32>().ok().filter(|x| x.is_finite()));
    if let Some(v) = v {
        set_cli_knob(host, group, knob, v);
    }
}

/// Toggles the ⌥⇧⌘K tuning layer when built with the `knobs` feature.
#[cfg(feature = "knobs")]
pub(super) fn toggle_host(host: &mut dyn AppearanceHost, tx: &mut Tx) -> bool {
    host.knobs_mut().toggle();
    tx.instant();
    true
}

#[cfg(feature = "knobs")]
fn plain_escape(ev: &KeyEvent) -> bool {
    ev.key == rune::Key::Escape && ev.mods == rune::Mods::default()
}

/// What an open tuning layer takes besides its own panel: unmodified `Escape` closes an open
/// knobs menu first, then the layer, and `⌃⌥[` / `⌃⌥]` (`Ctrl+Alt+Shift+[` /
/// `Ctrl+Alt+Shift+]` on Windows and Linux) cycles through visible groups. Focused inputs own
/// their keys, so they call this too.
#[cfg(feature = "knobs")]
pub(super) fn open_key_host(host: &mut dyn AppearanceHost, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !host.knobs().open {
        return false;
    }
    // `rune_knobs::key` closes the menu or the layer; its slide motion is not wanted here.
    if plain_escape(ev) {
        if !rune_knobs::key(host.knobs_mut(), ev) {
            return false;
        }
        tx.instant();
        return true;
    }
    if !(ev.mods.ctrl || ev.mods.cmd) || !ev.mods.alt || tx.key_modifier_state().alt_graph() {
        return false;
    }
    // A focused host input's IME composition owns these chords: `[` and `]` are text there.
    if host.ime_composing() {
        return false;
    }
    static KEYBINDS: std::sync::OnceLock<(rune::Keybind, rune::Keybind, rune::Keybind)> =
        std::sync::OnceLock::new();
    let (prev, next, toggle) = KEYBINDS.get_or_init(|| {
        (rune_knobs::prev_group_keybind(), rune_knobs::next_group_keybind(), rune_knobs::keybind())
    });
    if toggle.matches_tx(ev, tx) || !(prev.matches_tx(ev, tx) || next.matches_tx(ev, tx)) {
        return false;
    }
    let groups = visible_groups(host);
    rune_knobs::key_groups(host.knobs_mut(), groups, ev, tx)
}

/// ⌥⇧⌘K (`Ctrl+Alt+Shift+K` on Windows and Linux) toggles the layer; while open it also takes
/// the keys [`open_key`] handles.
#[cfg(feature = "knobs")]
pub(super) fn key_host(host: &mut dyn AppearanceHost, ev: &KeyEvent, tx: &mut Tx) -> bool {
    if !is_bare_escape(ev, tx) && !tx.key_modifier_state().alt_graph() && Bind::Knobs.matches_tx(ev, tx) {
        return toggle_host(host, tx);
    }
    open_key_host(host, ev, tx)
}

