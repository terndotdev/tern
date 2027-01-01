//! The settings page's way to the numbers the active server lets the user set.
//! What each is, and how its row reads, is in the view of its feature. Here is
//! what the server says of it, and the change it is asked for.

use std::rc::Rc;

use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_protocol::limits::{GIT_FETCH_MILLIS, MINUTE_MILLIS};
use tern_protocol::server::{ServerConfig, ServerSettings, SettingsPatch};
use tern_ui::look;
use tern_ui::number_setting::Save;

use crate::l10n::t;
use crate::workspace::{self, server_settings};

/// One number, or whether something is done at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerItem {
    /// After how long without activity a thread settles.
    SettleAfter,
    /// How often the agents are checked.
    CheckAgents,
    /// Whether a Git status fetches from the remote first.
    FetchRemotes,
}

/// What a server says of an item.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Said {
    /// A number, or `None` while it is off.
    Number(Option<u32>),
    Switch(bool),
    /// It did not send its settings yet.
    NotYet,
    /// It is too old to take a change.
    TooOld,
}

impl ServerItem {
    /// A label, what the setting does, and words it is also found by.
    pub(super) fn texts(self, cx: &App) -> [&'static str; 3] {
        match self {
            Self::SettleAfter => tern_sidebar_view::settings::settle_texts(cx),
            Self::CheckAgents => tern_providers_view::check_setting::texts(cx),
            Self::FetchRemotes => tern_git_view::fetch_setting::texts(cx),
        }
    }

    /// What `settings` say of it, those of a server with `config`.
    fn said(self, settings: Option<&ServerSettings>, config: Option<&ServerConfig>) -> Said {
        let Some((settings, config)) = settings.zip(config) else {
            return Said::NotYet;
        };
        if !config.supports_limit_settings() {
            return Said::TooOld;
        }
        let said = match self {
            Self::SettleAfter => settings.sidebar_auto_settle_after_days.map(Said::Number),
            Self::CheckAgents => settings.provider_health_refresh_interval.map(|interval| {
                // An edited file can have part of a minute, which counts as a whole one.
                Said::Number(Some(interval.div_ceil(MINUTE_MILLIS)))
            }),
            Self::FetchRemotes => settings
                .automatic_git_fetch_interval
                .map(|interval| Said::Switch(interval != 0)),
        };
        said.unwrap_or(Said::NotYet)
    }

    /// The change to `number`, or to off.
    fn change(self, number: Option<u32>) -> SettingsPatch {
        let mut patch = SettingsPatch::default();
        match self {
            Self::SettleAfter => patch.sidebar_auto_settle_after_days = Some(number),
            Self::CheckAgents => {
                let interval = number.map(|minutes| minutes.saturating_mul(MINUTE_MILLIS));
                patch.provider_health_refresh_interval = interval;
            }
            Self::FetchRemotes => patch.automatic_git_fetch_interval = Some(number.unwrap_or(0)),
        }
        patch
    }
}

