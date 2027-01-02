//! What a conversation has of the settings and of the other features.

use gpui_kit::{App, IntoElement as _};
use tern_conversation_view::Uses;
use tern_conversation_view::conversation::Look;
use tern_conversation_view::user_messages::ScheduleLabels;

use super::column_width;
use crate::{prefs, workspace};

pub(super) static USES: Uses = Uses {
    counts: |additions, deletions, cx| {
        tern_git_view::changes_panel::counts(additions, deletions, cx).into_any_element()
    },
    switch_account: |notice, run, cx| {
        let accounts = tern_providers_view::host::accounts_shown(cx);
        if !accounts.limited_runs.contains(run) {
            return None;
        }
        tern_providers_view::switch::switch_control(notice, true, cx)
    },
    mute_notices: |server, failure, cx| {
        prefs::set_mcp_notice_muted(server, failure, true, cx);
    },
    thread_title: workspace::thread_title,
    open_thread: workspace::open_thread,
    task_title: tern_scheduled_view::scheduled_tasks::task_title,
    open_scheduled_tasks: |window, cx| {
        window.dispatch_action(Box::new(crate::OpenScheduledTasks), cx);
    },
    schedule_labels: |cx| {
        let text = tern_scheduled_view::text::t(cx);
        ScheduleLabels {
            message: text.message_label,
            open_task: text.open_task,
        }
    },
    show_mentions: tern_composer::composer_menu::show_mentions,
    size_label: tern_composer::attachments::format_size,
    open_link: workspace::open_link,
    link_items: workspace::link_menu,
    act_on_link: workspace::act_on_link,
};

/// How the user chose that it looks.
pub(super) fn look(cx: &App) -> Look {
    let prefs = prefs::get(cx);
    Look {
        width: column_width(cx),
        text_size: prefs.text_size.pixels(),
        diagrams: prefs.chat_diagrams,
        rail: prefs.show_message_rail,
    }
}
