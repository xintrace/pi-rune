//! View rendering for the full-window server connect screen: Pi wordmark, address/password form
//! and connection errors.

use opencode_i18n::t;
use rune::{Align, Color, Cx, El, TextEdit, TextStyle, Tx, col, el, row, text};
use rune_kit::{ButtonVariant, TextInput};

use super::super::machine::{self, Error, Event, Field};
use super::{CONNECT_SCREEN, dispatch_form, submit_form};
use crate::App;
use crate::palette::{Pal, kit};

fn error_words(e: &Error) -> String {
    match e {
        Error::AddressInvalid => t!("server.connect.address.invalid").to_owned(),
        Error::Detail(words) => words.clone(),
        Error::Unauthorized | Error::ConnectionFailed => t!("server.connect.failed").to_owned(),
    }
}

fn brand(p: &Pal) -> El {
    let ink = p.text;
    col()
        .key("server-connect-brand")
        .role("img")
        .label("Pi")
        .items_center()
        .gap(6.0)
        .mb(8.0)
        .child(
            row()
                .w(56.0)
                .h(56.0)
                .radius(14.0)
                .fill(p.layer1)
                .border(1.0, p.border)
                .border_layout()
                .items_center()
                .justify_center()
                .child(text("Pi".to_owned()).font(TextStyle::new(26.0, 650.0).lh(32.0)).color(ink)),
        )
}

/// Renders the full-window `ConnectServerScreen`.
#[allow(deprecated)]
pub fn view(s: &App, p: &Pal, _cx: &Cx<App>) -> El {
    let c = s.kernel.slots.get(&CONNECT_SCREEN);
    let Some(open) = c.session.open_ref() else {
        return el().key("connect-server-empty").w_full().h_full().fill(p.bg_base);
    };
    let state = &open.state;
    let v = machine::view(state);
    let k = &kit(p);
    let danger: Color = session_view::palette::token(p.dark, "state-fg-danger").unwrap_or(p.danger);
    let header = col()
        .w_full()
        .items_center()
        .gap(8.0)
        .mb(16.0)
        .child(text(t!("server.connect.title")).role("heading").level(1).font(TextStyle::new(20.0, 530.0).lh(28.0)).color(p.text).align(Align::Center).wrap())
        .child(text(t!("server.connect.description")).font(TextStyle::new(13.0, 440.0).lh(20.0)).color(p.muted).align(Align::Center).wrap());

    let error_text = v.error.as_ref().map(error_words);
    let label = |words: &str| text(words.to_owned()).font(TextStyle::new(13.0, 530.0).lh(16.0)).color(p.text);
    let field = |key: &str, edit: &TextEdit, name: &str, placeholder: &str, invalid: bool, pick: fn(&mut App) -> &mut TextEdit, which: Field| {
        let mut input = TextInput::new(edit)
            .large()
            .width(None)
            .placeholder(placeholder.to_owned())
            .label(name.to_owned())
            .selection_style(p.field_selection)
            .invalid(invalid)
            .disabled(v.disabled)
            .on_edit(move |s: &mut App| pick(s))
            .on_change(move |s: &mut App, tx: &mut Tx| {
                let value = pick(s).text.clone();
                dispatch_form(s, Event::FieldChanged(which, value), tx);
            })
            .on_submit(|s: &mut App, tx: &mut Tx| submit_form(s, tx));
        if invalid && let Some(msg) = error_text.as_deref() {
            input = input.description(msg);
        }
        let built = input.build(k).min_h(44.0).key(key.to_owned());
        if invalid && error_text.is_some() {
            built.described_by("server-connect-error")
        } else {
            built
        }
    };

    let invalid = v.error.is_some();
    let mut form = col().key("server-connect-form").w_full().gap(20.0);
    form = form
        .child(
            col().w_full().gap(8.0)
                .child(label(t!("dialog.server.add.url")))
                .child(field("server-connect-url", &c.url, t!("dialog.server.add.url"), t!("dialog.server.add.placeholder"), invalid, |s| &mut s.kernel.slots.get_mut(&CONNECT_SCREEN).url, Field::Url)),
        )
        .child(
            col().w_full().gap(8.0)
                .child(label(t!("dialog.server.add.password")))
                .child(
                    super::super::dialog::secret_field(
                        k,
                        p.field_selection,
                        &c.password,
                        t!("dialog.server.add.password"),
                        t!("dialog.server.add.passwordPlaceholder"),
                        v.disabled,
                        "server-connect-password",
                        |s| &mut s.kernel.slots.get_mut(&CONNECT_SCREEN).password,
                        |s, tx| dispatch_form(s, Event::PasswordChanged, tx),
                        submit_form,
                    )
                    .min_h(44.0),
                ),
        );
    if let Some(err) = v.error.as_ref() {
        form = form.child(
            text(error_words(err))
                .key("server-connect-error")
                .role("alert")
                .font(TextStyle::new(13.0, 440.0).lh(20.0))
                .color(danger)
                .wrap(),
        );
    }
    let has_input = !state.draft.url.trim().is_empty();
    let submit_label = if v.busy { t!("dialog.server.add.checking") } else { t!("server.connect.button") };
    let submit = crate::widgets::button(submit_label, ButtonVariant::Contrast)
        .size(rune_kit::ButtonSize::Large)
        .disabled(v.disabled || !has_input)
        .on_press(|s: &mut App, tx: &mut Tx| submit_form(s, tx))
        .build(k)
        .w_full()
        .min_h(44.0)
        .key("server-connect-submit");

    let content = col()
        .key("server-connect-content")
        .w_full()
        .max_w(360.0)
        .gap(16.0)
        .child(brand(p))
        .child(header)
        .child(form.child(submit));

    col()
        .key("connect-server")
        .role("main")
        .label(t!("server.connect.title"))
        .w_full()
        .h_full()
        .min_h(0.0)
        .fill(p.bg_base)
        .scroll(rune::ScrollSpec { stick_bottom: false })
        .items_center()
        .justify_center()
        .pt(48.0)
        .pb(32.0)
        .px(24.0)
        .child(content)
}