/// `item`'s row, over what the active server says of it.
pub(super) fn row(item: ServerItem, cx: &App) -> AnyElement {
    let config = workspace::new_thread_settings(cx).map(|(_, config, _)| config);
    let said = item.said(super::server_settings(cx), config);
    let server = server_settings::active(cx);
    let id = {
        let server = server.as_ref().map_or("", ServerKey::origin);
        ElementId::from(SharedString::from(format!("limit-{item:?}-{server}")))
    };
    let save: Save = Rc::new(move |number, cx| {
        let answer = server_settings::ask(server.as_ref(), item.change(number), cx);
        cx.spawn(async move |cx| {
            let saved = answer.await;
            saved.map_err(|failure| {
                cx.update(|cx| tern_scheduled_view::workflows::setting::not_saved(&failure, cx))
            })
        })
    });
    match (item, said) {
        (ServerItem::SettleAfter, Said::Number(days)) => {
            tern_sidebar_view::settings::settle_row(id, days, save, cx)
        }
        (ServerItem::CheckAgents, Said::Number(Some(minutes))) => {
            tern_providers_view::check_setting::row(id, minutes, save, cx)
        }
        (ServerItem::FetchRemotes, Said::Switch(on)) => {
            let save = move |on: bool, cx: &mut App| {
                let change = item.change(on.then_some(GIT_FETCH_MILLIS));
                workspace::update_server_settings(change, cx)
            };
            tern_git_view::fetch_setting::row(on, save, cx)
        }
        (_, said) => {
            let [label, ..] = item.texts(cx);
            let why = match said {
                Said::TooOld => t(cx).sleep_unsupported,
                _ => tern_providers_view::text::t(cx).limits.setting_unknown,
            };
            look::setting_row(
                label,
                Some(look::with_code(why, cx)),
                Empty.into_any_element(),
                cx,
            )
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_protocol::limits::GIT_FETCH_MILLIS;
    use tern_protocol::server::{ServerConfig, ServerSettings};

    // Not all of it: GPUI has a `test` of its own.
    use super::{Said, ServerItem};

    const ITEMS: [ServerItem; 3] = [
        ServerItem::SettleAfter,
        ServerItem::CheckAgents,
        ServerItem::FetchRemotes,
    ];

    fn config(takes_changes: bool) -> ServerConfig {
        let config = json!({
            "environment": {
                "environmentId": "one", "capabilities": { "limitSettings": takes_changes },
            },
            "providers": [],
        });
        serde_json::from_value(config).unwrap()
    }

    fn settings(settings: serde_json::Value) -> ServerSettings {
        serde_json::from_value(settings).unwrap()
    }

    #[test]
    fn a_row_shows_what_the_server_goes_by() {
        let said = |sent| {
            let settings = settings(sent);
            ITEMS.map(|item| item.said(Some(&settings), Some(&config(true))))
        };
        let usual = json!({
            "sidebarAutoSettleAfterDays": 7,
            "providerHealthRefreshInterval": 300_000,
            "automaticGitFetchInterval": 30_000,
        });
        assert_eq!(
            said(usual),
            [
                Said::Number(Some(7)),
                Said::Number(Some(5)),
                Said::Switch(true)
            ]
        );
        let off = json!({
            "sidebarAutoSettleAfterDays": null,
            "providerHealthRefreshInterval": 90_500,
            "automaticGitFetchInterval": 0,
        });
        assert_eq!(
            said(off),
            [
                Said::Number(None),
                Said::Number(Some(2)),
                Said::Switch(false)
            ]
        );
    }

    /// The servers of before have these settings too, and refuse a change of them.
    #[test]
    fn a_server_that_takes_no_change_is_to_be_updated() {
        let sent = settings(json!({
            "sidebarAutoSettleAfterDays": 7,
            "providerHealthRefreshInterval": 300_000,
            "automaticGitFetchInterval": 30_000,
        }));
        for item in ITEMS {
            assert_eq!(item.said(Some(&sent), Some(&config(false))), Said::TooOld);
            assert_eq!(item.said(None, Some(&config(true))), Said::NotYet);
            assert_eq!(item.said(Some(&sent), None), Said::NotYet);
        }
    }

    #[test]
    fn a_change_names_its_setting_alone_in_the_servers_unit() {
        let sent = |item: ServerItem, number| serde_json::to_value(item.change(number)).unwrap();
        for (item, number, patch) in [
            (
                ServerItem::SettleAfter,
                Some(3),
                json!({ "sidebarAutoSettleAfterDays": 3 }),
            ),
            (
                ServerItem::SettleAfter,
                None,
                json!({ "sidebarAutoSettleAfterDays": null }),
            ),
            (
                ServerItem::CheckAgents,
                Some(2),
                json!({ "providerHealthRefreshInterval": 120_000 }),
            ),
            (
                ServerItem::FetchRemotes,
                Some(GIT_FETCH_MILLIS),
                json!({ "automaticGitFetchInterval": 30_000 }),
            ),
            (
                ServerItem::FetchRemotes,
                None,
                json!({ "automaticGitFetchInterval": 0 }),
            ),
        ] {
            assert_eq!(sent(item, number), patch);
        }
    }
}
