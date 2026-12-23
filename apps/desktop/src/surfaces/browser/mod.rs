//! Shared embedded WebView host used by PDF previews, MCP Apps, and plugin embeds.
//!
//! The standalone browser feature (its plugin, tabs, history, automation RPC, and settings)
//! has been removed. What remains is the single host that those other surfaces share; builds
//! without the engine report `EngineStatus::Unsupported` and render their own fallback cards.

pub mod links;
pub mod view;

#[cfg(not(target_arch = "wasm32"))]
mod native {
    use opencode_kit::servers::ServerKey;
    use rune::{Tx, Waker};

    use super::view;
    use crate::App;
    use crate::Route;

    #[derive(Default)]
    pub struct BrowserPane {
        pub host: browser_pane::BrowserHost,
    }

    impl App {
        /// Resolves the canonical `ServerKey` that owns session `sid`, checking the checked-out
        /// server first (route, open non-draft tab, or loaded session), then the session's
        /// recorded server before falling back to `active`.
        pub fn browser_server_for_session(&self, sid: Option<&str>) -> ServerKey {
            let active = crate::servers::runtime::active(self);
            if let Some(id) = sid {
                let on_active = matches!(&*self.route, Route::Session { server, id: rid } if server == active && rid == id)
                    || self.tabs.iter().any(|t| !t.is_draft() && t.server == *active && t.id == id)
                    || self.session_untracked(id).is_some();
                if on_active {
                    return active.clone();
                }
                if let Some(k) = crate::servers::runtime::session_server_key(self, id) {
                    return k;
                }
            }
            active.clone()
        }

        /// Whether `url` clicked in session `sid` may be handed to the local OS default browser:
        /// refuses non-HTTP(S), credentialed URLs, and any local/loopback URL on a remote server.
        pub fn external_url_allowed_for_session(&self, sid: Option<&str>, url: &str) -> bool {
            let Some(clean) = external_url(url) else { return false };
            let remote = !crate::servers::runtime::is_local_sidecar(&self.browser_server_for_session(sid));
            !(remote && is_local_or_loopback_http_url(clean))
        }

        /// The page a browser tab would show, when the default browser can safely open it.
        /// Standalone browser tabs no longer exist, so there is never one to open.
        pub fn browser_tab_external_url(&self, _id: u64) -> Option<String> {
            None
        }

        pub fn open_browser_tab_externally(&mut self, _id: u64, _tx: &mut Tx) {}

        /// Stored side-tab keys are visible on the active server; browser strip keys are gone.
        pub fn side_tab_on_active_server(&self, key: &str) -> bool {
            let Some((plugin, tid)) = crate::panels::split_panel_key(key) else {
                return true;
            };
            if plugin == crate::surfaces::mcp_apps::PLUGIN {
                return crate::surfaces::mcp_apps::panel_tab_on_active_server(self, tid);
            }
            true
        }

        pub fn setup_browser(&mut self, waker: Waker) {
            self.workspace_panes.browser.host.set_waker(waker);
        }

        pub fn browser_links_in_opencode(&self) -> bool {
            false
        }

        pub fn browser_agent_pages_enabled(&self) -> bool {
            false
        }

        pub(crate) fn browser_unsupported(&self) -> bool {
            !self.use_mock_browser() && matches!(self.workspace_panes.browser.host.status(), browser_pane::EngineStatus::Unsupported)
        }

        pub(crate) fn use_mock_browser(&self) -> bool {
            crate::headless() && self.fixture_run.stage.is_some()
        }

        pub(crate) fn browser_rpc_enabled(&self) -> bool {
            false
        }

        pub fn browser_plugin_ready(&self) -> bool {
            false
        }

        pub fn opens_as_page(&self, _path: &str) -> bool {
            false
        }

        pub fn opens_as_page_for_session(&self, _sid: Option<&str>, _path: &str) -> bool {
            false
        }

        pub fn can_preview_in_browser_for_session(&self, _sid: Option<&str>) -> bool {
            false
        }

        pub fn active_browser_tab_id(&self) -> Option<u64> {
            None
        }

        pub fn focused_browser_pane(&self, _field: bool) -> Option<crate::panels::SessionPane> {
            None
        }

        pub fn focus_browser_page(&mut self, _id: u64) {}

        pub fn browser_tab_asking(&self, _id: u64) -> bool {
            false
        }

        pub fn browser_tab_unseen(&self, _id: u64) -> bool {
            false
        }

