//! The right-click menus: what each has, and what its items act on.

use gpui_kit::MouseButton;
use gpui_kit::test::TestWindowExt as _;
use tern_protocol::workflow::WorkflowRunSubject;

use super::coordination::{self, beside_runs};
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
    /// Picks each of `items` of the menu of `row` once another server is on
    /// screen, which none of them does anything to.
    fn does_nothing_elsewhere(&mut self, row: &'static str, items: &[&str]) {
        for item in items {
            self.menu(row);
            self.switch_server();
            self.pick(item);
            assert!(menus::items(self.cx).is_empty(), "{item} was not picked");
            assert_eq!(self.sent(), [], "{item}");
            assert!(!self.is_open(), "{item}");
            assert_eq!(self.asked(), [""; 0], "{item}");
            assert_eq!((self.open_run(), self.picked()), (None, None), "{item}");
            assert!(
                self.fake
                    .read_with(self.cx, |fake, _| fake.muted.is_empty())
            );
            self.switch_server();
        }
    }

    /// The items of the menu of what goes by `selector`, which stays open.
    pub(super) fn menu(&mut self, selector: &'static str) -> Vec<String> {
        right_click(selector, self.cx);
        items(self.cx)
    }

    /// Opens the library, as the menu of the button that starts a workflow does.
    pub(super) fn manage(&mut self) {
        self.click("workflow-launch");
        self.pick("Manage");
    }

    pub(super) fn pick(&mut self, label: &str) {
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
pub(super) fn on_runs(cx: &mut TestAppContext) -> Shown<'_> {
    let workflows = testing::workflow_library(Timestamp::now());
    let mut shown = Shown::new(1100., Some(workflows), cx);
    shown.resize(1100., 1600.);
    shown.click(ENDED);
    shown
}

pub(super) fn open(shown: &mut Shown, run: &str) {
    let run = Some(WorkflowRunId(run.into()));
    shown.change(|workflows| testing::open_workflow_run(workflows, run, Timestamp::now()));
}

#[gpui_kit::test]
fn a_runs_menu_has_what_it_takes_as_it_stands(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    let going_on = |course: &'static str| {
        let kept = ["Pin", "Mute Notifications", "-", "Copy", "-"];
        let items = [
            &["Open", course][..],
            &kept,
            &["Rename", "-", "Cancel Run…"],
        ];
        items.concat()
    };
    let goes_on = going_on("Pause");
    // Its question is not answered from there.
    assert_eq!(shown.menu("workflow-run-run-1"), goes_on);
    assert_eq!(shown.menu("workflow-run-run-2"), goes_on);
    let paused = going_on("Resume");
    assert_eq!(shown.menu("workflow-run-run-3"), paused);
    let ended = ["Open", "Pin", "-", "Copy", "-", "Rename", "-", "Delete…"];
    assert_eq!(shown.menu("workflow-run-run-4"), ended);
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
    assert!(shown.refuses("Pin") && shown.refuses("Rename"));
    shown.pick("Open");
    assert_eq!(shown.open_run().as_deref(), Some("run-3"));
}

