//! Settings › Models (`settings/models/models.tsx`): every model the server lists, by provider,
//! each with a switch that shows or hides it in the model list, a search over them, and each
//! provider folding shut.

mod cache;

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::hash::{DefaultHasher, Hash, Hasher};
use std::rc::Rc;
use std::time::Duration;

use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use opencode_ui::popup::{self, Item, Menu, PopupHost};
use opencode_ui::virtual_key::with_prefixed_key;
use opencode_ui::widgets::{self, badge};
use opencode_ui::model_paint::Event as PaintEvent;
use rune::{Align, Cursor, Drag, DragHandler, El, Phase, PointerButton, Tx, WakeKey, col, el, icon, row, text};
use rune_kit::Switch;
use rune_theme_opencode::icons as ic;
use serde_json::{Value, json};
use opencode_ui::palette::{Pal, kit};
use opencode_kit::model::Model;

use super::{NAME, NAME_REGULAR, catalog, filter_field, header_with, page, tab_no_results};
use crate::host::SettingsHost;
use crate::stored;

type FoldCache = Option<(Option<String>, HashSet<String>)>;

/// The providers folded shut, kept per server under Desktop's global
/// `settings-v2.models.providers` (`collapsed`, by provider): read the first time Models
/// draws for each server, written on each fold.
#[derive(Default)]
pub struct Folds {
    cache: RefCell<FoldCache>,
    last_mounted: Cell<Option<(usize, u64)>>,
}

impl Folds {
    fn load(srv: Option<&str>) -> HashSet<String> {
        srv.map(|base| {
            let all = read();
            all[base]["collapsed"]
                .as_object()
                .or_else(|| all["collapsed"].as_object())
                .into_iter()
                .flatten()
                .filter(|(_, shut)| shut.as_bool() == Some(true))
                .map(|(provider, _)| provider.clone())
                .collect()
        })
        .unwrap_or_default()
    }

    fn with<R>(&self, s: &dyn SettingsHost, f: impl FnOnce(&HashSet<String>) -> R) -> R {
        let srv = server(s);
        {
            let cache = self.cache.borrow();
            if let Some((cached, shut)) = cache.as_ref()
                && *cached == srv
            {
                return f(shut);
            }
        }
        let loaded = Self::load(srv.as_deref());
        let mut cache = self.cache.borrow_mut();
        let entry = cache.insert((srv, loaded));
        f(&entry.1)
    }

    /// Folds `provider` shut, or open again, and saves the folds.
    fn toggle(s: &mut dyn SettingsHost, provider: &str) {
        let mut shut = s.settings_pages().collapsed.with(s, Clone::clone);
        if !shut.remove(provider) {
            shut.insert(provider.to_owned());
        }
        Self::save(s, shut);
    }

    /// Expands only the specified keys so the saved layout of other providers is kept (`models.tsx:135`).
    fn expand(s: &mut dyn SettingsHost, providers: &[&str]) {
        let mut shut = s.settings_pages().collapsed.with(s, Clone::clone);
        let mut changed = false;
        for p in providers {
            changed |= shut.remove(*p);
        }
        if changed {
            Self::save(s, shut);
        }
    }

    fn save(s: &mut dyn SettingsHost, shut: HashSet<String>) {
        let srv = server(s);
        if let Some(base) = srv.as_deref() {
            let collapsed: serde_json::Map<String, Value> = shut.iter().map(|p| (p.clone(), Value::Bool(true))).collect();
            opencode_platform::storage::update_json(stored::GLOBAL, KEY, |all| {
                all.insert(base.to_owned(), json!({ "collapsed": collapsed }));
            });
        }
        s.settings_pages_mut().collapsed = Folds { cache: RefCell::new(Some((srv, shut))), last_mounted: Cell::new(None) };
    }
}

const KEY: &str = "settings-v2.models.providers";

fn read() -> Value {
    opencode_platform::storage::read_json(stored::GLOBAL, KEY).unwrap_or_else(|| json!({}))
}

/// The server the folds are kept for; none while nothing persists (headless, a fixture).
fn server(s: &dyn SettingsHost) -> Option<String> {
    s.persists().then(|| s.live_server_base()).flatten()
}

