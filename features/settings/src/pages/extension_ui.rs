use opencode_kit::integration::{McpServer, McpStatus};
use opencode_kit::model::SkillInfo;
use opencode_ui::palette::Pal;
use opencode_ui::virtual_key::with_prefixed_key;
use opencode_ui::widgets;
use rune::{El, Span, TextStyle, Tx, row, text};

use super::BODY;
use crate::host::SettingsHost;

#[inline]
pub(super) fn mcp_row_parts<H: SettingsHost + 'static>(
    s: &H,
    p: &Pal,
    dir: &str,
    _key_prefix: &str,
    server: &McpServer,
    name_font: TextStyle,
    _wrap_temporary: bool,
) -> (El, El, Option<El>, El) {
    let disabled = server.status == McpStatus::Disabled;
    let name_el = text(server.name.clone())
        .font(name_font)
        .color(if disabled { p.muted } else { p.text })
        .truncate()
        .help_when_truncated(server.name.clone())
        .help_above()
        .shrink()
        .min_w(0.0);
    let trailing = s.mcp_row_trailing(p, dir, server);
    (widgets::status_dot(p, server.status.name()), name_el, None, trailing)
}

#[inline]
pub(super) fn skill_name<H: SettingsHost + 'static>(
    p: &Pal,
    _key: String,
    skill: &SkillInfo,
    name_font: TextStyle,
) -> El {
    text(skill.name.clone())
        .font(name_font)
        .color(p.text)
        .truncate()
        .help_when_truncated(skill.name.clone())
        .help_above()
        .shrink()
        .min_w(0.0)
}

#[inline(never)]
fn load_failed_retry_face(p: &Pal, key: &str, retry: &str) -> El {
    with_prefixed_key(key, "-retry", |k| text(retry.to_owned()).key(k))
        .role("button")
        .label(retry.to_owned())
        .font(BODY)
        .color(p.text)
        .spans(vec![Span::new(0, retry.len()).underline(p.text)])
}

#[inline(never)]
fn load_failed_frame(p: &Pal, key: &str, message: &str, retry_btn: El) -> El {
    row()
        .key(key.to_owned())
        .role("alert")
        .gap(8.0)
        .center_y()
        .child(text(message.to_owned()).font(BODY).color(p.danger))
        .child(retry_btn)
}

#[inline]
pub(super) fn load_failed<H: SettingsHost + 'static>(
    p: &Pal,
    key: &str,
    message: &str,
    retry: &str,
    on_retry: impl Fn(&mut dyn SettingsHost, &mut Tx) + 'static,
) -> El {
    let retry_btn = load_failed_retry_face(p, key, retry).on_press(move |s: &mut H, tx: &mut Tx| {
        tx.instant();
        on_retry(s, tx);
    });
    load_failed_frame(p, key, message, retry_btn)
}
