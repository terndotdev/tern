//! What a person makes of a run from its menu, and what the page says of one
//! that somebody deleted.

use gpui_kit::component::WindowExt as _;

use super::menus::{on_runs, open};
use super::*;

const RUN_1: &str = "workflow-run-run-1";
const RUN_3: &str = "workflow-run-run-3";
const RUN_4: &str = "workflow-run-run-4";

impl Shown<'_> {
    /// Has the server do the last command.
    fn takes_edit(&mut self) {
        let id = self
            .fake
            .read_with(self.cx, |fake, _| fake.sent.last().unwrap().0);
        self.change(|workflows| {
            testing::take_run_edit(workflows, id, Timestamp::now()).unwrap();
        });
    }

    fn asks(&mut self) -> bool {
        self.cx.update(|window, cx| window.has_active_dialog(cx))
    }

    fn top(&mut self, selector: &'static str) -> Pixels {
        self.cx.debug_bounds(selector).unwrap().top()
    }

    fn types(&mut self, title: &str) {
        self.cx.simulate_input(title);
        self.press("enter");
        assert!(!self.asks());
    }

    fn selected(&mut self) -> Option<String> {
        let (fake, page) = (self.fake.clone(), self.page.clone());
        self.cx.update(|window, cx| {
            let workflows = fake.read(cx).workflows.as_ref()?;
            let run = page.read(cx).selected_run(workflows, window)?;
            Some(run.to_string())
        })
    }
}

/// The title of the last rename that was sent.
fn title(shown: &mut Shown) -> Option<String> {
    match shown.sent().last() {
        Some(Command::Rename(input)) => Some(input.title.clone()),
        _ => None,
    }
}

#[gpui_kit::test]
fn a_pinned_run_is_over_the_others_of_its_group_until_it_is_unpinned(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    for (item, above) in [("Pin", true), ("Unpin", false)] {
        shown.menu(RUN_3);
        shown.pick(item);
        shown.takes_edit();
        assert_eq!(shown.top(RUN_3) < shown.top(RUN_1), above, "{item}");
    }
}

#[gpui_kit::test]
fn a_new_title_is_asked_for_with_the_old_one_selected(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    let ask = |shown: &mut Shown| {
        shown.menu(RUN_4);
        shown.pick("Rename…");
        assert!(shown.asks());
    };
    // Nothing is sent for the title it has.
    ask(&mut shown);
    shown.types("Which date library?");
    assert!(shown.sent().is_empty());
    ask(&mut shown);
    shown.types("Dates");
    assert_eq!(title(&mut shown).as_deref(), Some("Dates"));
    shown.takes_edit();

    // An empty one brings the first back.
    ask(&mut shown);
    shown.press("backspace enter");
    assert_eq!(title(&mut shown).as_deref(), Some(""));
    shown.takes_edit();
    let run = WorkflowRunId("run-4".into());
    shown.change(|workflows| {
        let run = workflows.run(&run).unwrap();
        assert_eq!(run.title, "Which date library?");
    });

    // The run of that id on another server is another one.
    let sent = shown.sent().len();
    ask(&mut shown);
    shown.switch_server();
    shown.types("Elsewhere");
    assert_eq!(shown.sent().len(), sent);
}

#[gpui_kit::test]
fn a_run_is_deleted_with_the_threads_of_its_steps_only_when_they_are_picked(
    cx: &mut TestAppContext,
) {
    let mut shown = on_runs(cx);
    // A subagent of a step's agent has no row, and its thread goes with the step's.
    shown.fake.update(shown.cx, |fake, _| {
        let threads = &mut fake.shell.threads;
        let mut steps = threads.iter();
        let step = steps.find(|thread| thread.id.as_str() == "run-4-first-answer");
        let subagent = testing::subagent_thread("run-4-subagent", step.unwrap());
        threads.push(subagent);
    });
    let ask = |shown: &mut Shown| {
        shown.menu(RUN_4);
        shown.pick("Delete…");
        assert!(shown.asks());
    };
    ask(&mut shown);
    shown.press("escape");
    assert!(shown.sent().is_empty());
    ask(&mut shown);
    shown.press("enter");
    let dropped = |shown: &mut Shown| {
        let dropped = shown
            .fake
            .read_with(shown.cx, |fake, _| fake.dropped.clone());
        dropped.into_iter().map(|id| id.0).collect::<Vec<_>>()
    };
    assert!(matches!(&shown.sent()[..], [Command::Delete(_)]));
    assert!(dropped(&mut shown).is_empty());
    shown.answered(Err(Failure::Offline));

    ask(&mut shown);
    shown.click("workflow-delete-threads");
    shown.press("enter");
    let threads = [
        "run-4-first-answer",
        "run-4-subagent",
        "run-4-second-answer",
    ];
    assert_eq!(dropped(&mut shown), threads);
    shown.takes_edit();
    assert!(!shown.shows(RUN_4));

    // The run of an id on another server is another one.
    let sent = shown.sent().len();
    shown.menu("workflow-run-run-5");
    shown.pick("Delete…");
    shown.switch_server();
    shown.press("enter");
    assert_eq!(shown.sent().len(), sent);
}

#[gpui_kit::test]
fn a_run_that_somebody_deleted_is_said_to_be_gone(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    open(&mut shown, "run-1");
    assert!(shown.shows("workflow-step-decide"));
    shown.change(|workflows| {
        let refusal = serde_json::json!({"message": "No run.", "reason": "not_found"});
        let error = tern_core::RpcError::Failed(refusal);
        workflows.receive(WorkflowEvent::RunFailed(
            WorkflowRunId("run-1".into()),
            error,
        ));
    });
    assert!(!shown.shows("workflow-step-decide"));
    assert!(shown.shows("workflow-run-gone"));
    assert!(!shown.shows("workflow-run-retry"), "it does not come back");
}

#[gpui_kit::test]
fn the_rename_key_is_for_the_open_run_and_not_for_what_is_in_it(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    assert_eq!(shown.selected(), None);
    shown.click(RUN_1);
    assert_eq!(shown.selected().as_deref(), Some("run-1"));
    // Return opens the row that the arrows came to, past the threads of the
    // first run's steps.
    shown.press("left down");
    assert_eq!(shown.selected(), None);
    shown.press("enter");
    assert_eq!(shown.selected().as_deref(), Some("run-3"));
    shown.click("workflow-step-first-answer");
    assert_eq!(shown.selected(), None);
}
