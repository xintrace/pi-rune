//! A provider's steps in the connect dialog (`ProviderSteps` in `providers/connect/dialog.tsx`):
//! the methods, a method's form, the API key and code entries, the browser and command waits,
//! failures, the accounts list, Claude Agent's setup and the models to start with.

pub(crate) mod accounts;
mod auth;
mod form;
pub mod models;

use std::borrow::Cow;

use opencode_ui::focus::FocusExt;
use rune::{El, Tx, col, icon, row, text};
use rune_kit::ButtonVariant;
use rune_theme_opencode::icons as ic;
use opencode_kit::integration::MethodKind;
use opencode_kit::model::Model;
use opencode_ui::palette::{Pal, kit};

use crate::catalog::{self, ProviderInfo};
use crate::dialog::{self, Body, Dialog, Event, Frame, Step};
use crate::form::{Choice, Kind as FormKind};
use crate::machine::{self as conn, Event as Input, Screen, State as Conn};
use crate::ui::{self, BODY, BODY_MED};
use crate::ConnectHost;

/// Which step the inputs belong to: a new one starts them empty.
pub fn inputs_id(d: &Dialog) -> String {
    let Some(p) = &d.provider else { return d.group.as_ref().map_or("picker".into(), |group| format!("group:{group}")) };
    let step = match &p.step {
        Step::Models => "models".to_owned(),
        Step::Accounts { .. } => "accounts".to_owned(),
        s => match s.connect() {
            Some(Conn::Form(_, f)) => format!("form:{}", f.key()),
            Some(c) => format!("{:?}:{}", conn::screen(c), conn::sel(c).map_or(0, |s| s.method)),
            None => String::new(),
        },
    };
    format!("{}:{}:{step}", d.session, p.id)
}

/// A text step's prefilled answer.
pub fn field_default(d: &Dialog) -> String {
    match d.provider.as_ref().and_then(|p| p.step.connect()) {
        Some(Conn::Form(_, f)) => match &f.step.kind {
            FormKind::Text { text, .. } => text.clone(),
            FormKind::Choice { choice: Choice::Custom { text }, .. } => text.clone(),
            _ => String::new(),
        },
        _ => String::new(),
    }
}

/// Borrowed providers a connection to `id` brings and their models, in the server's order.
///
/// Synthesizes an owned [`ProviderInfo`] only when the provider catalog lacks `id` while the
/// model list still contains models for `id`.
pub(crate) fn connection_groups_ref<'a>(host: &'a dyn ConnectHost, id: &str) -> Vec<(Cow<'a, ProviderInfo>, Vec<&'a Model>)> {
    let models = match host.connect().dialog() {
        Some(open) => host.models_for(&open.server),
        None => host.models(),
    };
    let mut infos: Vec<Cow<'a, ProviderInfo>> = catalog::dialog_provider_infos(host)
        .unwrap_or_default()
        .iter()
        .filter(|p| p.id == id || p.integration.as_deref() == Some(id))
        .map(Cow::Borrowed)
        .collect();
    if infos.is_empty() && models.iter().any(|m| m.provider() == id) {
        infos.push(Cow::Owned(ProviderInfo { id: id.to_owned(), name: crate::provider_name(host, id), integration: None }));
    }
    infos
        .into_iter()
        .filter_map(|p| {
            let list: Vec<&'a Model> = models.iter().filter(|m| m.provider() == p.id.as_str()).collect();
            (!list.is_empty()).then_some((p, list))
        })
        .collect()
}

/// The providers a connection to `id` brings and their models, in the server's order.
pub fn connection_groups(host: &dyn ConnectHost, id: &str) -> Vec<(ProviderInfo, Vec<Model>)> {
    connection_groups_ref(host, id)
        .into_iter()
        .map(|(p, list)| (p.into_owned(), list.into_iter().cloned().collect()))
        .collect()
}

pub(super) fn input(host: &mut dyn ConnectHost, event: Input, tx: &mut Tx) {
    tx.instant();
    crate::connect_event(host, Event::Input(event), tx);
}

pub(super) fn open_url(host: &mut dyn ConnectHost, url: &str, tx: &mut Tx) {
    let _ = host.open_external(url, tx);
}

pub(super) fn step_text(p: &Pal, words: String) -> El {
    text(words).font(BODY).color(p.muted).wrap().w_full()
}

pub(super) fn current(host: &dyn ConnectHost) -> &Conn {
    host.connect()
        .dialog()
        .and_then(|o| o.dialog.provider.as_ref())
        .and_then(|p| p.step.connect())
        .unwrap_or(&Conn::Disposed)
}