#[gpui_kit::test]
fn an_older_servers_run_has_no_item_for_what_the_server_cannot_do(cx: &mut TestAppContext) {
    let mut workflows = testing::workflows(Timestamp::now());
    testing::keep_definitions(&mut workflows, false);
    workflows.receive(WorkflowEvent::Runs(Box::new(testing::workflow_runs(
        Timestamp::now(),
    ))));
    let mut shown = Shown::new(1100., Some(workflows), cx);
    shown.click(ENDED);
    // Muting is the app's own. This one cannot pause a run either.
    let goes_on = ["Open", "Mute Notifications", "-", "Copy", "-"];
    let goes_on = [&goes_on[..], &["Cancel Run…"]].concat();
    assert_eq!(shown.menu("workflow-run-run-2"), goes_on);
    assert_eq!(shown.menu("workflow-run-run-4"), ["Open", "-", "Copy"]);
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
fn a_menu_that_is_still_open_does_nothing_on_the_next_server(cx: &mut TestAppContext) {
    let mut shown = on_runs(cx);
    let goes_on = [
        "Open",
        "Pause",
        "Pin",
        "Mute Notifications",
        "Rename",
        "Cancel Run…",
    ];
    shown.does_nothing_elsewhere("workflow-run-run-2", &goes_on);
    shown.does_nothing_elsewhere("workflow-run-run-3", &["Resume"]);
    shown.does_nothing_elsewhere("workflow-run-run-4", &["Delete…"]);
    // What it copies is of the run it was opened on.
    shown.menu("workflow-run-run-2");
    shown.switch_server();
    assert_eq!(copies("Run ID", shown.cx).1, "run-2");
    shown.switch_server();

    // Its own server can be back by the time an item is picked.
    shown.menu("workflow-run-run-2");
    shown.switch_server();
    shown.switch_server();
    shown.pick("Pause");
    assert!(matches!(shown.sent()[..], [Command::Pause(_)]));
}

#[gpui_kit::test]
fn the_menus_of_workflows_and_schedules_do_nothing_on_the_next_server(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.asked();
    let row = "workflow-entry-custom/release-notes";
    shown.does_nothing_elsewhere(row, &["Open", "Start…", "Delete…"]);
    shown.switch_server();
    assert_eq!(shown.open_entry(), None);
    shown.switch_server();

    shown.click(SCHEDULES);
    let row = "workflow-schedule-nightly";
    shown.does_nothing_elsewhere(row, &["Open", "Edit…", "Turn Off", "Delete…"]);
    assert!(!shown.shows("workflow-schedule-switch"));
    // Nor does the one that makes a schedule, whose button is there under the
    // pointer.
    let shelf = shown.cx.debug_bounds(SCHEDULES).unwrap().center();
    for opens in [false, true] {
        shown
            .cx
            .simulate_mouse_move(shelf, None, Modifiers::default());
        shown.draw();
        shown.click("workflow-new-schedule");
        let workflow = items(shown.cx).remove(0);
        if !opens {
            shown.switch_server();
        }
        shown.pick(&workflow);
        assert_eq!(shown.is_open(), opens);
        if !opens {
            shown.switch_server();
        }
    }
}

#[gpui_kit::test]
fn the_menus_of_threads_do_nothing_on_the_next_server(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let workflows = Some(testing::workflow_library(now));
    let mut shown = coordination::on(1100., workflows, testing::coordination(now), cx);
    let row = "workflow-graph-coordinator-1";
    shown.does_nothing_elsewhere(row, &["Open", "Open Thread"]);
    assert!(!shown.shows("workflow-graph-title"));

    // The other server has the same run open.
    open(&mut shown, "run-1");
    shown.switch_server();
    open(&mut shown, "run-1");
    shown.switch_server();
    for item in ["Open Thread", "Show in Run"] {
        shown.menu("workflow-step-compare");
        shown.switch_server();
        shown.pick(item);
        assert_eq!(shown.asked(), [""; 0]);
        assert_eq!(shown.picked(), None);
        shown.switch_server();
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

#[gpui_kit::test]
fn a_coordinators_menu_opens_it_and_its_thread(cx: &mut TestAppContext) {
    let mut shown = beside_runs(1100., cx);
    let row = "workflow-graph-coordinator-1";
    assert_eq!(shown.menu(row), ["Open", "Open Thread", "-", "Copy"]);
    let (offered, copied) = copies("Thread ID", shown.cx);
    assert_eq!(offered, ["Thread Link", "Thread ID"]);
    assert_eq!(copied, "coordinator-1");
    shown.menu(row);
    shown.pick("Open Thread");
    assert_eq!(shown.asked(), ["coordinator-1"]);
    assert!(!shown.shows("workflow-graph-title"));
    shown.menu(row);
    shown.pick("Open");
    assert!(shown.shows("workflow-graph-title"));
}

#[gpui_kit::test]
fn a_workflows_menu_starts_it_and_deletes_the_users_own(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    // One that nobody approved does not start, and tern's own are not deleted.
    let draft = shown.menu("workflow-entry-custom/fix-and-review");
    assert_eq!(draft, ["Open", "-", "Copy Name", "-", "Delete…"]);
    shown.pick("Copy Name");
    let copied = shown.cx.update(|_, cx| cx.read_from_clipboard());
    assert_eq!(copied.unwrap().text().unwrap(), "fix-and-review");
    let row = "workflow-entry-compare-implementations";
    let builtin = ["Open", "Start…", "-", "Copy Name"];
    assert_eq!(shown.menu(row), builtin);
    // That workflows are off is said over the list, which moves the row from
    // under its menu. The menu goes with it.
    shown.fake.update(shown.cx, |fake, cx| {
        fake.on = false;
        cx.notify();
    });
    shown.draw();
    assert!(items(shown.cx).is_empty());
    assert_eq!(shown.menu(row), builtin);
    assert!(shown.refuses("Start…"));

    shown.menu("workflow-entry-custom/release-notes");
    shown.pick("Delete…");
    assert!(shown.sent().is_empty());
    shown.press("enter");
    let sent = shown.sent();
    let name = sent.first().and_then(Command::definition);
    assert_eq!((sent.len(), name), (1, Some("release-notes")));
}

#[gpui_kit::test]
fn a_schedules_menu_turns_it_on_or_off_and_deletes_it(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(SCHEDULES);
    let on = ["Open", "Edit…", "Turn Off", "-", "Delete…"];
    assert_eq!(shown.menu("workflow-schedule-nightly"), on);
    // It is over the other schedules.
    shown.press("escape");
    let off = ["Open", "Edit…", "Turn On", "-", "Delete…"];
    assert_eq!(shown.menu("workflow-schedule-notes"), off);
    shown.pick("Turn On");
    let sent = shown.sent();
    assert!(matches!(&sent[..], [Command::SwitchTrigger(to)] if to.enabled));

    shown.menu("workflow-schedule-nightly");
    shown.pick("Delete…");
    assert_eq!(shown.sent().len(), 1);
    shown.press("enter");
    let sent = shown.sent();
    let deleted = sent.last().and_then(Command::trigger);
    assert_eq!(deleted.unwrap().as_str(), "nightly");
}

#[gpui_kit::test]
fn a_schedule_is_not_deleted_on_a_server_that_came_on_screen_meanwhile(cx: &mut TestAppContext) {
    let mut shown = Shown::library(1100., cx);
    shown.click(SCHEDULES);
    for deleted in [0, 1] {
        shown.menu("workflow-schedule-nightly");
        shown.pick("Delete…");
        if deleted == 0 {
            shown.switch_server();
        }
        shown.press("enter");
        assert_eq!(shown.sent().len(), deleted);
    }
}
