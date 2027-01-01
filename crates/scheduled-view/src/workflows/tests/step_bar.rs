//! The bar over a step's thread under the pointer, on fake runs.

use std::rc::Rc;

use gpui_kit::component::Root;
use gpui_kit::{
    AppContext as _, Context, Entity, IntoElement, Modifiers, ParentElement as _, Render,
    Styled as _, TestAppContext, VisualTestContext, Window, div, px, size,
};
use jiff::Timestamp;
use tern_backend::WorkflowEvent;
use tern_protocol::ids::ThreadId;
use tern_protocol::shell::{ThreadShell, WorkflowOrigin};
use tern_scheduled::testing;
use tern_scheduled::workflows::state::Workflows;

use super::menus::{items, pick, right_click};
use super::{Fake as Page, link, other_server, show};
use crate::step_bar::step_bar;
use crate::thread_panel::WorkflowsHost;
use crate::workflows::{Content, Link};

const FIRST: &str = "run-2-first-answer";
const SECOND: &str = "run-2-second-answer";

/// The app with a step's thread on screen.
struct Fake {
    /// What the menus read and ask, which has the same runs and threads.
    page: Entity<Page>,
    link: Rc<Link>,
    workflows: Workflows,
    threads: Vec<ThreadShell>,
    thread: ThreadId,
    /// What was asked of the app beside what it keeps here.
    asked: Vec<String>,
}

impl WorkflowsHost for Fake {
    fn show_workflow_step(&mut self, step: WorkflowOrigin, _: &mut Window, _: &mut Context<Self>) {
        self.asked.push(format!("{} at {}", step.run_id, step.step));
    }

    fn show_step_thread(&mut self, thread: ThreadId, _: &mut Window, cx: &mut Context<Self>) {
        self.thread = thread;
        cx.notify();
    }
}

impl Render for Fake {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let mut threads = self.threads.iter();
        let thread = threads.find(|thread| thread.id == self.thread).unwrap();
        let origin = thread.workflow_run.as_ref().unwrap();
        let threads = &self.threads;
        let bar = step_bar(&self.link, &self.workflows, origin, &thread.id, threads, cx);
        div().size_full().child(bar)
    }
}

fn open(cx: &mut TestAppContext) -> (Entity<Fake>, &mut VisualTestContext) {
    cx.update(gpui_kit::init);
    let mut made = None;
    let (_, cx) = cx.add_window_view(|window, cx| {
        tern_ui::theme::install(cx);
        let runs = testing::workflow_library(Timestamp::now());
        let page = cx.new(|_| Page::new(Some(runs)));
        let content = cx.new(|_| Content::default());
        let link = link(&page, &content, window.window_handle(), cx);
        show(&page, &content, cx);
        cx.observe(&page, move |_, page, cx| show(&page, &content, cx))
            .detach();
        let fake = cx.new(|_| Fake {
            page,
            link,
            workflows: known(),
            threads: testing::step_threads(Timestamp::now()),
            thread: ThreadId(FIRST.into()),
            asked: Vec::new(),
        });
        made = Some(fake.clone());
        Root::new(fake, window, cx)
    });
    cx.simulate_resize(size(px(800.), px(900.)));
    (made.unwrap(), cx)
}

/// The runs of the server that the menus ask, once it said which it is.
fn known() -> Workflows {
    let now = Timestamp::now();
    let mut workflows = testing::workflows(now);
    testing::keep_definitions(&mut workflows, true);
    let runs = Box::new(testing::workflow_runs(now));
    workflows.receive(WorkflowEvent::Runs(runs));
    workflows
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

fn shown(fake: &Entity<Fake>, cx: &mut VisualTestContext) -> String {
    fake.read_with(cx, |fake, _| fake.thread.to_string())
}

#[gpui_kit::test]
fn the_bar_over_a_steps_thread_leads_to_its_run_and_other_steps(cx: &mut TestAppContext) {
    let (fake, cx) = open(cx);
    press("step-bar-run", cx);
    assert_eq!(take_asked(&fake, cx), ["run-2 at first-answer"]);

    // The other step's is the second in the menu.
    press("step-bar-steps", cx);
    cx.simulate_keystrokes("down down enter");
    assert_eq!(shown(&fake, cx), SECOND);
}

#[gpui_kit::test]
fn the_menu_of_the_bar_turns_into_that_of_one_of_its_threads(cx: &mut TestAppContext) {
    let (fake, cx) = open(cx);
    press("step-bar-steps", cx);
    right_click("step-bar-thread-run-2-second-answer", cx);
    let menu = items(cx);
    let expected = ["Answer 2", "Open Thread", "Show in Run", "-", "Copy"];
    assert_eq!(menu[..5], expected);
    pick("Open Thread", cx);
    assert_eq!(shown(&fake, cx), SECOND);
    // It opens with the threads again.
    press("step-bar-steps", cx);
    let row = "step-bar-thread-run-2-second-answer";
    assert!(cx.debug_bounds(row).is_some());
}

#[gpui_kit::test]
fn the_menu_of_the_bar_does_nothing_once_another_server_is_on_screen(cx: &mut TestAppContext) {
    let (fake, cx) = open(cx);
    let page = fake.read_with(cx, |fake, _| fake.page.clone());
    let mut away = Some(other_server());
    // It stays the list of the threads, and opens none.
    press("step-bar-steps", cx);
    let threads = items(cx);
    page.update(cx, |page, cx| {
        std::mem::swap(&mut page.workflows, &mut away);
        cx.notify();
    });
    right_click("step-bar-thread-run-2-second-answer", cx);
    assert_eq!(items(cx), threads);
    cx.simulate_keystrokes("down down enter");
    assert!(items(cx).is_empty());
    assert!(take_asked(&fake, cx).is_empty());
    assert_eq!(shown(&fake, cx), FIRST);
}
