//! The list and the bar over a step's thread under the pointer, on fake runs.

use gpui_kit::component::{Root, v_flex};
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_core::RpcError;
use tern_protocol::ids::{ThreadId, WorkflowRunId};
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_scheduled::testing;
use tern_scheduled::workflows::sidebar::Folds;
use tern_scheduled::workflows::state::Workflows;

use super::{Host, Shown, runs};
use crate::step_bar::step_bar;
use crate::thread_panel::WorkflowsHost;

/// The app: the list, and the bar while a step's thread is on screen.
struct Fake {
    workflows: Workflows,
    threads: Vec<ThreadShell>,
    folds: Folds,
    thread: Option<ThreadId>,
    /// What was asked of the app beside what it keeps here.
    asked: Vec<String>,
}

impl WorkflowsHost for Fake {
    fn show_workflow_step(&mut self, step: WorkflowOrigin, _: &mut Window, _: &mut Context<Self>) {
        self.asked.push(format!("{} at {}", step.run_id, step.step));
    }

    fn show_step_thread(&mut self, thread: ThreadId, _: &mut Window, cx: &mut Context<Self>) {
        self.thread = Some(thread);
        cx.notify();
    }
}

impl Host for Fake {
    fn show_run(&mut self, run: WorkflowRunId, _: &mut Window, _: &mut Context<Self>) {
        self.asked.push(run.to_string());
    }

    fn unfold_run(&mut self, run: WorkflowRunId, open: bool, cx: &mut Context<Self>) {
        self.folds.set(run, open);
        cx.notify();
    }

    fn show_workflows(&mut self, _: &mut Window, _: &mut Context<Self>) {
        self.asked.push("page".into());
    }

    fn reload_runs(&mut self, _: &mut Context<Self>) {
        self.asked.push("reload".into());
    }
}

impl Render for Fake {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let shown = Shown {
            workflows: &self.workflows,
            threads: &self.threads,
            folds: &self.folds,
            open_run: None,
            open_thread: self.thread.as_ref(),
            server: None,
        };
        let list = runs(&shown, cx);
        let mut threads = self.threads.iter();
        let thread = threads.find(|thread| Some(&thread.id) == self.thread.as_ref());
        let bar = thread.map(|thread| {
            let origin = thread.workflow_run.as_ref().unwrap();
            step_bar(&self.workflows, origin, &thread.id, &self.threads, cx)
        });
        v_flex()
            .size_full()
            .children(bar)
            .child(div().w(px(260.)).flex_1().min_h_0().child(list))
    }
}

fn open(workflows: Workflows, cx: &mut TestAppContext) -> (Entity<Fake>, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let mut made = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let fake = cx.new(|_| Fake {
            workflows,
            threads: testing::step_threads(Timestamp::now()),
            folds: Folds::default(),
            thread: None,
            asked: Vec::new(),
        });
        made = Some(fake.clone());
        Root::new(fake, window, cx)
    });
    cx.simulate_resize(size(px(800.), px(900.)));
    (made.unwrap(), cx)
}

fn press(selector: &'static str, cx: &mut VisualTestContext) {
    cx.update(|window, cx| window.draw(cx).clear(cx));
    let bounds = cx.debug_bounds(selector);
    let at = bounds.unwrap_or_else(|| panic!("{selector} is not on screen"));
    cx.simulate_click(at.center(), Modifiers::default());
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

fn take_asked(fake: &Entity<Fake>, cx: &mut VisualTestContext) -> Vec<String> {
    fake.update(cx, |fake, _| std::mem::take(&mut fake.asked))
}

#[gpui_kit::test]
fn a_run_opens_and_its_threads_fold_without_opening_it(cx: &mut TestAppContext) {
    let (fake, cx) = open(testing::workflows(Timestamp::now()), cx);
    press("sidebar-run-run-2", cx);
    assert_eq!(take_asked(&fake, cx), ["run-2"]);
    press("sidebar-workflows-page", cx);
    assert_eq!(take_asked(&fake, cx), ["page"]);

    // What goes on shows its threads, and what ended does not.
    assert!(cx.debug_bounds("sidebar-step-run-2-first-answer").is_some());
    assert!(cx.debug_bounds("sidebar-step-run-4-first-answer").is_none());
    press("sidebar-run-threads-run-2", cx);
    press("sidebar-run-threads-run-4", cx);
    assert!(cx.debug_bounds("sidebar-step-run-2-first-answer").is_none());
    assert!(cx.debug_bounds("sidebar-step-run-4-first-answer").is_some());
    assert!(take_asked(&fake, cx).is_empty());
}

#[gpui_kit::test]
fn the_bar_over_a_steps_thread_leads_to_its_run_and_other_steps(cx: &mut TestAppContext) {
    let (fake, cx) = open(testing::workflows(Timestamp::now()), cx);
    cx.update(|window, cx| window.draw(cx).clear(cx));
    assert!(cx.debug_bounds("step-bar").is_none());
    press("sidebar-step-run-2-first-answer", cx);
    assert!(take_asked(&fake, cx).is_empty());

    press("step-bar-run", cx);
    assert_eq!(take_asked(&fake, cx), ["run-2 at first-answer"]);

    // The other step's is the second in the menu.
    press("step-bar-steps", cx);
    cx.simulate_keystrokes("down down enter");
    let thread = fake.read_with(cx, |fake, _| fake.thread.clone());
    assert_eq!(thread, Some(ThreadId("run-2-second-answer".into())));
}

#[gpui_kit::test]
fn runs_that_did_not_come_can_be_asked_for_again(cx: &mut TestAppContext) {
    let mut workflows = Workflows::default();
    workflows.status(&ConnectionStatus::Connected);
    workflows.receive(WorkflowEvent::RunsFailed(RpcError::Failed(
        serde_json::json!({"message": "The disk is full.", "reason": "failed"}),
    )));
    let (fake, cx) = open(workflows, cx);
    press("sidebar-runs-reload", cx);
    assert_eq!(take_asked(&fake, cx), ["reload"]);
}
