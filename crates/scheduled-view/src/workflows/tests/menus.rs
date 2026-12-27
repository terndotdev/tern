//! The right-click menus: what each has, and what its items act on.

use gpui_kit::MouseButton;
use gpui_kit::test::TestWindowExt as _;
use tern_protocol::workflow::WorkflowRunSubject;

use super::*;

/// Right-clicks what goes by `selector`, and draws the menu it opens.
pub(in crate::workflows) fn right_click(selector: &'static str, cx: &mut VisualTestContext) {
    let bounds = cx.debug_bounds(selector);
    let at = bounds.unwrap_or_else(|| panic!("no {selector}")).center();
    cx.simulate_mouse_down(at, MouseButton::Right, Modifiers::default());
    cx.simulate_mouse_up(at, MouseButton::Right, Modifiers::default());
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// The items of the menu that is open, or with `within` of the one that opened
/// from an item of it, with `-` for a line.
fn items_of(within: &'static str, cx: &mut VisualTestContext) -> Vec<String> {
    cx.update(|window, _| {
        if window.try_find(within).is_none() {
            return Vec::new();
        }
        let menu = window.within(within);
        let items = (0..20usize).map_while(|index| menu.try_find(index));
        let said = items.map(|item| item.label().map_or("-".into(), |label| label.to_string()));
        said.collect()
    })
}

pub(in crate::workflows) fn items(cx: &mut VisualTestContext) -> Vec<String> {
    items_of("popup-menu", cx)
}

/// Clicks the item `label` of the menu that is open.
pub(in crate::workflows) fn pick(label: &str, cx: &mut VisualTestContext) {
    let index = items(cx).iter().position(|item| item == label);
    let index = index.unwrap_or_else(|| panic!("no {label} in {:?}", items(cx)));
    cx.update(|window, cx| window.within("popup-menu").click(index, cx));
    cx.run_until_parked();
    cx.update(|window, cx| window.draw(cx).clear(cx));
}

/// What the menu under Copy has, and what the item `label` of it copies.
pub(in crate::workflows) fn copies(
    label: &str,
    cx: &mut VisualTestContext,
) -> (Vec<String>, String) {
    pick("Copy", cx);
    let offered = items_of("submenu", cx);
    let index = offered.iter().position(|item| item == label).unwrap();
    cx.update(|window, cx| window.within("submenu").click(index, cx));
    let copied = cx.update(|_, cx| cx.read_from_clipboard());
    (offered, copied.unwrap().text().unwrap())
}

impl Shown<'_> {
    /// The items of the menu of what goes by `selector`, which stays open.
    fn menu(&mut self, selector: &'static str) -> Vec<String> {
        right_click(selector, self.cx);
        items(self.cx)
    }

    fn pick(&mut self, label: &str) {
        pick(label, self.cx);
        self.draw();
    }

    /// Whether the item `label` of the menu that is open is disabled: a press on
    /// it does nothing, and the menu stays.
    fn refuses(&mut self, label: &str) -> bool {
        let sent = self.sent().len();
        self.pick(label);
        !items(self.cx).is_empty() && self.sent().len() == sent
    }
}

/// The page on a server that keeps definitions, with all of its runs listed.
fn on_runs(cx: &mut TestAppContext) -> Shown<'_> {
    let workflows = testing::workflow_library(Timestamp::now());
    let mut shown = Shown::new(1100., Some(workflows), cx);
    shown.resize(1100., 1600.);
    shown.click("workflow-filter-All");
    shown
}

fn open(shown: &mut Shown, run: &str) {
    let run = Some(WorkflowRunId(run.into()));
    shown.change(|workflows| testing::open_workflow_run(workflows, run, Timestamp::now()));
}

