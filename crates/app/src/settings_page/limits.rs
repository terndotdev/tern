//! The settings page's way to the numbers the active server lets the user set.
//! What each is, and how its row reads, is in the view of its feature. Here is
//! what the server says of it, and the change it is asked for.

use std::rc::Rc;

use gpui_kit::*;
use tern_connections::servers::ServerKey;
use tern_protocol::limits::{GIT_FETCH_MILLIS, MINUTE_MILLIS};
use tern_protocol::server::{ServerConfig, ServerSettings, SettingsPatch};
use tern_providers_view::minutes_setting::{Item as Minutes, Shown};
use tern_ui::look;
use tern_ui::number_setting::Save;

use super::given::{self, Given};
use crate::l10n::t;

/// One number, or whether something is done at all.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum ServerItem {
    /// After how long without activity a thread settles.
    SettleAfter,
    /// How long the server waits on its agents.
    Agents(Minutes),
    /// Whether a Git status fetches from the remote first.
    FetchRemotes,
    /// How many wakes by comments alone end the watch of a pull request.
    WatchComments,
    /// How many lines a terminal keeps.
    TerminalLines,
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
            Self::Agents(item) => item.texts(cx),
            Self::FetchRemotes => tern_git_view::fetch_setting::texts(cx),
            Self::WatchComments => tern_git_view::watch_setting::texts(cx),
            Self::TerminalLines => tern_terminal_view::settings::texts(cx),
        }
    }

    /// What `settings` say of it, those of a server with `config`.
    fn said(self, settings: Option<&ServerSettings>, config: Option<&ServerConfig>) -> Said {
        let Some((settings, config)) = settings.zip(config) else {
            return Said::NotYet;
        };
        // tern's own are there only where they can be set.
        let own =
            |number: Option<u32>| number.map_or(Said::TooOld, |number| Said::Number(Some(number)));
        // Upstream has these too, so older servers say them and refuse a change.
        let upstreams = |said: Option<Said>| {
            if config.supports_limit_settings() {
                said.unwrap_or(Said::NotYet)
            } else {
                Said::TooOld
            }
        };
        match self {
            Self::SettleAfter => {
                upstreams(settings.sidebar_auto_settle_after_days.map(Said::Number))
            }
            Self::Agents(Minutes::CheckAgents) => {
                upstreams(settings.provider_health_refresh_interval.map(|interval| {
                    // An edited file can have part of a minute, which counts as a whole one.
                    Said::Number(Some(interval.div_ceil(MINUTE_MILLIS)))
                }))
            }
            Self::FetchRemotes => upstreams(
                settings
                    .automatic_git_fetch_interval
                    .map(|interval| Said::Switch(interval != 0)),
            ),
            Self::Agents(Minutes::StopIdle) => settings
                .idle_agent_release_minutes
                .map_or(Said::TooOld, Said::Number),
            Self::Agents(Minutes::StopFailingClaude) => own(settings.claude_retry_limit_minutes),
            Self::Agents(Minutes::StopSilentAntigravity) => {
                own(settings.antigravity_silence_limit_minutes)
            }
            Self::Agents(Minutes::SayNoResponse) => own(settings.agent_silence_notice_minutes),
            Self::WatchComments => own(settings.pull_request_watch_comment_limit),
            Self::TerminalLines => own(settings.terminal_scrollback_lines),
        }
    }

    /// The change to `number`, or to off.
    fn change(self, number: Option<u32>) -> SettingsPatch {
        let mut patch = SettingsPatch::default();
        match self {
            Self::SettleAfter => patch.sidebar_auto_settle_after_days = Some(number),
            Self::Agents(Minutes::CheckAgents) => {
                let interval = number.map(|minutes| minutes.saturating_mul(MINUTE_MILLIS));
                patch.provider_health_refresh_interval = interval;
            }
            Self::FetchRemotes => patch.automatic_git_fetch_interval = Some(number.unwrap_or(0)),
            Self::Agents(Minutes::StopIdle) => patch.idle_agent_release_minutes = Some(number),
            Self::Agents(Minutes::StopFailingClaude) => patch.claude_retry_limit_minutes = number,
            Self::Agents(Minutes::StopSilentAntigravity) => {
                patch.antigravity_silence_limit_minutes = number
            }
            Self::Agents(Minutes::SayNoResponse) => patch.agent_silence_notice_minutes = number,
            Self::WatchComments => patch.pull_request_watch_comment_limit = number,
            Self::TerminalLines => patch.terminal_scrollback_lines = number,
        }
        patch
    }
}

