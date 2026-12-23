//! Shared engine-status cards and stable surface identities for embedded WebViews.

use std::hash::{Hash, Hasher};

use browser_pane::{Distrust, EngineStatus, Fault, Net};
use opencode_ui::focus::FocusExt;
use opencode_ui::odometer::odometer_end;
use opencode_ui::palette::Pal;
use opencode_ui::style::{UI_MED, UI_SMALL};
use rune::{El, Spring, col, el, row, text};

pub enum PreviewTarget {
    NotPreview,
    Refused(&'static str),
    Preview {
        display_url: String,
        spec: browser_pane::PreviewSpec,
    },
}

/// Stable per-instance identity for simultaneous embed and PDF surfaces sharing an `El::key`.
pub fn surface_instance_id(kind: u8, plugin: &str, item: &str, node_key: Option<&str>) -> u64 {
    let mut h = rustc_hash::FxHasher::default();
    kind.hash(&mut h);
    plugin.hash(&mut h);
    item.hash(&mut h);
    node_key.hash(&mut h);
    h.finish()
}

pub fn fault_text(fault: &Fault) -> String {
    use opencode_i18n::t;
    let mb = |b: &u64| b.div_ceil(1_000_000);
    match fault {
        Fault::NotPublished => t!("rune.browser.engine.fault.notPublished").to_owned(),
        Fault::Incompatible { expected, served } => t!("rune.browser.engine.fault.incompatible", expected = expected, served = served),
        Fault::Unreachable { host, why: Net::NotFound } => t!("rune.browser.engine.fault.offline", host = host),
        Fault::Unreachable { host, why: Net::Secure } => t!("rune.browser.engine.fault.secure", host = host),
        Fault::Unreachable { host, why: Net::Proxy } => t!("rune.browser.engine.fault.proxy", host = host),
        Fault::Unreachable { host, why: Net::Refused | Net::TimedOut | Net::Other } => t!("rune.browser.engine.fault.connect", host = host),
        Fault::Blocked { host, status } => t!("rune.browser.engine.fault.blocked", host = host, status = status),
        Fault::Server { host, status } => t!("rune.browser.engine.fault.server", host = host, status = status),
        Fault::Unexpected { host } => t!("rune.browser.engine.fault.unexpected", host = host),
        Fault::Interrupted { have, total } => t!("rune.browser.engine.fault.interrupted", have = mb(have), total = mb(total)),
        Fault::Corrupt => t!("rune.browser.engine.fault.corrupt").to_owned(),
        Fault::Untrusted(Distrust::Signer { file, signer }) => t!("rune.browser.engine.fault.signer", file = file, signer = signer),
        Fault::Untrusted(Distrust::Unsigned { file }) => t!("rune.browser.engine.fault.unsigned", file = file),
        Fault::Untrusted(Distrust::Rule) => t!("rune.browser.engine.fault.untrusted").to_owned(),
        Fault::NoSpace { need, free } => t!("rune.browser.engine.fault.noSpace", need = mb(need), free = mb(free)),
        Fault::DiskFull => t!("rune.browser.engine.fault.diskFull").to_owned(),
        Fault::NoMemory => t!("rune.browser.engine.fault.noMemory").to_owned(),
        Fault::Write(error) => t!("rune.browser.engine.fault.write", error = error),
        Fault::Dirs(error) => t!("rune.browser.engine.fault.dirs", error = error),
        Fault::Busy => t!("rune.browser.engine.fault.busy").to_owned(),
        Fault::Launch(error) => t!("rune.browser.engine.fault.launch", error = error),
        Fault::Prevented(error) => t!("rune.browser.engine.fault.prevented", error = error),
        Fault::Damaged(code) => t!("rune.browser.engine.fault.damaged", code = format!("{code:#x}")),
        Fault::Exited(Some(code)) => t!("rune.browser.engine.fault.exited", code = format!("{code:#x}")),
        Fault::Exited(None) | Fault::Stopped { .. } => t!("rune.browser.engine.fault.stopped").to_owned(),
        Fault::Hung => t!("rune.browser.engine.fault.hung").to_owned(),
        Fault::OutOfMemory => t!("rune.browser.engine.fault.outOfMemory").to_owned(),
    }
}

pub struct ProgressKeys {
    pub card: &'static str,
    pub mb: &'static str,
    pub track: &'static str,
    pub fill: &'static str,
}

pub fn engine_progress_card(
    p: &Pal,
    status: &EngineStatus,
    keys: ProgressKeys,
    footer: impl FnOnce() -> Option<El>,
) -> Option<El> {
    let (label, bytes, frac) = match status {
        EngineStatus::Downloading { downloaded_bytes, total_bytes } => {
            let frac = total_bytes
                .filter(|&t| t > 0)
                .map_or(0.25, |t| (*downloaded_bytes as f32 / t as f32).clamp(0.03, 1.0));
            (opencode_i18n::t!("rune.browser.engine.downloading"), Some((*downloaded_bytes, *total_bytes)), frac)
        }
        EngineStatus::Verifying => (opencode_i18n::t!("rune.browser.engine.verifying"), None, 1.0),
        EngineStatus::Paused(reason) => (reason.describe(), None, 0.25),
        _ => return None,
    };
    let bar_w = 240.0;
    let odometer = bytes.map(|(downloaded_bytes, total_bytes)| {
        let done_mb = (downloaded_bytes as f64 / 1_000_000.0).floor();
        let tot_mb = total_bytes.filter(|&t| t > 0).map(|t| (t as f64 / 1_000_000.0).round().max(1.0));
        let odo_label = match tot_mb {
            Some(tot) => format!("{done_mb:.0} / {tot:.0} MB"),
            None => format!("{done_mb:.0} MB"),
        };
        odometer_end(keys.mb, odo_label, done_mb, UI_MED, p.text)
    });
    Some(
        col()
            .key(keys.card)
            .grow(1.0)
            .min_h(0.0)
            .w_full()
            .center()
            .padding(28.0)
            .gap(10.0)
            .child(row().w(bar_w).center_y().child(text(label.to_owned()).font(UI_SMALL).color(p.muted).grow(1.0).shrink().min_w(0.0).truncate_fade()).children(odometer))
            .child(
                el().key(keys.track)
                    .w(bar_w)
                    .h(5.0)
                    .radius(2.5)
                    .clip_rounded(2.5)
                    .fill(p.layer3)
                    .child(el().key(keys.fill).w(bar_w * frac).h(5.0).radius(2.5).fill(p.icon).motion(Spring::new(0.25, 0.0))),
            )
            .children(footer()),
    )
}