        pub fn browser_heard_stamp(&self) -> u64 {
            0
        }

        pub fn session_browser_heard(&self, _server: &ServerKey, _sid: &str) -> Option<u64> {
            None
        }

        pub fn reveal_browser_tab(&mut self, _id: u64, _tx: &mut Tx) {}

        pub fn set_session_browser_muted(&mut self, _server: &ServerKey, _sid: &str, _muted: bool) {}

        pub fn session_browser_audio(&self, _server: &ServerKey, _sid: &str) -> Option<bool> {
            None
        }

        pub fn browser_overlay_active(&self, _tab_id: u64) -> bool {
            false
        }

        pub fn close_browser_overlay(&mut self) {}

        pub fn reload_visible_browser_tab(&mut self) -> bool {
            false
        }

        pub fn sync_visible_browser_tabs(&mut self) {}

        pub fn set_browser_window_minimized(&mut self, _minimized: bool) {}

        pub fn poll_browser(&mut self) -> bool {
            false
        }

        pub(crate) fn is_browser_rpc_quiet_settled(&self, _browser_dormant: bool) -> bool {
            true
        }

        pub(crate) fn browser_rpc_cert_epochs(&self) -> (u64, u64) {
            (0, 0)
        }

        pub(crate) fn browser_rpc_next_due_clock(&self, _now_clock: f64) -> Option<f64> {
            None
        }

        pub(crate) fn home_dir_opt(&self) -> Option<&str> {
            (!self.home.is_empty()).then_some(self.home.as_str())
        }

        pub fn browser_preview_supported(&self) -> bool {
            false
        }

        pub(crate) fn preview_server_for(&self, sid: Option<&str>) -> Option<(ServerKey, opencode_kit::client::Server)> {
            let key = self.browser_server_for_session(sid);
            self.live_server_for_owner(&key).map(|srv| (key, srv))
        }

        pub(crate) fn preview_server_for_owner(
            &self,
            owner: Option<&ServerKey>,
            sid: Option<&str>,
        ) -> Option<(ServerKey, opencode_kit::client::Server)> {
            let key = owner.cloned().unwrap_or_else(|| self.browser_server_for_session(sid));
            self.live_server_for_owner(&key).map(|srv| (key, srv))
        }

        pub(crate) fn live_server_for_owner(&self, key: &ServerKey) -> Option<opencode_kit::client::Server> {
            crate::servers::runtime::live_server_for_key(self, key)
        }

        pub(crate) fn session_server_is_local(&self, sid: Option<&str>) -> bool {
            self.session_server_is_local_for(None, sid)
        }

        pub(crate) fn session_server_is_local_for(&self, owner: Option<&ServerKey>, sid: Option<&str>) -> bool {
            if let Some((key, srv)) = self.preview_server_for_owner(owner, sid) {
                return key.is_sidecar() && srv.is_local();
            }
            let key = owner.cloned().unwrap_or_else(|| self.browser_server_for_session(sid));
            crate::servers::runtime::is_local_sidecar(&key)
        }

        pub(crate) fn browser_session_directory(&self, sid: &str) -> String {
            self.browser_session_directory_for(None, sid, None)
        }

        pub(crate) fn browser_session_directory_for(
            &self,
            owner: Option<&ServerKey>,
            sid: &str,
            fallback_dir: Option<&str>,
        ) -> String {
            let active = crate::servers::runtime::active(self);
            let fallback = fallback_dir.filter(|d| !d.is_empty());
            if let Some(key) = owner
                && key != active
            {
                return parked_session_directory(self, key, sid)
                    .or_else(|| open_tab_directory(self, key, sid))
                    .or_else(|| fallback.map(str::to_owned))
                    .unwrap_or_default();
            }
            self.session_untracked(sid)
                .map(|info| info.directory.as_str())
                .filter(|d| !d.is_empty())
                .map(str::to_owned)
                .or_else(|| fallback.map(str::to_owned))
                .or_else(|| open_tab_directory(self, active, sid))
                .unwrap_or_else(|| {
                    if owner.is_none() && (!self.live() || self.active_session_id() == Some(sid)) {
                        self.draft_dir().to_owned()
                    } else {
                        String::new()
                    }
                })
        }

