//! Settings › Plugins: the settings rows each running built-in plugin registered, under its name.

use rune::{El, col};

use crate::App;
use crate::palette::Pal;
use crate::plugin_host::icons::intern;
use crate::plugin_host::{Plugin, Tier, dormant};

const STABLE: bool = match option_env!("OPENCODE_RUNE_BUILD_CHANNEL") {
    Some(channel) => matches!(channel.as_bytes(), b"stable"),
    None => false,
};

fn show_dev_untracked(app: &App) -> bool {
    !STABLE || (cfg!(feature = "knobs") && rune::Tracked::untracked(&app.diag.knobs).open)
}

/// Scoped plugin surface version for the inline Settings `rune::region_with` boundary.
/// Tracks plugin lifecycle, settings pages/rows/tooltips, server auth actions on `Page::Servers`,
/// and rounded VM memory / console counts only while `Page::Extensions` is open.
pub(crate) fn settings_surfaces_version(app: &App) -> u64 {
    use std::hash::{Hash, Hasher};
    use crate::settings::pages::Page;

    let plugins = rune::Tracked::untracked(&app.plugins);
    let pages = app.kernel.slots.untracked(&crate::settings::SETTINGS_PAGES);
    let page = &pages.page;
    let on_extensions = matches!(page, Page::Extensions);
    let on_servers = matches!(page, Page::Servers);
    let on_local_server = pages.server.key.is_sidecar();
    let on_active_server = crate::servers::runtime::same_peer_key(&pages.server.key, crate::servers::runtime::active(app));
    let dev = show_dev_untracked(app);
    let mut h = std::hash::DefaultHasher::new();
    (
        crate::plugin_host::epoch(),
        *app.appearance_state.reduced_motion,
        rune::Tracked::version(&app.plugins),
        super::tooltip::slot_version_any(app, &["page:", "page-actions:", "setting:", "server:"]),
        crate::plugin_host::server_sources::version(),
        on_extensions.then(crate::plugin_host::console::version),
        on_local_server,
        on_active_server,
        dev,
    )
        .hash(&mut h);
    for pl in &plugins.list {
        let c = pl.half.contribs.borrow();
        let has_settings = !c.settings_pages.is_empty() || !c.settings.is_empty() || !c.menu_items.is_empty();
        drop(c);
        (pl.half.id.as_ref(), pl.life.listed(), pl.running(), pl.life.label(), pl.life.why()).hash(&mut h);
        if on_extensions && dev {
            pl.memory_bytes_split().hash(&mut h);
        }
        if has_settings || on_extensions || on_servers {
            pl.half.surface_version(pl.script()).hash(&mut h);
            for (key, deps) in pl.half.reads.borrow().iter() {
                if key.starts_with("page:")
                    || key.starts_with("page-actions:")
                    || key.starts_with("setting:")
                    || key.starts_with("server:")
                {
                    key.hash(&mut h);
                    for dep in deps {
                        super::surfaces::hash_dep_scoped(app, plugins, dep, &mut h);
                    }
                }
            }
        }
    }
    if on_servers {
        for c in crate::plugin_host::contributed_servers(app) {
            (
                c.key.as_str(),
                c.rec.state.as_str(),
                crate::plugin_host::servers::authenticating(c.key.as_str()),
                crate::plugin_host::servers::can_authenticate(c.key.as_str()),
            )
                .hash(&mut h);
        }
    }
    h.finish()
}

/// Settings › Plugins: the settings rows each running built-in plugin registered, under its name.
/// The host's own plugin inventory is not listed here; this app's plugin list is the server's.
pub fn settings_section(s: &App, p: &Pal) -> Option<El> {
    let server = &s.kernel.slots.get(&crate::settings::SETTINGS_PAGES).server.key;
    let is_own = server.is_sidecar();
    let is_active = crate::servers::runtime::same_peer_key(server, crate::servers::runtime::active(s));
    if !is_own && !is_active {
        return None;
    }
    let plugins = &rune::Tracked::untracked(&s.plugins).list;
    if plugins.is_empty() {
        return None;
    }
    let own_base = crate::servers::runtime::own_server().map(|srv| srv.base.trim_end_matches('/').to_owned());
    let target = server.as_str().trim_end_matches('/');
    let belongs = |lp: &Plugin| match lp.tier {
        Tier::Package => match lp.half.server.as_deref() {
            None => is_own,
            Some(srv) if is_own => own_base.as_deref() == Some(srv.trim_end_matches('/')),
            Some(srv) => srv.trim_end_matches('/') == target,
        },
        _ => true,
    };
    let own: Vec<El> = (0..plugins.len()).filter(|&i| belongs(&plugins[i])).filter_map(|i| plugin_rows(s, p, i)).collect();
    if own.is_empty() {
        return None;
    }
    Some(col().key("plugins-settings").w_full().gap(32.0).children(own))
}

/// The settings rows plugin `i` registered, under its name.
fn plugin_rows(s: &App, p: &Pal, i: usize) -> Option<El> {
    let lp = &rune::Tracked::untracked(&s.plugins).list[i];
    if !lp.running() {
        if !lp.half.contribs.borrow().settings.is_empty() {
            dormant::want_now(s, &lp.manifest.id);
        }
        return None;
    }
    let rows = super::surfaces::setting_rows(s, p, i);
    if rows.is_empty() {
        return None;
    }
    let card = crate::settings::settings_card(p, &format!("plugin-{}-settings", lp.manifest.id), rows.iter().map(|(k, t, d, c)| (k.clone(), t.as_str(), d.clone(), c.clone())));
    Some(crate::settings::section(p, intern(&lp.manifest.name), card))
}
