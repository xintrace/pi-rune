//! Build identity retained for About, diagnostics, and plugin host metadata.
//!
//! pi-rune does not self-update through OpenCode's release feed. The former updater
//! implementation, progress UI, and service bridge were removed; this module only exposes
//! immutable build metadata and inert lifecycle shims used by generic host code.

use rune::Tx;
use rune_psychoscript::Data;

use crate::App;

pub fn build_channel() -> &'static str {
    match option_env!("OPENCODE_RUNE_BUILD_CHANNEL") {
        Some(channel) if !channel.is_empty() => channel,
        _ => "local",
    }
}

pub fn build_version() -> &'static str {
    match option_env!("OPENCODE_RUNE_VERSION") {
        Some(version) if !version.is_empty() => version,
        _ => env!("CARGO_PKG_VERSION"),
    }
}

pub fn build_commit() -> Option<&'static str> {
    std::hint::black_box(option_env!("OPENCODE_RUNE_BUILD_STAMP"));
    option_env!("OPENCODE_RUNE_COMMIT").filter(|commit| !commit.is_empty())
}

pub fn display_version(_: &App) -> String {
    build_version().to_owned()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum UpdateButton {
    Restart,
    Download,
    Later,
    Retry,
}

#[derive(Clone, Debug, Default, Hash, PartialEq, Eq)]
pub enum MenuItem {
    #[default]
    Check,
    Checking,
    Downloading,
    Preparing,
    Restart(String),
    Download(String),
}

#[derive(Clone, Debug, Hash, PartialEq, Eq)]
pub(crate) struct WebUpdatePill {
    pub label: String,
    pub title: String,
    pub busy: bool,
}

pub fn shared_enabled() -> bool {
    false
}

pub fn supports_install_on_quit(_: &App) -> bool {
    false
}

pub fn start_if_packaged(_: &mut App) {}

pub fn check_with_dialog(_: &mut App) {}

pub(crate) fn revision(_: &App) -> u64 {
    0
}

pub(crate) fn revision_untracked(_: &App) -> u64 {
    0
}

pub(crate) fn progress_revision_untracked(_: &App) -> u64 {
    0
}

pub(crate) fn progress_pill(_: &App) -> Option<String> {
    None
}

pub(crate) fn web_update_pill(_: &App) -> Option<WebUpdatePill> {
    None
}

pub(crate) fn progress_summary(_: &App) -> Option<String> {
    None
}

pub(crate) fn progress_pill_pressed(_: &mut App, _: &mut Tx) {}

pub(crate) fn web_update_pill_pressed(_: &mut App, _: &mut Tx) {}

pub(crate) fn toast_closed(_: &mut App, _: u64) {}

pub(crate) fn toast_pressed(_: &mut App, _: u64, _: UpdateButton, _: &mut Tx) {}

pub(crate) fn menu_item() -> MenuItem {
    MenuItem::Check
}

pub(crate) fn menu_label(_: &MenuItem) -> Option<String> {
    None
}

pub(crate) fn run_menu(_: &mut App) {}

pub(crate) fn pending_version_untracked(_: &App) -> Option<String> {
    None
}

pub(crate) fn needs_whats_new() -> bool {
    false
}

pub(crate) fn settle_whats_new() -> bool {
    false
}

pub(crate) fn web_updater_is_idle(_: &App) -> bool {
    true
}

pub(crate) fn msg(_: &str, fallback: &str) -> String {
    fallback.to_owned()
}

pub(crate) fn state_data(_: &App) -> Data {
    Data::Nil
}

pub fn arm_relaunch_on_quit() -> bool {
    false
}

pub fn handoff_quit() -> bool {
    false
}

pub fn installs_on_quit() -> bool {
    false
}

pub fn finish_quit() {}

pub fn mark_quit_timing(_: &'static str) {}

pub fn mark_quit_timing_once(_: &'static str) {}

pub fn flush_quit_timing() {}
