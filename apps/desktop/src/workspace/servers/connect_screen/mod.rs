//! Full-window server connect screen: rendered in place of the workspace shell when no local
//! server is active and either zero servers are configured or the lone configured HTTP server
//! rejects credentials (`401`).
//!
//! Uses an explicit screen lifecycle state machine for address/password submission, and updates
//! the hosting page server's credentials in-place with zero page reload and zero cookies.

mod view;

/// Renders the full-window `ConnectServerScreen` (or a visible themed `LazyView` placeholder while
/// the `connect` Wasm split chunk loads).
pub fn view(s: &App, p: &crate::palette::Pal, cx: &rune::Cx<App>) -> rune::El {
    #[cfg(all(target_arch = "wasm32", rune_wasm_split))]
    { crate::connect::split::servers::render_connect_screen_view(s, p, cx) }
    #[cfg(not(all(target_arch = "wasm32", rune_wasm_split)))]
    { self::view::view(s, p, cx) }
}

#[cfg(all(target_arch = "wasm32", rune_wasm_split))]
pub(crate) fn view_impl(s: &App, p: &crate::palette::Pal, cx: &rune::Cx<App>) -> rune::El {
    self::view::view(s, p, cx)
}

use std::cell::Cell;
use std::time::Duration;

use opencode_i18n::t;
use rune::{SecretInput, TextEdit, Tx};

use super::machine::{
    self, Effect, Error, Event, Original, Save, State, Status, Target,
};
use crate::App;
use crate::jobs::Apply;

/// Explicit screen lifecycle state: `Closed` drops the active machine and wipes the non-`Clone`
/// password buffer.
#[derive(Default)]
enum ScreenSession {
    #[default]
    Closed,
    Open(Box<Open>),
}

struct Open {
    state: State,
}

enum ScreenEvent {
    Open(State),
    Form(Event),
}

impl ScreenSession {
    fn is_open(&self) -> bool {
        matches!(self, Self::Open(_))
    }

    fn is_submitting(&self, attempt: u64) -> bool {
        self.state().is_some_and(|st| st.status == Status::Submitting { attempt })
    }

    fn state(&self) -> Option<&State> {
        match self {
            Self::Closed => None,
            Self::Open(open) => Some(&open.state),
        }
    }

    fn open_ref(&self) -> Option<&Open> {
        match self {
            Self::Closed => None,
            Self::Open(open) => Some(open),
        }
    }

    fn step(&mut self, event: ScreenEvent) -> Vec<ScreenEffect> {
        match (self, event) {
            (session, ScreenEvent::Open(state)) => {
                *session = Self::Open(Box::new(Open { state }));
                Vec::new()
            }
            (Self::Open(open), ScreenEvent::Form(ev)) => {
                open.state.step(ev).into_iter().map(ScreenEffect::Form).collect()
            }
            (Self::Closed, _) => Vec::new(),
        }
    }

    fn submit(&mut self, password: &str) -> Vec<ScreenEffect> {
        match self {
            Self::Open(open) => open.state.submit(password).into_iter().map(ScreenEffect::Form).collect(),
            Self::Closed => Vec::new(),
        }
    }
}

enum ScreenEffect {
    Form(Effect),
}

type SyncStamp = (bool, u64, u64, u64, u64, u64, u64);

/// Slot-stored state for the full-window connect screen (zero fields added to `struct App`).
pub struct ConnectScreen {
    session: ScreenSession,
    synced_stamp: Cell<Option<SyncStamp>>,
    pub url: TextEdit,
    pub password: SecretInput,
}

impl Default for ConnectScreen {
    fn default() -> Self {
        Self {
            session: ScreenSession::default(),
            synced_stamp: Cell::new(None),
            url: TextEdit::default(),
            password: SecretInput::empty(),
        }
    }
}

impl ConnectScreen {
    fn close_session(&mut self) {
        self.session = ScreenSession::Closed;
        self.password.clear_and_hide();
        self.password.set_focused(false);
    }
}

impl Drop for ConnectScreen {
    fn drop(&mut self) {
        self.close_session();
    }
}

pub(crate) static CONNECT_SCREEN: opencode_kernel::Slot<ConnectScreen> = opencode_kernel::Slot::new();

#[inline]
pub(crate) fn is_open_direct(s: &App) -> bool {
    s.kernel.slots.get(&CONNECT_SCREEN).session.is_open()
}

#[inline]
pub(crate) fn is_open_direct_untracked(s: &App) -> bool {
    s.kernel.slots.try_untracked(&CONNECT_SCREEN).is_some_and(|c| c.session.is_open())
}

