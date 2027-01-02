//! What a conversation has of the settings and of the other features.

use std::collections::HashMap;

use gpui_kit::{App, Entity, IntoElement as _};
use tern_conversation_view::Uses;
use tern_conversation_view::conversation::Look;
use tern_conversation_view::rows::Changes;
use tern_conversation_view::user_messages::ScheduleLabels;
use tern_git::changes::{self, TurnChanges};
use tern_protocol::ids::TurnItemId;
use tern_protocol::thread::ThreadProjection;
use tern_providers_view::content::Content;
use tern_scheduled_view::content::Content as Tasks;

use super::column_width;
use crate::{prefs, workspace};

/// `providers` has the accounts to switch to, and `tasks` the titles of those that sent a
/// message.
pub(super) fn uses(providers: Entity<Content>, tasks: Entity<Tasks>) -> Uses {
    Uses {
        changes: turn_changes,
        counts: |additions, deletions, cx| {
            tern_git_view::changes_panel::counts(additions, deletions, cx).into_any_element()
        },
        switch_account: Box::new(move |notice, run, cx| {
            let accounts = providers.read(cx).accounts();
            if !accounts.limited_runs.contains(run) {
                return None;
            }
            tern_providers_view::switch::switch_control(notice, true, &providers, cx)
        }),
        mute_notices: |server, failure, cx| {
            prefs::set_mcp_notice_muted(server, failure, true, cx);
        },
        thread_title: workspace::thread_title,
        open_thread: workspace::open_thread,
        task_title: Box::new(move |task, cx| tasks.read(cx).title(task)),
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
        queue: super::queue::words,
        size_label: tern_composer::attachments::format_size,
        open_link: workspace::open_link,
        link_items: workspace::link_menu,
        act_on_link: workspace::act_on_link,
    }
}

/// What each turn changed, for the card after its last row.
fn turn_changes(projection: &ThreadProjection) -> HashMap<&TurnItemId, Changes> {
    let turns = changes::turns(&projection.checkpoints);
    changes::after_items(&projection.visible_turn_items, &turns)
        .into_iter()
        .map(|(item, turn)| (item, changes_of(turn)))
        .collect()
}

fn changes_of(turn: TurnChanges) -> Changes {
    Changes {
        id: format!("changes-{}", turn.run_id).into(),
        turn_count: turn.turn_count,
        files: turn.files,
        additions: turn.additions,
        deletions: turn.deletions,
    }
}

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
