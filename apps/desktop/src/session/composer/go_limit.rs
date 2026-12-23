//! Compatibility shim after removing OpenCode Go quota handling.

use opencode_kernel::Slot;
use opencode_kit::servers::ServerKey;
use opencode_ui::palette::Pal;
use rune::El;
use serde_json::Value;

use crate::App;

pub(crate) static GO_LIMIT: Slot<GoLimitTray> = Slot::new();

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum State {
    #[default]
    Hidden,
}

#[derive(Debug, Default)]
pub struct GoLimitTray {
    pub state: State,
}

pub(crate) struct GoFailureInput {
    pub(crate) server: ServerKey,
    pub(crate) session_id: String,
    pub(crate) assistant_id: String,
    pub(crate) created_ms: i64,
    pub(crate) ty: String,
    pub(crate) status: Option<u16>,
    pub(crate) retry_after_ms: Option<i64>,
    pub(crate) body: Option<String>,
}

pub(crate) fn tray_ready(_: &App, _: &Pal, _: &str) -> Option<El> {
    None
}

pub(crate) fn tray(_: &App, _: &Pal, _: &str) -> Option<El> {
    None
}

pub(crate) fn dismiss(_: &mut App) {}

pub(crate) fn on_event(
    _: &mut App,
    _: &str,
    _: &str,
    _: &Value,
    _: &[String],
    _: bool,
) -> bool {
    false
}

pub(crate) fn show_failure_ready(_: &mut App, _: GoFailureInput) -> bool {
    false
}

pub(crate) fn on_step_failed(_: &mut App, _: &str, _: &Value) -> bool {
    false
}

pub(crate) fn on_model_changed(_: &mut App, _: &str) -> bool {
    false
}

pub(crate) fn forget_server(_: &mut App, _: &ServerKey) {}

pub(crate) fn shown_for(_: &App, _: &str) -> bool {
    false
}

pub(crate) fn dock_stamp(_: &App) -> Option<(u64, i64, bool)> {
    None
}