#[cfg(all(target_arch = "wasm32", rune_wasm_split))]
pub(crate) fn needs_screen_now(s: &App) -> Option<Option<String>> {
    needs_screen(s)
}

fn should_show_untracked(s: &App) -> bool {
    #[cfg(all(target_arch = "wasm32", rune_wasm_split))]
    { is_open_direct_untracked(s) || crate::connect::split::servers::is_connect_screen_pending_untracked(s) }
    #[cfg(not(all(target_arch = "wasm32", rune_wasm_split)))]
    { is_open_direct_untracked(s) }
}

/// Whether the window should currently render `ConnectServerScreen` instead of the workspace
/// shell.
pub fn should_show(s: &App) -> bool {
    #[cfg(all(target_arch = "wasm32", rune_wasm_split))]
    { is_open_direct(s) || crate::connect::split::servers::is_connect_screen_pending(s) }
    #[cfg(not(all(target_arch = "wasm32", rune_wasm_split)))]
    { is_open_direct(s) }
}

fn sync_stamp(s: &App) -> SyncStamp {
    (
        s.live(),
        super::version(),
        crate::plugin_host::server_sources::version(),
        super::runtime::version(),
        super::runtime::sidecar_stamp(),
        super::local_server_version(),
        opencode_kit::servers::probe::intercepted_version(),
    )
}

/// Evaluates the route fallback condition: when this run has no local server slot (web builds or
/// explicit `--server` / `OPENCODE_SERVER_URL` launches), inspect the full configured server
/// registry: show when zero servers are configured or when the lone configured HTTP server is
/// signed out (`401`).
fn needs_screen(s: &App) -> Option<Option<String>> {
    if !s.live() {
        return None;
    }
    if super::has_local_server_slot() {
        return None;
    }
    let all = super::registry::list(s);
    if all.is_empty() {
        return Some(None);
    }
    if all.len() != 1 {
        return None;
    }
    let only = &all[0];
    let url = match &only.conn {
        opencode_servers::ServerConn::Http { http, .. }
        | opencode_servers::ServerConn::Sidecar { http, .. } => http.url.clone(),
        opencode_servers::ServerConn::Plugin { .. } => return None,
    };
    (super::runtime::signed_out(&only.key()) && !opencode_kit::servers::probe::is_intercepted(&url))
        .then_some(Some(url))
}

/// Syncs `CONNECT_SCREEN` open/closed state with the server registry and controller auth state,
/// gated on O(1) registry/runtime change stamps so steady frames never rebuild or clone the list.
pub fn poll(s: &mut App, tx: &mut Tx) -> bool {
    let stamp = sync_stamp(s);
    let unchanged = {
        let c = s.kernel.slots.get_or_default_untracked(&CONNECT_SCREEN);
        if c.synced_stamp.get() == Some(stamp) {
            true
        } else {
            c.synced_stamp.set(Some(stamp));
            false
        }
    };
    if unchanged {
        return false;
    }
    let is_open = should_show_untracked(s);
    let want = needs_screen(s);
    match (want, is_open) {
        (Some(url), false) => {
            #[cfg(all(target_arch = "wasm32", rune_wasm_split))]
            crate::connect::split::servers::request_connect_screen(s, url, tx);
            #[cfg(not(all(target_arch = "wasm32", rune_wasm_split)))]
            open_impl(s, url, tx);
            true
        }
        (None, true) => {
            #[cfg(all(target_arch = "wasm32", rune_wasm_split))]
            crate::connect::split::servers::cancel_connect_screen(s);
            if is_open_direct_untracked(s) {
                s.kernel.slots.get_mut(&CONNECT_SCREEN).close_session();
            }
            tx.instant();
            true
        }
        _ => false,
    }
}

pub(crate) fn open_impl(s: &mut App, url: Option<String>, tx: &mut Tx) {
    let target = match &url {
        Some(u) => Target::Edit(Original {
            url: u.clone(),
            name: None,
            username: None,
            password: None,
            unauthorized: true,
        }),
        None => Target::Add,
    };
    let state = State::new(target);
    let effects = {
        let c = s.kernel.slots.get_mut(&CONNECT_SCREEN);
        c.url = TextEdit::new(&state.draft.url);
        c.password.clear_and_hide();
        c.url.focused = true;
        c.password.set_focused(false);
        c.session.step(ScreenEvent::Open(state))
    };
    tx.instant();
    for effect in effects {
        run_effect(s, effect, tx);
    }
}

fn dispatch_form(s: &mut App, event: Event, tx: &mut Tx) {
    dispatch_screen(s, ScreenEvent::Form(event), tx);
}

