//! Link routing for conversations, the file viewer, and the terminal.
//!
//! Web links now always leave through the operating system's default browser; the standalone
//! in-app browser pane is gone. App-scheme links keep the existing copy-to-clipboard behavior.

use browser_policy::{
    AppSchemeAction, AppSchemeSource, classify_app_link, destination_origin, is_file_scheme,
    is_http_with_credentials,
};
use opencode_kernel::AppFeedback;
use rune::Tx;

use crate::App;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkSource {
    Chat,
    FileViewer,
    Terminal,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LinkOpen {
    Click,
    Shift(bool),
    External,
    Pane,
}

impl App {
    pub fn route_web_or_app_link(
        &mut self,
        sid: Option<&str>,
        href: &str,
        _source: LinkSource,
        _open: LinkOpen,
        tx: &mut Tx,
    ) {
        self.route_link(sid, href, true, tx);
    }

    pub fn route_plugin_web_or_app_link(
        &mut self,
        sid: Option<&str>,
        href: &str,
        _source: LinkSource,
        agent: bool,
        tx: &mut Tx,
    ) {
        self.route_link(sid, href, !agent, tx);
    }

    pub(crate) fn links_open_in_pane(&self, _sid: Option<&str>) -> bool {
        false
    }

    fn route_link(&mut self, sid: Option<&str>, href: &str, allow_artifacts: bool, tx: &mut Tx) {
        let trimmed = href.trim();
        if trimmed.is_empty()
            || is_file_scheme(trimmed)
            || browser_policy::preview::is_preview_scheme(trimmed)
            || browser_policy::preview::is_workspace_scheme(trimmed)
        {
            return;
        }
        if !allow_artifacts
            && (browser_policy::preview::is_artifact_scheme(trimmed)
                || self.is_same_server_artifact_link(sid, trimmed))
        {
            return;
        }
        let is_http = trimmed.get(..7).is_some_and(|s| s.eq_ignore_ascii_case("http://"))
            || trimmed.get(..8).is_some_and(|s| s.eq_ignore_ascii_case("https://"));
        if is_http {
            if is_http_with_credentials(trimmed) {
                self.toast_fail(opencode_i18n::t!("plugin.browser.refused.credentials").to_owned(), String::new());
                return;
            }
            if destination_origin(trimmed).is_none() {
                return;
            }
            if self.external_url_allowed_for_session(sid, trimmed) {
                crate::open_in::open_external(tx, trimmed);
            } else {
                self.toast_fail(opencode_i18n::t!("rune.browser.menu.pageUnavailable").to_owned(), String::new());
            }
            return;
        }
        if allow_artifacts && browser_policy::preview::artifact_link(trimmed, "").is_some() {
            self.toast_fail(opencode_i18n::t!("plugin.browser.failed.unavailable.title").to_owned(), String::new());
            return;
        }
        match classify_app_link(href, AppSchemeSource::Conversation) {
            Some(AppSchemeAction::Mail) | Some(AppSchemeAction::Open) => {
                if !crate::open_in::open_external(tx, href) {
                    tx.copy(href.to_owned());
                    self.toast_say(opencode_i18n::t!("common.copied").to_owned(), String::new());
                }
            }
            Some(AppSchemeAction::Copy) => {
                tx.copy(href.to_owned());
                self.toast_say(opencode_i18n::t!("common.copied").to_owned(), String::new());
            }
            None => {}
        }
    }

    fn is_same_server_artifact_link(&self, sid: Option<&str>, url: &str) -> bool {
        let Some((_, srv)) = self.preview_server_for(sid) else { return false };
        browser_policy::preview::artifact_link(url, &srv.base).is_some()
    }
}