#[gpui_kit::test]
fn a_runs_menu_has_what_it_takes_as_it_stands(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    let goes_on = ["Open", "Pause", "-", "Copy", "-", "Cancel Run…"];
    // Its question is not answered from there.
    assert_eq!(shown.menu("workflow-run-run-1"), goes_on);
    assert_eq!(shown.menu("workflow-run-run-2"), goes_on);
    let paused = ["Open", "Resume", "-", "Copy", "-", "Cancel Run…"];
    assert_eq!(shown.menu("workflow-run-run-3"), paused);
    assert_eq!(shown.menu("workflow-run-run-4"), ["Open", "-", "Copy"]);
    assert_eq!(shown.open_run(), None, "the right button opens no run");

    // One that is on its way is not asked for again, nor without a connection.
    shown.menu("workflow-run-run-2");
    shown.pick("Pause");
    assert_eq!(shown.menu("workflow-run-run-2"), goes_on);
    assert!(shown.refuses("Pause"));
    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
    });
    assert_eq!(shown.menu("workflow-run-run-3"), paused);
    assert!(shown.refuses("Resume") && shown.refuses("Cancel Run…"));
    shown.pick("Open");
    assert_eq!(shown.open_run().as_deref(), Some("run-3"));
}

#[gpui_kit::test]
fn a_runs_menu_acts_on_its_own_run_whichever_is_open(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    open(&mut shown, "run-1");
    shown.menu("workflow-run-run-2");
    // Another comes on screen while the menu is there.
    open(&mut shown, "run-3");
    shown.pick("Pause");
    let run = |command: &Command| command.run().map(ToString::to_string);
    let sent = shown.sent();
    assert!(matches!(sent[..], [Command::Pause(_)]));
    assert_eq!(run(&sent[0]).as_deref(), Some("run-2"));

    // Ending it asks first, and is not taken for the one on screen either.
    shown.menu("workflow-run-run-2");
    shown.pick("Cancel Run…");
    assert_eq!(shown.sent().len(), 1);
    open(&mut shown, "run-1");
    shown.press("enter");
    let sent = shown.sent();
    assert!(matches!(sent[..], [_, Command::Cancel(_)]));
    assert_eq!(run(&sent[1]).as_deref(), Some("run-2"));
    assert_eq!(shown.open_run().as_deref(), Some("run-1"));
}

#[gpui_kit::test]
fn a_run_is_not_ended_on_a_server_that_came_on_screen_meanwhile(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    for ended in [0, 1] {
        shown.menu("workflow-run-run-2");
        shown.pick("Cancel Run…");
        if ended == 0 {
            shown.switch_server();
        }
        shown.press("enter");
        assert_eq!(shown.sent().len(), ended);
    }
}

#[gpui_kit::test]
fn a_menu_copies_what_a_run_is_about_where_that_has_an_address(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    shown.menu("workflow-run-run-2");
    let (offered, copied) = copies("Run ID", shown.cx);
    assert_eq!(offered, ["Title", "Run ID"]);
    assert_eq!(copied, "run-2");

    let issue = "https://github.com/terndotdev/tern/issues/1636";
    shown.change(|workflows| {
        let mut runs = testing::workflow_runs(Timestamp::now());
        runs.revision += 1;
        runs.runs[0].subject = Some(WorkflowRunSubject {
            kind: "issue".into(),
            key: "terndotdev/tern#1636".into(),
            title: "Menus".into(),
            url: Some(issue.into()),
        });
        workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    });
    shown.menu("workflow-run-run-2");
    let (offered, copied) = copies("Issue Link", shown.cx);
    assert_eq!(offered, ["Title", "Run ID", "Issue Link"]);
    assert_eq!(copied, issue);
}

#[gpui_kit::test]
fn a_step_has_the_menu_of_its_thread_in_the_flow(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    open(&mut shown, "run-1");
    // The question waits for a person, not in a thread.
    assert!(shown.menu("workflow-step-decide").is_empty());
    let menu = shown.menu("workflow-step-compare");
    assert_eq!(menu[..4], ["Open Thread", "Show in Run", "-", "Copy"]);
    assert_eq!(menu.len(), 5, "and the folder, by the name each system has");
    assert_eq!(shown.picked(), None);

    // It stays picked however often it is asked for.
    for _ in 0..2 {
        shown.menu("workflow-step-compare");
        shown.pick("Show in Run");
        assert_eq!(shown.picked().as_deref(), Some("compare"));
        assert!(shown.shows("workflow-picked-step"));
    }
    shown.menu("workflow-step-compare");
    shown.pick("Open Thread");
    assert_eq!(shown.asked(), ["thread-compare"]);

    shown.menu("workflow-step-compare");
    let (offered, copied) = copies("Folder Path", shown.cx);
    assert_eq!(offered, ["Thread Link", "Thread ID", "Folder Path"]);
    assert_eq!(copied, "/work/thread-compare");
}