// `packages/app/src/providers/catalog/order.ts` (`opencode#66736`).
pub(super) const POPULAR: [&str; 9] = ["openai", "anthropic", "google", "openrouter", "deepseek", "xai", "groq", "github-copilot", "mistral"];

/// Groups non-speed models by provider in Desktop's order (popular providers first, then by
/// provider display name, then by model name), optionally filtered by `query`.
pub(super) fn group_models<'a>(models: &'a [Model], query: &str) -> Vec<(String, Vec<&'a Model>)> {
    if models.is_empty() {
        return Vec::new();
    }
    let query = opencode_search::model_search::Query::new(query);
    let order = cache::sorted_non_speed_order(models);
    let mut out: Vec<(String, Vec<&Model>)> = Vec::new();
    for &idx in order.iter() {
        let m = &models[idx];
        if query.score(&[m.group.as_ref(), m.name.as_ref(), m.id()]).is_none() {
            continue;
        }
        match out.last_mut() {
            Some((p, items)) if p.as_str() == m.provider() => items.push(m),
            _ => out.push((m.provider().to_owned(), vec![m])),
        }
    }
    out
}

/// The models the search finds, each provider's together by name.
fn groups(s: &dyn SettingsHost) -> Vec<(String, Vec<&Model>)> {
    let query = s.settings_pages().search.text.trim();
    group_models(s.models(), query)
}

fn toggle_provider_fold(s: &mut dyn SettingsHost, provider: &str, tx: &mut Tx) {
    tx.instant();
    Folds::toggle(s, provider);
}

fn toggle_model_visibility(s: &mut dyn SettingsHost, key: &str, visible: bool, tx: &mut Tx) {
    // Only a pointer click can duplicate a painted press. A drag ending away from its
    // origin produces no click, so never consume the next keyboard or accessibility action.
    if tx.press_point().is_some() && !tx.touch_tap() && consume_paint_click(s) {
        return;
    }
    tx.instant();
    s.set_model_visibility(key, visible);
}

fn consume_paint_click(s: &mut dyn SettingsHost) -> bool {
    let paint = &mut s.settings_pages_mut().models_paint;
    if !paint.suppresses_click() {
        return false;
    }
    let _ = paint.step(PaintEvent::ClickConsumed);
    true
}

fn paint_model_drag(s: &mut dyn SettingsHost, key: &str, shown: bool, d: &mut Drag, tx: &mut Tx) {
    if d.touch() || tx.button() != PointerButton::Primary {
        return tx.live_only();
    }
    let point = d.window_point();
    let from = d.data_xy();
    d.set_data_xy(point);
    match d.phase {
        Phase::Down => {
            let paint = &mut s.settings_pages_mut().models_paint;
            if let Some(effect) = paint.step(PaintEvent::RowPressed { key, visible: shown }) {
                tx.instant();
                s.set_model_visibility(&effect.key, effect.visible);
            }
            return;
        }
        Phase::Up if d.cancelled() => {
            let _ = s.settings_pages_mut().models_paint.step(PaintEvent::PointerCancelled);
            return tx.live_only();
        }
        Phase::Move | Phase::Up => {}
    }

    // A release can carry the last bit of travel, even without a preceding Move.
    let effects = s.settings_pages().models_paint.sweep(from, point, &|key, visible| {
        s.models().iter().find(|m| m.key.as_ref() == key).is_some_and(|m| s.model_visible(m) != visible)
    });
    if d.phase == Phase::Up {
        let _ = s.settings_pages_mut().models_paint.step(PaintEvent::PointerReleased);
    }
    if effects.is_empty() {
        return tx.live_only();
    }
    tx.instant();
    for effect in effects {
        s.set_model_visibility(&effect.key, effect.visible);
    }
}

fn set_provider_visibility(s: &mut dyn SettingsHost, provider: &str, visible: bool, free: bool, tx: &mut Tx) {
    tx.instant();
    let keys: Vec<String> = s
        .models()
        .iter()
        .filter(|m| !m.is_speed() && m.provider() == provider && m.free() == free)
        .map(|m| m.key.to_string())
        .collect();
    for key in keys {
        s.set_model_visibility(&key, visible);
    }
}