pub(super) fn provider_id(host: &dyn ConnectHost) -> String {
    host.connect()
        .dialog()
        .and_then(|o| o.dialog.provider.as_ref())
        .map(|p| p.id.clone())
        .unwrap_or_default()
}

pub fn body<H: ConnectHost + 'static>(s: &H, p: &Pal, frame: Frame) -> El {
    let Some(open) = s.connect().dialog() else { return col() };
    let d = &open.dialog;
    let Some(provider) = d.provider.as_ref() else { return col() };
    let _ = provider;
    let kind = dialog::body(d);
    let is_methods = matches!(kind, Body::Screen(Screen::Methods));
    let content = match kind {
        Body::Models => return col(),
        Body::Accounts { can_add, identity } => accounts::view(s, p, can_add, identity.as_deref()),
        Body::Claude { checking, can_check, timed_out } => claude(s, p, checking, can_check, timed_out),
        Body::Screen(Screen::Busy) => col().px(8.0).child(ui::status_row(p, "connect-busy", opencode_i18n::t!("provider.connect.status.inProgress"))),
        Body::Screen(Screen::EnvironmentOnly) => col().px(8.0).child(text(opencode_i18n::t!("dialog.provider.environmentOnly")).font(BODY).color(p.muted)),
        Body::Screen(Screen::Methods) => methods(s, p),
        Body::Screen(Screen::Form) => form::view(s, p),
        Body::Screen(Screen::Failed) => col().px(8.0).child(failed(s, p)),
        Body::Screen(Screen::Command) => auth::command(s, p),
        Body::Screen(Screen::Key) => auth::key(s, p),
        Body::Screen(Screen::Code) => auth::code(s, p),
        Body::Screen(Screen::Browser) => auth::browser(s, p),
        Body::Picker => col(),
    };
    let (viewport, body_el) = body_scroll_parts(frame, is_methods, content);
    let inner = opencode_ui::scroller::scroller("connect-content").build::<H>(p, viewport, body_el);
    body_outer(frame, inner)
}

#[inline(never)]
fn body_scroll_parts(frame: Frame, is_methods: bool, content: El) -> (El, El) {
    // Every step fits its content and scrolls in it past the dialog's height
    // (`provider-connect-content`: `flex min-h-0 flex-1 flex-col overflow-y-auto`, `dialog.tsx`),
    // with a plain `overflow-y-auto` box's bar and `pb-2` for non-methods provider steps.
    let pad = if frame == Frame::Provider && !is_methods {
        8.0
    } else {
        0.0
    };
    (col().w_full().shrink().min_h(0.0).pb(pad), col().w_full().child(content.w_full()))
}

#[inline(never)]
fn body_outer(frame: Frame, inner: El) -> El {
    let (px, pb) = (8.0, 8.0);
    col().key("connect-body").w_full().grow(1.0).shrink().min_h(0.0).px(px).pb(pb).child(inner)
}

fn method_icon(kind: MethodKind) -> &'static rune::Icon {
    match kind {
        MethodKind::Oauth => &ic::SELECT_ELEMENT,
        MethodKind::Key | MethodKind::Env => &ic::KEYBOARD,
        MethodKind::Command => &ic::TERMINAL,
        MethodKind::External => &ic::SERVER,
    }
}

#[inline(never)]
fn method_row_face(p: &Pal, at: usize, title: String, kind: MethodKind) -> El {
    // `MethodSelection` (`dialog.tsx:844-859`, `#63829`): 32 pt row, method icon, bold label,
    // trailing chevron revealed on hover/focus, inset focus ring.
    row().key(format!("connect-method-{at}")).role("button").label(title.clone())
        .w_full().h(32.0).px(8.0).gap(8.0).center_y().radius(6.0)
        .hover_group().hover(p.hover).press(p.pressed).focus_inset(p)
        .child(icon(method_icon(kind), 16.0).color(p.icon_muted))
        .child(text(title).font(BODY_MED).color(p.text).grow(1.0).shrink().min_w(0.0).truncate())
        .child(icon(&ic::CHEVRON_RIGHT, 16.0).mirror_in_rtl().color(p.icon_muted).group_opacity(0.0, 1.0))
}

#[inline(never)]
fn methods_frame(p: &Pal, description: String, rows: Vec<El>) -> El {
    col().key("connect-methods").child(step_text(p, description).px(8.0).pb(12.0)).children(rows)
}

fn methods<H: ConnectHost + 'static>(s: &H, p: &Pal) -> El {
    let list = conn::catalog(current(s)).map(|c| c.methods.clone()).unwrap_or_default();
    let description = opencode_i18n::t!("provider.connect.methods.description", provider = crate::provider_name(s, &provider_id(s)));
    let rows = list.into_iter().enumerate().map(|(at, m)| {
        method_row_face(p, at, m.title(), m.kind).on_press(move |s: &mut H, tx: &mut Tx| input(s, Input::MethodSelected(at), tx))
    }).collect();
    methods_frame(p, description, rows)
}