fn dispatch_attempt(s: &mut App, attempt: u64, event: Event, tx: &mut Tx) {
    if !s.kernel.slots.untracked(&CONNECT_SCREEN).session.is_submitting(attempt) {
        return;
    }
    dispatch_form(s, event, tx);
}

fn submit_form(s: &mut App, tx: &mut Tx) {
    step_screen(s, tx, |c| c.password.expose_secret(|pw| c.session.submit(pw)));
}

fn dispatch_screen(s: &mut App, event: ScreenEvent, tx: &mut Tx) {
    step_screen(s, tx, |c| c.session.step(event));
}

fn step_screen(s: &mut App, tx: &mut Tx, step: impl FnOnce(&mut ConnectScreen) -> Vec<ScreenEffect>) {
    let effects = {
        let c = s.kernel.slots.get_mut(&CONNECT_SCREEN);
        let Some(before) = c.session.state().map(|st| st.draft.url.clone()) else {
            return;
        };
        let effects = step(c);
        if let Some(state) = c.session.state() {
            let url = state.draft.url.clone();
            if before != url && c.url.text != url {
                c.url = TextEdit::new(&url);
            }
        }
        effects
    };
    tx.instant();
    for effect in effects {
        run_effect(s, effect, tx);
    }
}

#[cfg(target_arch = "wasm32")]
fn is_mixed_content(url: &str) -> bool {
    let Some(proto) = web_sys::window().and_then(|w| w.location().protocol().ok()) else {
        return false;
    };
    if !proto.eq_ignore_ascii_case("https:") || !url.to_ascii_lowercase().starts_with("http://") {
        return false;
    }
    let rest = &url["http://".len()..];
    let authority = rest.split(['/', '?', '#']).next().unwrap_or("");
    let host = if let Some(h) = authority.strip_prefix('[') {
        h.split_once(']').map_or(authority, |(inner, _)| inner)
    } else {
        authority.rsplit_once(':').map_or(authority, |(h, p)| if p.parse::<u16>().is_ok() { h } else { authority })
    };
    !(host.eq_ignore_ascii_case("localhost") || host == "127.0.0.1" || host == "::1")
}

#[cfg(not(target_arch = "wasm32"))]
fn is_mixed_content(_url: &str) -> bool {
    false
}

fn run_effect(s: &mut App, effect: ScreenEffect, tx: &mut Tx) {
    let ScreenEffect::Form(fx) = effect;
    run_form_effect(s, fx, tx);
}

fn run_form_effect(s: &mut App, effect: Effect, tx: &mut Tx) {
    match effect {
        Effect::ConnectHttp { attempt, http } => {
            if is_mixed_content(&http.url) {
                drop(http);
                dispatch_attempt(s, attempt, Event::SubmitFailed { attempt, error: Error::Detail(t!("server.connect.mixedContent").to_owned()) }, tx);
                return;
            }
            let deliver = s.deliverer();
            crate::plugin_host::tasks::run_foreground_async(async move {
                let health = super::check_secret(&http.url, http.username.as_deref(), http.password.as_ref(), Duration::from_secs(30)).await;
                let event = match health {
                    super::Health::Healthy => Event::SubmitSucceeded { attempt, http },
                    super::Health::Unauthorized => {
                        drop(http);
                        Event::SubmitFailed { attempt, error: Error::Unauthorized }
                    }
                    super::Health::Unreachable => {
                        drop(http);
                        Event::SubmitFailed { attempt, error: Error::ConnectionFailed }
                    }
                };
                deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
                    dispatch_attempt(s, attempt, event, tx);
                }) as Apply);
            });
        }
        Effect::TimerStart { attempt } => {
            let deliver = s.deliverer();
            rune::task::spawn_after("connect-screen-timeout", Duration::from_millis(machine::CONNECT_TIMEOUT_MS), move || {
                deliver(Box::new(move |s: &mut App, tx: &mut Tx| {
                    dispatch_attempt(s, attempt, Event::SubmitTimedOut { attempt }, tx);
                }) as Apply);
            })
            .ok();
        }
        Effect::TimerStop => {}
        Effect::Save(save) => {
            let server = match save {
                Save::Add(server) | Save::Replace { server, .. } => server,
            };
            if let Some(own) = super::runtime::own_server()
                && super::runtime::same_endpoint_base(&server.http.url, &own.base)
            {
                super::dialog::apply_page_server_auth(s, &own, &server, tx);
            } else {
                let key = super::key_for_url(&server.http.url);
                super::add(s, server);
                super::health::nudge(s, &key, tx);
            }
        }
        Effect::Close { .. } => {
            s.kernel.slots.get_mut(&CONNECT_SCREEN).close_session();
        }
    }
}
