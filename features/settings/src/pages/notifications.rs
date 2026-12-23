//! Settings › Notifications (`settings/notifications/notifications.tsx`): Desktop notifications
//! (Agent, Permissions, Questions, Errors).

use opencode_i18n::{key, t};
use opencode_ui::palette::Pal;
use opencode_ui::popup::PopupHost;
use rune::{El, col};

use super::{header, page_with};
use crate::host::SettingsHost;
use crate::preferences::{self, PreferenceKey, PreferencePage, PreferenceRow};
use crate::types::NotifyKind;
use crate::{change_settings, list};

const NOTIFICATIONS: opencode_i18n::Key = key!("settings.general.section.notifications");

fn set_notify(s: &mut dyn SettingsHost, kind: NotifyKind, on: bool) {
    let enabling = on && !s.settings().notify.get(kind);
    change_settings(s, |x| x.notify.set(kind, on));
    if enabling {
        s.request_notification_permission();
    }
}

const fn notify_row(
    target: &'static str,
    control: &'static str,
    title: opencode_i18n::Key,
    description: opencode_i18n::Key,
    get: fn(&crate::Settings) -> bool,
    write: fn(&mut dyn SettingsHost, bool),
    keywords: &'static str,
) -> PreferenceRow {
    PreferenceRow::switch_host(
        PreferencePage::Notifications,
        PreferenceKey::new(target, control),
        title,
        description,
        get,
        write,
    )
    .section(NOTIFICATIONS)
    .keywords(keywords)
}

pub(crate) const NOTIFY_PREFERENCES: &[PreferenceRow] = &[
    notify_row(
        "settings-notifications-agent",
        "notify-agent",
        key!("settings.general.notifications.agent.title"),
        key!("settings.general.notifications.agent.description"),
        |s| s.notify.get(NotifyKind::Agent),
        |s, on| set_notify(s, NotifyKind::Agent, on),
        "desktop notifications agent",
    ),
    notify_row(
        "settings-notifications-permissions",
        "notify-permissions",
        key!("settings.general.notifications.permissions.title"),
        key!("settings.general.notifications.permissions.description"),
        |s| s.notify.get(NotifyKind::Permission),
        |s, on| set_notify(s, NotifyKind::Permission, on),
        "desktop notifications permissions",
    ),
    notify_row(
        "settings-notifications-questions",
        "notify-questions",
        key!("settings.general.notifications.questions.title"),
        key!("settings.general.notifications.questions.description"),
        |s| s.notify.get(NotifyKind::Question),
        |s, on| set_notify(s, NotifyKind::Question, on),
        "desktop notifications questions mcp elicitation input",
    ),
    notify_row(
        "settings-notifications-errors",
        "notify-errors",
        key!("settings.general.notifications.errors.title"),
        key!("settings.general.notifications.errors.description"),
        |s| s.notify.get(NotifyKind::Error),
        |s, on| set_notify(s, NotifyKind::Error, on),
        "desktop notifications errors",
    ),
    PreferenceRow::switch(
        PreferencePage::Notifications,
        PreferenceKey::new("settings-notifications-previews", "notify-previews"),
        key!("rune.settings.notifications.previews.title"),
        key!("rune.settings.notifications.previews.description"),
        |s| s.notify.previews,
        |x, on| x.notify.previews = on,
    )
    .section(NOTIFICATIONS)
    .keywords("desktop notifications message previews reply error privacy screen share"),
];

pub fn view<H: SettingsHost + PopupHost + 'static>(s: &H, p: &Pal) -> El {
    let notify = preferences::render_rows(s, p, NOTIFY_PREFERENCES);
    let body = col()
        .w_full()
        .gap(32.0)
        .child(super::section(p, "settings-notifications-section", Some(t!("settings.general.section.notifications")), list(p, "notifications-list", super::rows(s, p, 20.0, notify))));
    page_with(p, "settings-notifications-page", header(p, t!("settings.tab.notifications"), t!("rune.settings.notifications.description")), body, true)
}