/// `ErrorRow` (`dialog.tsx:903-916`, `#63829`): ban sign, error message, right-aligned retry.
fn failed<H: ConnectHost + 'static>(s: &H, p: &Pal) -> El {
    let error = match current(s) {
        Conn::Failed(_, e, _) => e.clone(),
        _ => String::new(),
    };
    let retry_label = opencode_i18n::t!("common.retry");
    let retry = ui::button(retry_label, ButtonVariant::Submit)
        .on_press(|s: &mut H, tx: &mut Tx| input(s, Input::Retry, tx))
        .build(&kit(p))
        .key("connect-retry");
    build_failed_layout(p, error, retry)
}

#[inline(never)]
fn build_failed_layout(p: &Pal, error: String, retry: El) -> El {
    let words = opencode_i18n::t!("provider.connect.status.failed", error = error);
    col()
        .key("connect-failed")
        .gap(20.0)
        .child(
            row()
                .w_full()
                .gap(8.0)
                .child(icon(&ic::CIRCLE_BAN_SIGN, 14.0).color(p.danger).mt(3.0))
                .child(text(words).role("alert").font(BODY).color(p.text).wrap().grow(1.0).shrink()),
        )
        .child(ui::step_actions().child(retry))
}

#[inline(never)]
fn claude_setup_info(s: &dyn ConnectHost, timed_out: bool) -> (Option<String>, bool, String) {
    let problem = catalog::dialog_integration_of(s, dialog::CLAUDE)
        .and_then(|i| i.accounts().first().and_then(|a| a.status.clone()));
    let words = problem
        .as_ref()
        .map(|st| st.message.clone())
        .or_else(|| timed_out.then(|| opencode_i18n::t!("provider.connect.claudeAgent.timeout").to_owned()));
    let again = crate::accounts_of(s, dialog::CLAUDE).count > 0;
    let url = problem.and_then(|st| st.url).unwrap_or_else(|| "https://code.claude.com/docs/en/setup".into());
    (words, again, url)
}

#[inline(never)]
fn build_claude_layout(p: &Pal, words: Option<String>, cmd_field: El, install: El, primary: El) -> El {
    let mut e = col().key("claude-agent-setup").px(8.0).gap(20.0)
        .child(step_text(p, opencode_i18n::t!("provider.connect.claudeAgent.description").into()));
    if let Some(w) = words {
        e = e.child(
            row().gap(8.0)
                .child(icon(&ic::CIRCLE_BAN_SIGN, 14.0).color(p.danger).mt(3.0))
                .child(text(w).role("alert").font(BODY).color(p.text).wrap().grow(1.0).shrink()),
        );
    }
    e.child(cmd_field).child(ui::step_actions().child(install).child(primary))
}

fn claude<H: ConnectHost + 'static>(s: &H, p: &Pal, checking: bool, can_check: bool, timed_out: bool) -> El {
    let (words, again, url) = claude_setup_info(s, timed_out);
    let cmd_field = auth::copy_field::<H>(
        p, "claude-command", None, Some(opencode_i18n::t!("provider.connect.claudeAgent.signIn.command")), None, "claude auth login".into(),
    );
    let install = ui::button(opencode_i18n::t!("provider.connect.claudeAgent.install"), ButtonVariant::Ghost)
        .on_press(move |s: &mut H, tx: &mut Tx| open_url(s, &url, tx))
        .build(&kit(p));
    let primary = if checking {
        auth::wait_button(p, opencode_i18n::t!("provider.connect.claudeAgent.checking")).key("claude-checking")
    } else {
        let submit_label = if again {
            opencode_i18n::t!("provider.connect.claudeAgent.checkAgain")
        } else {
            opencode_i18n::t!("provider.connect.claudeAgent.connect")
        };
        opencode_ui::widgets::not_allowed(
            ui::button(submit_label, ButtonVariant::Submit)
                .disabled(!can_check)
                .on_press(|s: &mut H, tx: &mut Tx| trigger_claude_check(s, tx))
                .build(&kit(p))
                .key("connect-submit"),
            !can_check,
        )
    };
    build_claude_layout(p, words, cmd_field, install, primary)
}

fn trigger_claude_check(host: &mut dyn ConnectHost, tx: &mut Tx) {
    tx.instant();
    let replacing = catalog::dialog_integration_of(host, dialog::CLAUDE)
        .map(|i| i.accounts().iter().map(|a| a.id.clone()).collect())
        .unwrap_or_default();
    crate::connect_event(host, Event::ClaudeCheck { replacing }, tx);
}
