//! How long the server waits on its agents, each a row of the settings: how often
//! it checks them, when it stops one that has nothing to do or gets nowhere, and
//! when it says that one does not respond.

use std::rc::Rc;

use gpui_kit::*;
use tern_protocol::limits::{
    ANTIGRAVITY_SILENCE_MINUTES, CLAUDE_RETRY_MINUTES, IDLE_AGENT_MINUTES, Limit,
    PROVIDER_CHECK_MINUTES, SILENCE_NOTICE_MINUTES,
};
use tern_ui::look;
use tern_ui::number_setting::{NumberSetting, Save};

use crate::text::t;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Item {
    /// How often sign-ins, models and usage limits are read again.
    CheckAgents,
    /// When an agent is stopped after its turn, which can be never.
    StopIdle,
    /// When a turn of Claude that gets no answer is stopped.
    StopFailingClaude,
    /// When a turn of Antigravity that makes no progress is stopped.
    StopSilentAntigravity,
    /// When a conversation says that its agent does not respond.
    SayNoResponse,
}

impl Item {
    /// The row's label, what it does, and words it is also found by.
    pub fn texts(self, cx: &App) -> [&'static str; 3] {
        let t = t(cx);
        match self {
            Self::CheckAgents => t.setting_check_every,
            Self::StopIdle => t.setting_stop_idle,
            Self::StopFailingClaude => t.setting_stop_failing_claude,
            Self::StopSilentAntigravity => t.setting_stop_silent_antigravity,
            Self::SayNoResponse => t.setting_say_no_response,
        }
    }

    fn limit(self) -> Limit {
        match self {
            Self::CheckAgents => PROVIDER_CHECK_MINUTES,
            Self::StopIdle => IDLE_AGENT_MINUTES,
            Self::StopFailingClaude => CLAUDE_RETRY_MINUTES,
            Self::StopSilentAntigravity => ANTIGRAVITY_SILENCE_MINUTES,
            Self::SayNoResponse => SILENCE_NOTICE_MINUTES,
        }
    }

    pub(crate) fn setting(self, shown: Shown, minutes: Option<u32>, cx: &App) -> NumberSetting {
        let [label, help, _] = self.texts(cx);
        let Limit { range, default } = self.limit();
        NumberSetting {
            id: shown.id,
            label,
            help,
            value: minutes,
            range,
            default,
            step: 1,
            unit: Some(t(cx).minutes),
            can_be_off: self == Self::StopIdle,
            save: shown.save,
        }
    }

    /// Its row in a section of the settings.
    pub fn row(self, shown: Shown, cx: &App) -> AnyElement {
        match shown.minutes {
            Ok(minutes) => self.setting(shown, minutes, cx).into_any_element(),
            Err(why) => {
                let [label, ..] = self.texts(cx);
                let why = Some(look::with_code(why, cx));
                look::setting_row(label, why, Empty.into_any_element(), cx)
            }
        }
    }
}

/// What a server says of one, where its row reads it.
pub struct Shown {
    /// Names the server and the item.
    pub id: ElementId,
    /// How many minutes, `None` while it is off, or why the server has none to
    /// say.
    pub minutes: Result<Option<u32>, &'static str>,
    pub save: Save,
}

/// A server's defaults, which no change reaches: what the examples and the tests show.
pub fn example(item: Item, _: &App) -> Shown {
    Shown {
        id: SharedString::from(format!("{item:?}")).into(),
        minutes: Ok(Some(item.limit().default)),
        save: Rc::new(|_, _| Task::ready(Ok(()))),
    }
}