#[inline(never)]
fn retain_mounted_models(s: &dyn SettingsHost, split: &opencode_kit::model::FreeSplit<'_>, searching: bool) {
    let pages = s.settings_pages();
    pages.collapsed.with(s, |collapsed| {
        let open = |key: &str| searching || !collapsed.contains(key);
        let mut h = DefaultHasher::new();
        let mut count = 0usize;
        for g in split.groups.iter().chain(&split.free) {
            if open(&g.category) {
                for m in &g.items {
                    m.key.hash(&mut h);
                    count += 1;
                }
            }
        }
        let stamp = (count, h.finish());
        if pages.collapsed.last_mounted.get() != Some(stamp) {
            // A search or fold can put a new row at an unmounted row's old coordinates.
            if count == 0 {
                pages.models_paint.retain_keys(|_| false);
            } else {
                let mut mounted: HashSet<&str> = HashSet::with_capacity(count);
                for g in split.groups.iter().chain(&split.free) {
                    if open(&g.category) {
                        mounted.extend(g.items.iter().map(|m| m.key.as_ref()));
                    }
                }
                pages.models_paint.retain_keys(|key| mounted.contains(key));
            }
            pages.collapsed.last_mounted.set(Some(stamp));
        }
    })
}

#[inline(never)]
fn models_empty_state(p: &Pal, searching: bool, query: &str) -> El {
    if searching {
        tab_no_results(p, "settings-models-empty", query)
    } else {
        row().key("settings-models-empty").w_full().py(48.0).center().child(text(t!("dialog.model.empty")).font(NAME_REGULAR).color(p.muted))
    }
}

#[inline(never)]
fn models_page_frame(p: &Pal, switcher: Option<El>, filter: El, sections: Vec<El>) -> El {
    let body = col().key("settings-models").w_full().gap(12.0).children(sections);
    let head = col().w_full().gap(24.0)
        .child(header_with(p, t!("settings.models.title"), t!("settings.models.description"), switcher))
        .child(filter);
    page(p, "settings-models-page", head, body)
}

#[inline(never)]
fn is_section_open(s: &dyn SettingsHost, key: &str, searching: bool) -> bool {
    searching || !s.settings_pages().collapsed.with(s, |collapsed| collapsed.contains(key))
}

const PROVIDER_KEY_PREFIX: &str = "settings-models-provider-";
const GROUP_MENU_KEY_PREFIX: &str = "settings-models-group-menu-";

#[inline(never)]
fn provider_trigger_key(category: &str) -> String {
    format!("settings-models-trigger-{category}")
}

#[inline(never)]
fn apply_provider_visibility_pick(s: &mut dyn SettingsHost, pid: &str, free: bool, picked: Option<&str>, tx: &mut Tx) {
    match picked {
        Some("enable") => set_provider_visibility(s, pid, true, free, tx),
        Some("disable") => set_provider_visibility(s, pid, false, free, tx),
        _ => {}
    }
}

#[inline(never)]
fn record_model_rect(s: &dyn SettingsHost, key: &str, rect: [f32; 4], tx: &mut Tx) {
    s.settings_pages().models_paint.record_rect(key, rect);
    tx.live_only();
}

#[inline(never)]
pub fn view<H: SettingsHost + PopupHost + 'static>(s: &H, p: &Pal) -> El {
    let searching = !s.settings_pages().search.text.trim().is_empty();
    let split = opencode_kit::model::split_free_models(groups(s));
    retain_mounted_models(s, &split, searching);
    let mut sections = Vec::new();
    if !s.settings().model_roles() {
        sections.push(super::roles::title_model_section(s, p));
    }
    if split.groups.is_empty() && split.free.is_none() {
        sections.push(models_empty_state(p, searching, &s.settings_pages().search.text));
    } else {
        for g in &split.groups {
            sections.push(group(s, p, &g.category, &g.items, false, is_section_open(s, &g.category, searching), searching));
        }
        if let Some(free) = &split.free {
            sections.push(group(s, p, &free.category, &free.items, true, is_section_open(s, &free.category, searching), searching));
        }
    }
    let filter = filter_field::<H>(p, "settings-models-search", t!("dialog.model.search.placeholder"), &s.settings_pages().search, |st| &mut st.search);
    models_page_frame(p, super::servers::switcher(s, p), filter, sections)
}

