//! Why a message cannot go, which the state knows, as the composer says it.

use super::*;
use crate::state::{CannotSend, NoSideChat};

/// Why a message cannot go, in the user's language.
pub(crate) fn reason(why: CannotSend, cx: &App) -> String {
    let conversation = t(cx);
    let app = crate::l10n::t(cx);
    match why {
        CannotSend::NotConnected => app.not_connected,
        CannotSend::SideChatNotQueued => conversation.side_chat_not_queued,
        CannotSend::EditTakesNoFiles => tern_composer_view::text::t(cx).edit_takes_no_files,
        CannotSend::SideChatBlocked(why) => conversation.side_chat_blocked(why),
        CannotSend::SideChatNotStarted(NoSideChat::NotConnected) => {
            conversation.side_chat_not_started
        }
        CannotSend::SideChatNotStarted(NoSideChat::AnotherStarts) => {
            conversation.side_chat_already_starting
        }
        CannotSend::SubagentTakesNoFiles => conversation.subagent_without_attachments,
        CannotSend::NoModel => app.no_model_to_start_with,
        CannotSend::ModeNotAllowed => {
            crate::settings_page::new_thread_defaults::text(cx).unsupported_launch_permissions
        }
        CannotSend::NoBaseBranch => tern_git_view::text::t(cx).no_base_branch,
    }
    .to_owned()
}
