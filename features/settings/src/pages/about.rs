//! Settings › About: pi-rune version, licence, source link and third-party notices.

pub mod notices;

use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use opencode_ui::palette::Pal;
use rune::{Cursor, El, Link, LinkPaint, TextStyle, Tx, col, row, rule, text};

use crate::host::SettingsHost;

pub use self::notices::{NoticesState, close as close_notices, dialog as notices_dialog};

const BODY: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.04);
const ROW_LABEL: TextStyle = TextStyle::new(13.0, 520.0).lh(18.0).tracking(-0.04);
const META: TextStyle = TextStyle::new(12.0, 440.0).lh(18.0).tracking(-0.02);
const PI_REPO: &str = "https://github.com/badlogic/pi-mono";

/// Kept for the host `AboutInfo` DTO; pi-rune has no external contributor count.
pub const FALLBACK_OTHERS: u32 = 0;

#[derive(Clone, Default)]
pub struct Wordmark;

impl Wordmark {
    pub fn activate(&mut self, _active: bool, _now: f64) {}
    pub fn letters_string(&self) -> String {
        "pi".to_owned()
    }
}

pub(super) fn request_brush_on_open(_: Option<rune::Waker>) {}

pub fn poll(s: &mut dyn SettingsHost, _now: f64, _tx: &mut Tx) -> bool {
    #[cfg(target_arch = "wasm32")]
    { notices::poll(s) }
    #[cfg(not(target_arch = "wasm32"))]
    { let _ = s; false }
}

fn copy_version(host: &mut dyn SettingsHost, value: &str, tx: &mut Tx) {
    tx.copy(value.to_owned());
    host.mark_copied("settings-about-version", tx);
}

pub fn view<H: SettingsHost + 'static>(s: &H, p: &Pal) -> El {
    let info = s.about_info();
    let version = if info.version.is_empty() { crate::build_version().to_owned() } else { info.version };
    let label = t!("settings.about.version", version = version);
    let copied = s.is_copied("settings-about-version");
    let copy = label.clone();
    let version_button = row()
        .key("settings-about-version")
        .role("button")
        .label(if copied { t!("common.copied") } else { t!("ui.message.copy") })
        .help(if copied { t!("common.copied") } else { t!("ui.message.copy") })
        .help_above()
        .help_open(copied)
        .h(30.0)
        .px(10.0)
        .radius(8.0)
        .fill(p.layer1)
        .box_shadow(Pal::ring_in(p.border_muted))
        .center_y()
        .cursor(Cursor::Pointer)
        .hover_group_focus()
        .hover(p.layer2)
        .focus_default(p)
        .on_press(move |s: &mut H, tx: &mut Tx| copy_version(s, &copy, tx))
        .child(text(label).font(META).color(p.muted).group_color(p.text));
    let link_hover = LinkPaint::new().color(p.text).underline(p.text);
    let repo_words = "github.com/badlogic/pi-mono";
    let repo = text(repo_words.to_owned())
        .key("settings-about-repository-link")
        .dir(rune::Direction::Ltr)
        .font(META)
        .color(p.muted)
        .link(Link::new(0..repo_words.len(), PI_REPO).role("link").label(repo_words).hover(link_hover))
        .on_link(|s: &mut H, url: &str, tx: &mut Tx| crate::open_external(s, url, tx));
    let notices_words = t!("settings.about.notices.title");
    let notices = row()
        .key(notices::TRIGGER_KEY)
        .role("button")
        .label_static(notices_words)
        .w_full()
        .min_h(56.0)
        .py(14.0)
        .gap(16.0)
        .center_y()
        .cursor(Cursor::Pointer)
        .focus_default(p)
        .hover_group_focus()
        .radius(6.0)
        .on_press(|s: &mut H, tx: &mut Tx| notices::open(s, tx))
        .child(text(notices_words.to_owned()).font(ROW_LABEL).color(p.text).grow(1.0))
        .child(text("›".to_owned()).font(BODY).color(p.faint).group_color(p.muted));
    let repository = row()
        .key("settings-about-repository")
        .w_full()
        .min_h(56.0)
        .py(14.0)
        .gap(16.0)
        .center_y()
        .child(text("GitHub".to_owned()).font(ROW_LABEL).color(p.text).grow(1.0))
        .child(repo);
    let links = col()
        .key("settings-about-links")
        .w_full()
        .px(18.0)
        .radius(12.0)
        .fill(p.layer1)
        .box_shadow(Pal::ring_in(p.border_muted))
        .child(repository)
        .child(rule(0.5, p.border))
        .child(notices);
    let description = t!("settings.about.description");
    let brand = row()
        .key("settings-about-hero")
        .w_full()
        .gap(16.0)
        .items_center()
        .child(
            row()
                .w(64.0)
                .h(64.0)
                .radius(18.0)
                .fill(p.layer1)
                .border(1.0, p.border)
                .border_layout()
                .items_center()
                .justify_center()
                .child(text("π".to_owned()).font(TextStyle::new(34.0, 650.0).lh(40.0)).color(p.text)),
        )
        .child(
            col()
                .grow(1.0)
                .shrink()
                .min_w(0.0)
                .gap(4.0)
                .child(text("pi-rune".to_owned()).font(TextStyle::new(26.0, 620.0).lh(32.0)).color(p.text))
                .child(text(description.to_owned()).font(BODY).color(p.muted).wrap()),
        )
        .child(version_button);
    let footer = row()
        .key("settings-about-footer")
        .w_full()
        .gap(8.0)
        .center_y()
        .justify_center()
        .child(text(t!("settings.about.license").to_owned()).font(META).color(p.faint))
        .child(text("·".to_owned()).font(META).color(p.faint))
        .child(text(t!("settings.about.copyright").to_owned()).font(META).color(p.faint));
    let content = col()
        .key("settings-about-content")
        .w_full()
        .max_w(620.0)
        .min_h(462.0)
        .pt(72.0)
        .pb(64.0)
        .gap(26.0)
        .child(brand)
        .child(links)
        .child(footer);
    col().key("settings-about").w_full().px(24.0).items_center().child(content)
}