#[inline(never)]
fn section_header_trigger_face(p: &Pal, key: &str, icon_el: El, title: &str, badge_text: Option<&str>, open: bool) -> El {
    let mut label = row().gap(8.0).center_y().child(icon_el).child(text(title.to_owned()).font(NAME).color(p.text));
    if let Some(ws) = badge_text {
        label = label.child(badge(p, ws));
    }
    row().key(key.to_owned()).role("button").label(title.to_owned()).expanded(open)
        .shrink().min_w(0.0).h(28.0).pt(4.0).pr(8.0).pb(4.0).pl(4.0).gap(4.0).center_y().radius(4.0).focus_default(p)
        .child(
            el().size(20.0, 20.0).center()
                // `.settings-models-group-chevron` (`provider-group.tsx:100`): default 16 pt `<Icon name="chevron-down" />`.
                .child(opencode_ui::style::turn_icon(icon(&ic::CHEVRON_DOWN, 16.0).color(p.icon_muted), if open { 0.0 } else { -std::f32::consts::FRAC_PI_2 }).mirror_in_rtl()),
        )
        .child(label)
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn section_header_trigger<H: SettingsHost + 'static>(
    p: &Pal,
    key: &str,
    fold_key: String,
    icon_el: El,
    title: String,
    badge_text: Option<&str>,
    open: bool,
    searching: bool,
) -> El {
    let trigger = section_header_trigger_face(p, key, icon_el, &title, badge_text, open);
    if searching {
        trigger.disabled(true)
    } else {
        trigger.hover(p.layer2).on_press(move |s: &mut H, tx: &mut Tx| toggle_provider_fold(s, &fold_key, tx))
    }
}

#[inline(never)]
fn models_digest(s: &dyn SettingsHost, models: &[&Model]) -> u64 {
    let mut h = DefaultHasher::new();
    models.len().hash(&mut h);
    for m in models {
        (&*m.key, &*m.name, s.model_visible(m)).hash(&mut h);
    }
    h.finish()
}

#[inline(never)]
fn build_provider_visibility_menu() -> Menu {
    Menu::new(t!("common.moreOptions")).align(Align::End).gap(4.0)
        .item(Item::new("enable", t!("settings.models.enableAll")))
        .item(Item::new("disable", t!("settings.models.disableAll")))
}

/// Provider header `⋯` menu offering bulk Enable all / Disable all models
/// (`ProviderVisibilityMenu`, `provider-group.tsx:250-271`, `opencode#67756`).
#[inline(never)]
fn provider_visibility_menu<H: SettingsHost + PopupHost + 'static>(p: &Pal, anchor: String, provider: &str, free: bool, menu_open: bool) -> El {
    let (provider_for_menu, anchor_click) = (provider.to_owned(), anchor.clone());
    crate::dots_menu_button::<H>(p, anchor, 24.0, menu_open, move |s: &mut H, tx: &mut Tx| {
        let pid = provider_for_menu.clone();
        popup::open(s, build_provider_visibility_menu(), anchor_click.clone(), tx, move |s: &mut H, picked, tx| {
            apply_provider_visibility_pick(s, &pid, free, picked, tx);
        });
    })
}

/// A direct provider's section: its header folds it and offers the bulk visibility menu; its models
/// sit in a catalog list with their switches (`provider-group.tsx`, `opencode#67756`).
#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn group<H: SettingsHost + PopupHost + 'static>(
    s: &H,
    p: &Pal,
    category: &str,
    models: &[&Model],
    free: bool,
    open: bool,
    searching: bool,
) -> El {
    let menu_open = with_prefixed_key(GROUP_MENU_KEY_PREFIX, category, |a| s.popup().open_at(a));
    let provider_id = models.first().map_or(category, |m| m.provider());
    let group_name = (!free).then(|| models.first().map(|m| m.group.as_str()));
    let rows_hash = open.then(|| models_digest(s, models));
    let version = (
        category,
        provider_id,
        free,
        group_name,
        open,
        searching,
        menu_open,
        rows_hash,
        super::pal_key(p),
        opencode_i18n::locale().id(),
        opencode_ui::style::settled_software(),
    );
    with_prefixed_key(PROVIDER_KEY_PREFIX, category, |key| {
        rune::memo(key, version, || {
            let anchor = format!("{GROUP_MENU_KEY_PREFIX}{category}");
            build_group(s, p, category, models, free, open, searching, anchor, menu_open)
        })
    })
}

