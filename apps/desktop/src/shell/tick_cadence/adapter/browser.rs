//! The standalone browser and its RPC are gone, so the embedded hosts are the only remaining
//! browser-adjacent surfaces. They stay polled through their own features; there is no browser
//! dormancy certificate or parked browser-RPC work to track here.

#![forbid(unsafe_code)]

use opencode_feature_tick_cadence::browser::BrowserDormancy;
use opencode_feature_tick_cadence::host::{BrowserProbeMode, BrowserProbeOutcome};

use crate::App;

pub(super) fn probe_browser(
    _s: &App,
    _now_clock: f64,
    _mode: BrowserProbeMode,
) -> BrowserProbeOutcome {
    BrowserProbeOutcome::InactiveUncertified
}

pub(super) fn dormancy_sig(_s: &App, _host_inbox_mail_seq: u64, _dormancy: BrowserDormancy) -> u64 {
    0
}

pub(super) fn is_browser_rpc_quiet_settled(_s: &App, _browser_dormant: bool) -> bool {
    true
}

pub(super) fn has_same_tick_browser_events(_s: &App) -> bool {
    false
}

pub(super) fn idle_background_fast_exit(_s: &App, _now_clock: f64) -> Option<(u64, u64, f64)> {
    None
}

pub(super) fn is_idle_background_still_valid(_s: &App, _console_ver: u64, _parked_rpc: u64) -> bool {
    false
}