        pub(crate) fn browser_file_roots_for(
            &self,
            owner: Option<&ServerKey>,
            sid: Option<&str>,
            fallback_dir: Option<&str>,
        ) -> Vec<String> {
            if !self.session_server_is_local_for(owner, sid) {
                return Vec::new();
            }
            let Some(id) = sid else { return Vec::new() };
            let dir = self.browser_session_directory_for(owner, id, fallback_dir);
            self.pinned_sidecar_root(&dir).into_iter().collect()
        }

        pub(crate) fn browser_file_roots(&self, sid: Option<&str>) -> Vec<String> {
            self.browser_file_roots_for(None, sid, None)
        }

        pub fn browser_context_for_session(&self, sid: Option<&str>) -> browser_pane::ContextKind {
            self.browser_context_for_session_for(None, sid)
        }

        pub(crate) fn browser_context_for_session_for(
            &self,
            owner: Option<&ServerKey>,
            sid: Option<&str>,
        ) -> browser_pane::ContextKind {
            let inferred;
            let server = match owner {
                Some(k) => k,
                None => {
                    inferred = self.browser_server_for_session(sid);
                    &inferred
                }
            };
            let same_machine = server.is_sidecar()
                && if *server == *crate::servers::runtime::active(self) {
                    match &*self.source {
                        crate::Source::Live { server: live, .. } => live.is_local(),
                        crate::Source::Fixture => true,
                    }
                } else {
                    crate::servers::runtime::own_server().is_none_or(|own| own.is_local())
                };
            if same_machine {
                browser_pane::ContextKind::Default
            } else {
                let id = server.as_str();
                browser_pane::ContextKind::RemoteServer {
                    server_id: id.to_owned(),
                    proxy: self.workspace_panes.browser.host.remote_proxy(id).cloned(),
                }
            }
        }

        pub fn browser_offers_workspace(&self, sid: Option<&str>) -> bool {
            !self.browser_file_roots(sid).is_empty()
        }

        pub(crate) fn browser_offers_workspace_for(
            &self,
            owner: Option<&ServerKey>,
            sid: Option<&str>,
            fallback_dir: Option<&str>,
        ) -> bool {
            !self.browser_file_roots_for(owner, sid, fallback_dir).is_empty()
        }

        pub fn resolve_workspace_file_target(&self, _sid: &str, _rel_path: &str, _agent: bool) -> view::PreviewTarget {
            view::PreviewTarget::NotPreview
        }

        pub(crate) fn open_resolved_preview_tab(
            &mut self,
            _sid: Option<&str>,
            _display_url: &str,
            _spec: browser_pane::PreviewSpec,
            _target_pane: Option<crate::panels::SessionPane>,
            _steal_focus: bool,
            _driver: Option<browser_pane::TabDriver>,
        ) -> u64 {
            0
        }

        pub(crate) fn open_resolved_preview_tab_for(
            &mut self,
            _owner: Option<&ServerKey>,
            _sid: Option<&str>,
            _display_url: &str,
            _spec: browser_pane::PreviewSpec,
            _target_pane: Option<crate::panels::SessionPane>,
            _steal_focus: bool,
            _driver: Option<browser_pane::TabDriver>,
        ) -> u64 {
            0
        }

        pub(crate) fn open_workspace_preview_tab(
            &mut self,
            _sid: &str,
            _rel_path: &str,
            _target_pane: Option<crate::panels::SessionPane>,
            _steal_focus: bool,
        ) -> u64 {
            0
        }

        pub(crate) fn outside_html_preview(&self, _sid: &str, _path: &str) -> Option<(String, browser_pane::PreviewSpec)> {
            None
        }

        pub fn start_browser_install(&mut self) {}

        pub fn close_browser_tabs_for_session(&mut self, _server: &ServerKey, _sid: &str) {}

        pub fn hibernate_browser_tabs_for_session(&mut self, _server: &ServerKey, _sid: &str) {}

        pub fn hibernate_orphaned_browser_tabs(&mut self) {}

        pub fn reveal_browser_note_href(&mut self, _href: &str, _tx: &mut Tx) {}

        pub(crate) fn note_closing_browser_tab_viewport(&self, _pane: crate::panels::SessionPane, _tab_id: u64) {}

        pub(crate) fn clear_app_link_reviews(&mut self) {}

        pub(crate) fn observe_app_link_window_rect(&mut self, _win_rect: [f32; 4], _tx: &mut Tx) -> bool {
            false
        }
    }

    fn open_tab_directory(app: &App, key: &ServerKey, sid: &str) -> Option<String> {
        app.tabs
            .iter()
            .find(|t| !t.is_draft() && t.server == *key && t.id == sid && !t.directory.is_empty())
            .map(|t| t.directory.clone())
    }