#[inline(never)]
fn group_display_name(category: &str, models: &[&Model], free: bool) -> String {
    // Free models sit in their own section labeled "OpenCode Free"; paid providers keep their own name (`provider-group.tsx:106-107`).
    if free {
        t!("provider.connect.opencode.freeName").to_owned()
    } else {
        models.first().map_or_else(|| category.to_owned(), |m| m.group.to_string())
    }
}

#[inline(never)]
fn group_frame(p: &Pal, trigger: El, dots: El, rows: Option<Vec<El>>) -> El {
    let mut section = col().w_full().gap(12.0).pb(if rows.is_some() { 12.0 } else { 0.0 })
        .child(row().key("settings-models-group-header").w_full().h(28.0).gap(8.0).center_y().justify_between().child(trigger).child(dots));
    if let Some(rows) = rows {
        section = section.child(catalog(p, "settings-models-list", rows));
    }
    section
}

#[inline(never)]
#[allow(clippy::too_many_arguments)]
fn build_group<H: SettingsHost + PopupHost + 'static>(
    s: &H, p: &Pal, category: &str, models: &[&Model], free: bool, open: bool, searching: bool, anchor: String, menu_open: bool,
) -> El {
    let provider_id = models.first().map_or(category, |m| m.provider());
    let name = group_display_name(category, models, free);
    let trigger = section_header_trigger::<H>(p, &provider_trigger_key(category), category.to_owned(), widgets::provider_mark(provider_id, p.icon), name, None, open, searching);
    let dots = provider_visibility_menu::<H>(p, anchor, provider_id, free, menu_open);
    let rows = open.then(|| models.iter().map(|m| model_row(s, p, m)).collect());
    group_frame(p, trigger, dots, rows)
}

#[inline(never)]
fn model_row<H: SettingsHost + 'static>(s: &H, p: &Pal, m: &Model) -> El {
    let shown = s.model_visible(m);
    let version = (&*m.key, &*m.name, shown, super::pal_key(p), opencode_i18n::locale().id());
    with_prefixed_key("settings-model-", &m.key, |key| {
        rune::memo(key, version, || build_model_row::<H>(p, m, shown))
    })
}

#[inline(never)]
fn model_row_frame(p: &Pal, name: &str, switch: El) -> El {
    row().w_full().py(16.0).gap(16.0).center_y().cursor(Cursor::Pointer)
        .child(text(name.to_owned()).font(NAME_REGULAR).color(p.text).grow(1.0).shrink().min_w(0.0).truncate().help_when_truncated(name.to_owned()).help_above())
        .child(switch)
}

#[inline(never)]
fn build_model_row<H: SettingsHost + 'static>(p: &Pal, m: &Model, shown: bool) -> El {
    let key: Rc<str> = Rc::from(m.key.as_ref());
    let (press_key, layout_key, drag_key) = (key.clone(), key.clone(), key.clone());
    // Rune delivers the drag to the innermost press target. Cover the switch itself as
    // well as its row, like the delegated pointerdown in packages/app/src/providers/models/paint.ts.
    let drag = DragHandler::new(move |s: &mut H, d, tx| paint_model_drag(s, &drag_key, shown, d, tx));
    let switch = Switch::new(shown).web().label(m.name.to_string()).hide_label()
        .on_toggle_tx(move |s: &mut H, tx: &mut Tx| toggle_model_visibility(s, &key, !shown, tx))
        .build(&kit(p))
        .on_drag_handler(drag.clone());
    model_row_frame(p, &m.name, switch)
        .on_layout_tx(move |s: &mut H, rect, tx: &mut Tx| record_model_rect(s, &layout_key, rect, tx))
        .on_drag_handler(drag)
        .on_press(move |s: &mut H, tx: &mut Tx| toggle_model_visibility(s, &press_key, !shown, tx))
}
