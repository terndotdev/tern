//! What a person makes of a run itself: the mark of a pinned one, the dialog
//! that renames one, and the question before one is deleted. The run's menu
//! ([`super::menus`]) and the rename key lead here.

use std::cell::Cell;
use std::rc::Rc;

use gpui_kit::component::button::ButtonVariant;
use gpui_kit::component::checkbox::Checkbox;
use gpui_kit::component::*;
use gpui_kit::prelude::FluentBuilder as _;
use gpui_kit::*;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_scheduled::workflows::Command;
use tern_scheduled::workflows::sidebar::threads_of;
use tern_scheduled::workflows::state::Workflows;
use tern_ui::rename_dialog::{self, Words};

use super::question::is_sent;
use super::{Host, names, on_this_server};
use text::t;

pub(super) mod text;

/// What a person can make of a run now. `None` for what the run or its server
/// does not take.
pub(super) struct Edits {
    /// Whether it is pinned, and whether that can change now.
    pub pin: Option<(bool, bool)>,
    pub rename: Option<bool>,
    pub delete: Option<bool>,
}

/// The [`Edits`] of `run`.
pub(super) fn edits(workflows: &Workflows, run: &WorkflowRunId) -> Edits {
    let ready = |same: fn(&Command) -> bool| {
        workflows.can_decide()
            && !is_sent(workflows, run, |sent| {
                same(sent) || matches!(sent, Command::Delete(_))
            })
    };
    let held = workflows.run(run).filter(|_| workflows.edits_runs());
    Edits {
        pin: held.map(|run| {
            let ready = ready(|sent| matches!(sent, Command::Pin(_)));
            (run.pinned_at.is_some(), ready)
        }),
        rename: held.map(|_| ready(|sent| matches!(sent, Command::Rename(_)))),
        delete: workflows.delete(run).map(|_| ready(|_| false)),
    }
}

/// The mark of a pinned run, as a pinned thread's.
pub(super) fn pin(cx: &App) -> Icon {
    Icon::empty()
        .path("icons/pin.svg")
        .size_3()
        .flex_none()
        .text_color(cx.theme().muted_foreground)
}

/// Asks for a new title of `run`, unless it cannot be renamed now. An empty one
/// brings back what the run was started with, which the empty field says.
pub fn rename(app: Rc<dyn Host>, run: WorkflowRunId, window: &mut Window, cx: &mut App) {
    let titles = app.workflows(cx).and_then(|workflows| {
        edits(workflows, &run).rename.filter(|ready| *ready)?;
        let run = workflows.run(&run)?;
        let names = names(&run.workflow, cx);
        let titles = [names.title(run), names.started_title(run)];
        Some(titles.map(|title| SharedString::from(title.to_owned())))
    });
    let Some([title, started]) = titles else {
        return;
    };
    let text = t(cx);
    let words = Words {
        heading: text.rename_title,
        save: text.save,
        cancel: text.cancel,
        placeholder: started,
    };
    let asked = super::environment_of(&*app, cx);
    let current = title.clone();
    rename_dialog::open(words, title, window, cx, move |title, cx| {
        // Another server's can have come on screen meanwhile. The title of one of
        // tern's own workflows is in the user's language, which is no new title.
        if super::environment_of(&*app, cx) == asked && title.trim() != current.as_ref() {
            app.rename(&run, title, cx);
        }
    });
}

/// Asks before `run` is deleted, and whether the threads of its steps go too.
pub(super) fn confirm_delete(
    app: Rc<dyn Host>,
    run: WorkflowRunId,
    window: &mut Window,
    cx: &mut App,
) {
    let found = app.workflows(cx).and_then(|workflows| {
        let shell = app.shell(cx)?;
        let threads = threads_of(workflows, &run, &shell.threads);
        let threads = threads.iter().map(|row| row.thread.id.clone());
        let held = workflows.run(&run)?;
        let title = names(&held.workflow, cx).title(held).to_owned();
        Some((title, threads.collect::<Vec<ThreadId>>()))
    });
    let Some((title, threads)) = found else {
        return;
    };
    let count = threads.len();
    let with_threads = Rc::new(Cell::new(false));
    let delete = {
        let with_threads = with_threads.clone();
        let delete = move |app: &dyn Host, cx: &mut App| {
            let threads = threads.iter().filter(|_| with_threads.get());
            app.delete(&run, threads.cloned().collect(), cx);
        };
        on_this_server(app, delete, cx)
    };
    window.open_alert_dialog(cx, move |alert, _, cx| {
        let text = t(cx);
        let delete = delete.clone();
        let threads = (count > 0).then(|| {
            let toggle = with_threads.clone();
            let checkbox = Checkbox::new("workflow-delete-threads")
                .debug_selector(|| "workflow-delete-threads".into())
                .label((text.delete_threads)(count))
                .checked(with_threads.get())
                .on_click(move |checked, window, _| {
                    toggle.set(*checked);
                    window.refresh();
                });
            let hint = div()
                // Under the label, past the box and its gap.
                .pl_6()
                .text_sm()
                .text_color(cx.theme().muted_foreground)
                .child(text.kept_threads);
            v_flex().gap_0p5().child(checkbox).child(hint)
        });
        tern_ui::surfaces::alert(alert, cx)
            .title((text.delete_title)(&title))
            .description(text.delete_about)
            .when_some(threads, ParentElement::child)
            .ok_text(text.delete_ok)
            .cancel_text(text.cancel)
            .ok_variant(ButtonVariant::Danger)
            .show_cancel(true)
            .on_ok(move |_, _, cx| {
                delete(cx);
                true
            })
    });
}