/// What the active server says of `item`, and where a change of it goes.
fn shown(item: ServerItem, given: &Entity<Given>, cx: &App) -> (ElementId, Said, Save) {
    let of = given.read(cx);
    let said = item.said(of.settings(), of.config());
    let server = of.server().cloned();
    let id = {
        let server = server.as_ref().map_or("", ServerKey::origin);
        ElementId::from(SharedString::from(format!("limit-{item:?}-{server}")))
    };
    let given = given.clone();
    let save: Save = Rc::new(move |number, cx| {
        let change = given.read(cx).asks().change.clone();
        let answer = given::change(&change, server.as_ref(), item.change(number), cx);
        cx.spawn(async move |cx| {
            let saved = answer.await;
            saved.map_err(|failure| {
                cx.update(|cx| tern_scheduled_view::workflows::setting::not_saved(&failure, cx))
            })
        })
    });
    (id, said, save)
}

/// Why there is nothing to set.
fn why_not(said: Said, cx: &App) -> &'static str {
    match said {
        Said::TooOld => t(cx).sleep_unsupported,
        _ => tern_providers_view::text::t(cx).limits.setting_unknown,
    }
}

/// How long the active server waits on its agents for `item`.
pub(super) fn agent_minutes(item: Minutes, given: &Entity<Given>, cx: &App) -> Shown {
    let (id, said, save) = shown(ServerItem::Agents(item), given, cx);
    let minutes = match said {
        Said::Number(minutes) => Ok(minutes),
        said => Err(why_not(said, cx)),
    };
    Shown { id, minutes, save }
}

/// `item`'s row, over what the active server says of it.
pub(super) fn row(item: ServerItem, given: &Entity<Given>, cx: &App) -> AnyElement {
    if let ServerItem::Agents(item) = item {
        return item.row(agent_minutes(item, given, cx), cx);
    }
    let (id, said, save) = shown(item, given, cx);
    match (item, said) {
        (ServerItem::SettleAfter, Said::Number(days)) => {
            tern_sidebar_view::settings::settle_row(id, days, save, cx)
        }
        (ServerItem::WatchComments, Said::Number(Some(wakes))) => {
            tern_git_view::watch_setting::row(id, wakes, save, cx)
        }
        (ServerItem::TerminalLines, Said::Number(Some(lines))) => {
            tern_terminal_view::settings::row(id, lines, save, cx)
        }
        (ServerItem::FetchRemotes, Said::Switch(on)) => {
            let update = &given.read(cx).asks().update;
            let save = update.with(move |on: bool| item.change(on.then_some(GIT_FETCH_MILLIS)));
            tern_git_view::fetch_setting::row(on, move |on, cx| save.send(on, cx), cx)
        }
        (_, said) => {
            let [label, ..] = item.texts(cx);
            let why = Some(look::with_code(why_not(said, cx), cx));
            look::setting_row(label, why, Empty.into_any_element(), cx)
        }
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tern_protocol::limits::GIT_FETCH_MILLIS;
    use tern_protocol::server::{ServerConfig, ServerSettings};

    // Not all of it: GPUI has a `test` of its own.
    use super::{Minutes, Said, ServerItem};

    /// Upstream has these too.
    const ITEMS: [ServerItem; 3] = [
        ServerItem::SettleAfter,
        ServerItem::Agents(Minutes::CheckAgents),
        ServerItem::FetchRemotes,
    ];

    const OWN: [(ServerItem, &str); 6] = [
        (
            ServerItem::Agents(Minutes::StopIdle),
            "idleAgentReleaseMinutes",
        ),
        (
            ServerItem::Agents(Minutes::StopFailingClaude),
            "claudeRetryLimitMinutes",
        ),
        (
            ServerItem::Agents(Minutes::StopSilentAntigravity),
            "antigravitySilenceLimitMinutes",
        ),
        (
            ServerItem::Agents(Minutes::SayNoResponse),
            "agentSilenceNoticeMinutes",
        ),
        (ServerItem::WatchComments, "pullRequestWatchCommentLimit"),
        (ServerItem::TerminalLines, "terminalScrollbackLines"),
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

    /// The servers that take a change of upstream's settings alone do not have tern's own.
    #[test]
    fn terns_own_are_set_where_the_server_has_them() {
        let config = config(true);
        for (item, key) in OWN {
            let said = |sent| item.said(Some(&settings(sent)), Some(&config));
            assert_eq!(said(json!({ key: 20 })), Said::Number(Some(20)), "{key}");
            assert_eq!(said(json!({})), Said::TooOld, "{key}");
            assert_eq!(item.said(None, None), Said::NotYet, "{key}");
            let change = serde_json::to_value(item.change(Some(20))).unwrap();
            assert_eq!(change, json!({ key: 20 }));
        }
        let [(idle, key), ..] = OWN;
        let off = settings(json!({ key: null }));
        assert_eq!(idle.said(Some(&off), Some(&config)), Said::Number(None));
        let change = serde_json::to_value(idle.change(None)).unwrap();
        assert_eq!(change, json!({ key: null }));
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
                ServerItem::Agents(Minutes::CheckAgents),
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
