//! Settings › About: pi-rune version, bundled Pi runtime and licence.

use opencode_i18n::t;
use opencode_ui::focus::FocusExt;
use opencode_ui::palette::Pal;
use rune::{Color, Cursor, El, TextStyle, Tx, col, el, row, text};

use crate::host::SettingsHost;

const BODY: TextStyle = TextStyle::new(13.0, 440.0).lh(20.0).tracking(-0.04);
const ROW_LABEL: TextStyle = TextStyle::new(13.0, 520.0).lh(18.0).tracking(-0.04);
const META: TextStyle = TextStyle::new(12.0, 440.0).lh(18.0).tracking(-0.02);
const PI_VERSION: &str = include_str!("../../../../PI_VERSION");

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

#[cfg(target_arch = "wasm32")]
pub(super) fn request_brush_on_open(_: Option<rune::Waker>) {}

pub fn poll(_s: &mut dyn SettingsHost, _now: f64, _tx: &mut Tx) -> bool {
    false
}

fn copy_version(host: &mut dyn SettingsHost, value: &str, tx: &mut Tx) {
    tx.copy(value.to_owned());
    host.mark_copied("settings-about-version", tx);
}

fn app_icon() -> El {
    const CELL: f32 = 7.0;
    const PIXELS: [(u8, u8); 10] = [
        (0, 0),
        (1, 0),
        (2, 0),
        (0, 1),
        (2, 1),
        (0, 2),
        (1, 2),
        (3, 2),
        (0, 3),
        (3, 3),
    ];
    let ink = Color::srgb(0x17181A);
    let mark = el()
        .key("settings-about-icon-mark")
        .size(CELL * 4.0, CELL * 4.0)
        .children(PIXELS.into_iter().map(|(x, y)| {
            el().absolute(f32::from(x) * CELL, f32::from(y) * CELL)
                .size(CELL, CELL)
                .fill(ink)
        }));
    row()
        .key("settings-about-icon")
        .w(64.0)
        .h(64.0)
        .radius(16.0)
        .fill(Color::WHITE)
        .border(1.0, Color::srgb(0xEBEBEB))
        .border_layout()
        .items_center()
        .justify_center()
        .child(mark)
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
    let pi_version = PI_VERSION.trim();
    let pi_title = t!("settings.about.piVersion");
    let runtime = row()
        .key("settings-about-pi")
        .w_full()
        .min_h(56.0)
        .px(18.0)
        .py(14.0)
        .gap(16.0)
        .center_y()
        .radius(12.0)
        .fill(p.layer1)
        .box_shadow(Pal::ring_in(p.border_muted))
        .child(text(pi_title.to_owned()).font(ROW_LABEL).color(p.text).grow(1.0))
        .child(text(format!("v{pi_version}")).font(ROW_LABEL).color(p.text));
    let description = t!("settings.about.description");
    let brand = row()
        .key("settings-about-hero")
        .w_full()
        .gap(16.0)
        .items_center()
        .child(app_icon())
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
        .child(runtime)
        .child(footer);
    col().key("settings-about").w_full().px(24.0).items_center().child(content)
}
