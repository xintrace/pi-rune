//! Compatibility shim after removing OpenCode free-tier quota handling.

use opencode_kernel::Slot;
use opencode_kit::servers::ServerKey;
use opencode_ui::palette::Pal;
use rune::{El, col};
use serde_json::Value;

use crate::App;

pub(crate) static FREE_LIMIT: Slot<FreeLimit> = Slot::new();

#[derive(Debug, Default)]
pub struct FreeLimit;

pub(crate) fn limit_reset_at(_: i64, _: Option<i64>) -> Option<i64> {
    None
}

pub(crate) fn on_step_failed(_: &mut App, _: &Value) -> bool {
    false
}

pub(crate) fn on_send(_: &mut App) {}

pub(crate) fn forget_server(_: &mut App, _: &ServerKey) {}

pub(crate) fn shown(_: &App) -> bool {
    false
}

pub(crate) fn panel(_: &Pal) -> El {
    col()
}

pub(crate) fn panel_ready(_: &Pal) -> El {
    col()
}