    fn parked_session_directory(app: &App, key: &ServerKey, sid: &str) -> Option<String> {
        crate::servers::runtime::with_parked_session_data(app, key, |sessions, _| {
            sessions
                .iter()
                .find(|info| info.id == sid && !info.directory.is_empty())
                .map(|info| info.directory.clone())
        })
        .flatten()
    }

    /// `url` when the default browser can open it: a credential-free `http:` or `https:` page.
    pub fn external_url(url: &str) -> Option<&str> {
        browser_policy::destination_origin(url).map(|_| url.trim())
    }

    fn is_local_or_loopback_http_url(url: &str) -> bool {
        let Some(origin) = browser_policy::destination_origin(url) else { return false };
        let Some((_, authority)) = origin.split_once("://") else { return false };
        let host = if let Some(rest) = authority.strip_prefix('[') {
            rest.split(']').next().unwrap_or("")
        } else {
            authority.split(':').next().unwrap_or("")
        };
        browser_policy::is_local_or_loopback_host(host)
    }
}

#[cfg(target_arch = "wasm32")]
mod web {
    use rune::Tx;

    use crate::App;

    #[derive(Default)]
    pub struct BrowserPane {
        pub host: (),
    }

    impl App {
        pub fn browser_tab_external_url(&self, _: u64) -> Option<String> { None }
        pub fn external_url_allowed_for_session(&self, _: Option<&str>, _: &str) -> bool { true }
        pub fn open_browser_tab_externally(&mut self, _: u64, _: &mut Tx) {}
        pub fn side_tab_on_active_server(&self, _: &str) -> bool { true }
        pub fn setup_browser(&mut self, _: rune::Waker) {}
        pub fn opens_as_page(&self, _: &str) -> bool { false }
        pub fn opens_as_page_for_session(&self, _: Option<&str>, _: &str) -> bool { false }
        pub fn can_preview_in_browser_for_session(&self, _: Option<&str>) -> bool { false }
        pub fn browser_links_in_opencode(&self) -> bool { false }
        pub fn browser_agent_pages_enabled(&self) -> bool { false }
        pub fn sync_visible_browser_tabs(&mut self) {}
        pub fn session_browser_heard(&self, _: &opencode_kit::servers::ServerKey, _: &str) -> Option<u64> { None }
        pub fn browser_heard_stamp(&self) -> u64 { 0 }
        pub fn session_browser_audio(&self, _: &opencode_kit::servers::ServerKey, _: &str) -> Option<bool> { None }
        pub fn set_session_browser_muted(&mut self, _: &opencode_kit::servers::ServerKey, _: &str, _: bool) {}
        pub fn reveal_browser_tab(&mut self, _: u64, _: &mut Tx) {}
        pub(crate) fn note_closing_browser_tab_viewport(&self, _: crate::panels::SessionPane, _: u64) {}
        pub fn set_browser_window_minimized(&mut self, _: bool) {}
        pub fn close_browser_tabs_for_session(&mut self, _: &opencode_kit::servers::ServerKey, _: &str) {}
        pub fn hibernate_browser_tabs_for_session(&mut self, _: &opencode_kit::servers::ServerKey, _: &str) {}
        pub fn hibernate_orphaned_browser_tabs(&mut self) {}
        pub fn browser_tab_asking(&self, _: u64) -> bool { false }
        pub fn browser_tab_unseen(&self, _: u64) -> bool { false }
        pub fn active_browser_tab_id(&self) -> Option<u64> { None }
        pub fn focused_browser_pane(&self, _: bool) -> Option<crate::panels::SessionPane> { None }
        pub fn browser_overlay_active(&self, _: u64) -> bool { false }
        pub fn close_browser_overlay(&mut self) {}
        pub fn reload_visible_browser_tab(&mut self) -> bool { false }
        pub fn reveal_browser_note_href(&mut self, _: &str, _: &mut Tx) {}
        pub(crate) fn preview_server_for(&self, _: Option<&str>) -> Option<(opencode_kit::servers::ServerKey, opencode_kit::client::Server)> { None }
        pub(crate) fn clear_app_link_reviews(&mut self) {}
    }
}

#[cfg(not(target_arch = "wasm32"))]
pub use native::BrowserPane;
#[cfg(target_arch = "wasm32")]
pub use web::BrowserPane;

