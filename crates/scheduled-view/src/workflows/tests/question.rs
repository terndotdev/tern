//! What the open run asks of the user, under the pointer and the keyboard.

// Named, not globbed: a glob brings in the kit's `test` macro in place of the
// built-in one its expansion uses.
use gpui_kit::component::WindowExt as _;
use gpui_kit::{Modifiers, TestAppContext, point, px};
use jiff::Timestamp;
use tern_backend::{ConnectionStatus, WorkflowEvent};
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::workflow::{
    WorkflowDecision, WorkflowDecisionOutcome, WorkflowErrorReason, WorkflowRequestError,
};
use tern_scheduled::testing;
use tern_scheduled::workflows::state::Workflows;
use tern_scheduled::workflows::state::decisions::Stage;
use tern_scheduled::workflows::{Command, Done, Failure};

use super::{Shown, on_server};

const CARD: &str = "workflow-question-question-1";
const FIRST: &str = "workflow-choice-question-1-first";
const SECOND: &str = "workflow-choice-question-1-second";
/// The choice that needs a reason.
const NONE: &str = "workflow-choice-question-1-none";
const REASON: &str = "workflow-reason-question-1";

/// The page with `run` open, too narrow for the list beside it.
fn on_run<'a>(run: &str, cx: &'a mut TestAppContext) -> Shown<'a> {
    let now = Timestamp::now();
    let mut workflows = testing::workflows(now);
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId(run.into())), now);
    on(workflows, cx)
}

fn on(workflows: Workflows, cx: &mut TestAppContext) -> Shown<'_> {
    let mut shown = Shown::new(700., Some(workflows), cx);
    shown.resize(700., 900.);
    shown
}

impl Shown<'_> {
    pub(super) fn write(&mut self, text: &str) {
        self.cx.simulate_input(text);
        self.draw();
    }

    /// The choices that were sent, each with its reason.
    fn answers(&mut self) -> Vec<(String, Option<String>)> {
        let sent = self.sent().into_iter();
        sent.map(|command| match command {
            Command::Answer(answer) => (answer.choice, answer.reason),
            other => panic!("not an answer: {other:?}"),
        })
        .collect()
    }

    fn reason(&mut self) -> Option<String> {
        self.page
            .read_with(self.cx, |page, cx| page.decisions.read(cx).written(cx))
    }
}

fn elsewhere(choice: &str) -> WorkflowDecision {
    WorkflowDecision {
        outcome: WorkflowDecisionOutcome::Answered,
        choice: Some(choice.into()),
        reason: None,
        by: Some("Another Mac".into()),
        automatic: false,
        at: Timestamp::now().to_string(),
    }
}

fn first_was(decision: WorkflowDecision) -> Failure {
    Failure::Refused(WorkflowRequestError {
        reason: WorkflowErrorReason::Decided,
        message: "The question was already answered.".into(),
        decision: Some(Box::new(decision)),
    })
}

#[gpui_kit::test]
fn the_keyboard_reads_the_results_and_answers(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    // The three tabs, then what the three steps said, then the choices.
    shown.tab_to("workflow-parts");
    shown.press("tab tab tab enter tab tab enter");
    assert_eq!(shown.asked(), ["thread-first-answer", "thread-compare"]);
    shown.press("tab tab enter");
    assert_eq!(shown.answers(), [("second".into(), None)]);
}

#[gpui_kit::test]
fn an_answer_goes_once_and_the_card_says_what_was_decided(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    shown.click(FIRST);
    shown.click(FIRST);
    shown.click(SECOND);
    assert_eq!(shown.answers(), [("first".into(), None)]);
    assert!(shown.shows(FIRST), "it waits for the server");

    shown.answered(Ok(Done::Decided(elsewhere("first"))));
    assert!(shown.shows(CARD) && !shown.shows(FIRST));
}

#[gpui_kit::test]
fn a_choice_that_needs_a_reason_asks_for_it_first(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    assert!(!shown.shows(REASON));
    shown.click(NONE);
    assert!(shown.answers().is_empty() && shown.shows(REASON));

    // Enter sends nothing until there is a reason. The field has the focus.
    shown.press("enter");
    assert!(shown.answers().is_empty());
    shown.write("Neither measures it");
    shown.press("enter");
    let reason = Some("Neither measures it".into());
    assert_eq!(shown.answers(), [("none".into(), reason)]);
}

#[gpui_kit::test]
fn a_reason_is_for_the_server_it_was_written_on_though_another_asks_the_same(
    cx: &mut TestAppContext,
) {
    let now = Timestamp::now();
    let [home, other] = ["home", "there"].map(|environment| {
        let mut workflows = on_server(environment, testing::workflows(now));
        testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-1".into())), now);
        workflows
    });
    let mut shown = on(home, cx);
    shown.away = Some(other);
    shown.click(NONE);
    shown.write("Of this one");
    shown.switch_server();
    assert!(!shown.shows(REASON), "nothing is written there yet");
    shown.click(NONE);
    assert_eq!(shown.reason().as_deref(), Some(""));
    // The field has the focus, and what it sends goes to the server on screen.
    shown.write("Of the other");
    shown.press("enter");
    let reason = Some("Of the other".into());
    assert_eq!(shown.answers(), [("none".into(), reason)]);

    shown.switch_server();
    assert_eq!(shown.reason().as_deref(), Some("Of this one"));
    shown.click(REASON);
    shown.press("end");
    shown.write(" still");
    assert_eq!(shown.reason().as_deref(), Some("Of this one still"));
    shown.press("enter");
    let reason = Some("Of this one still".into());
    assert_eq!(shown.answers()[1..], [("none".into(), reason)]);
}

#[gpui_kit::test]
fn a_choice_that_needs_no_reason_goes_at_once_without_one(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    shown.click(NONE);
    shown.write("Neither measures it");
    shown.click(FIRST);
    assert_eq!(shown.answers(), [("first".into(), None)]);
    assert!(!shown.shows(REASON), "it is not what was sent");

    // It is back with the choice it was written for.
    shown.answered(Err(Failure::Offline));
    assert!(shown.shows(REASON));
    assert_eq!(shown.reason().as_deref(), Some("Neither measures it"));
    // The keys stayed with the card when its field went.
    shown.press("2");
    assert_eq!(shown.answers()[1..], [("second".into(), None)]);
}

#[gpui_kit::test]
fn what_was_written_stays_while_the_steps_load_and_the_server_is_away(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let mut shown = on(testing::workflows(now), cx);
    assert!(!shown.shows(CARD), "no run is open");
    let run = WorkflowRunId("run-1".into());
    let refused = tern_core::RpcError::Failed(serde_json::json!({"message": "Busy."}));
    shown.change(|workflows| {
        testing::open_workflow_run(workflows, Some(run.clone()), now);
        workflows.receive(WorkflowEvent::RunFailed(run.clone(), refused));
    });
    shown.click(NONE);
    shown.write("Neither meas");
    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Disconnected("The network went.".into()));
    });
    shown.write("ures");
    shown.click(FIRST);
    assert!(
        shown.answers().is_empty(),
        "nothing is sent while it is away"
    );

    shown.change(|workflows| {
        workflows.status(&ConnectionStatus::Connected);
        workflows.receive(WorkflowEvent::Runs(Box::new(testing::workflow_runs(now))));
        testing::open_workflow_run(workflows, Some(run), now);
    });
    assert_eq!(shown.reason().as_deref(), Some("Neither measures"));
    shown.write(" it");
    shown.press("enter");
    let reason = Some("Neither measures it".into());
    assert_eq!(shown.answers(), [("none".into(), reason)]);
}

#[gpui_kit::test]
fn an_answer_that_failed_can_be_sent_again(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    shown.click(NONE);
    shown.write("Neither");
    shown.press("enter");
    shown.answered(Err(Failure::Offline));
    assert_eq!(shown.reason().as_deref(), Some("Neither"));
    shown.click(NONE);
    assert_eq!(shown.answers().len(), 2);
}

#[gpui_kit::test]
fn an_answer_that_was_not_the_first_shows_the_one_that_was(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    shown.click(FIRST);
    shown.answered(Err(first_was(elsewhere("second"))));
    assert!(shown.shows(CARD) && !shown.shows(FIRST));
    let decided = shown.fake.read_with(shown.cx, |fake, _| {
        let (_, stage) = fake.workflows.as_ref()?.asked()[0];
        match stage {
            Stage::Decided { decision, own } => Some((decision.choice.clone(), own)),
            other => panic!("not decided: {other:?}"),
        }
    });
    assert_eq!(decided, Some((Some("second".into()), false)));
}

#[gpui_kit::test]
fn a_result_opens_in_full(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let mut workflows = testing::workflows(now);
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-1".into())), now);
    let mut detail = testing::workflow_run(now);
    detail.revision += 1;
    detail.steps[0].said = Some("One line of many.\n\n".repeat(20));
    workflows.receive(WorkflowEvent::Run(Box::new(detail)));
    let mut shown = on(workflows, cx);
    let height = |shown: &mut Shown| shown.cx.debug_bounds(CARD).unwrap().size.height;
    let short = height(&mut shown);
    shown.tab_to("workflow-fold-question-1-first-answer");
    shown.press("enter");
    assert!(height(&mut shown) > short + px(200.));
    shown.press("enter");
    assert_eq!(height(&mut shown), short);
}

#[gpui_kit::test]
fn a_question_answered_elsewhere_takes_no_answer_here(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    shown.click(NONE);
    shown.write("Neither");
    shown.change(|workflows| {
        testing::decide_workflow_question(workflows, elsewhere("second"), Timestamp::now())
    });
    assert!(shown.shows(CARD) && !shown.shows(NONE) && !shown.shows(REASON));
    assert!(shown.answers().is_empty());
}

#[gpui_kit::test]
fn the_panel_opens_for_a_question_unless_the_user_put_it_away(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let runs = |revision, asks: bool| {
        let mut runs = testing::workflow_runs(now);
        runs.revision += revision;
        runs.questions.retain(|_| asks);
        WorkflowEvent::Runs(Box::new(runs))
    };
    let mut workflows = testing::workflows(now);
    workflows.receive(runs(1, false));
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-1".into())), now);
    let mut shown = on(workflows, cx);
    let open = |shown: &mut Shown, run: &str| {
        let run = Some(WorkflowRunId(run.into()));
        shown.change(|workflows| testing::open_workflow_run(workflows, run, now));
    };
    const PANEL: &str = "workflow-inspector";
    assert!(!shown.shows(PANEL));
    shown.change(|workflows| workflows.receive(runs(2, true)));
    assert!(shown.shows(CARD));

    // It stays away while the same run is open, and for one that asks nothing.
    shown.toggle_panel();
    shown.change(|workflows| workflows.receive(runs(3, false)));
    shown.change(|workflows| workflows.receive(runs(4, true)));
    assert!(!shown.shows(PANEL));
    open(&mut shown, "run-4");
    assert!(!shown.shows(PANEL));
    open(&mut shown, "run-1");
    assert!(shown.shows(CARD));
    // Open, it is so for the next one too.
    open(&mut shown, "run-4");
    assert!(shown.shows(PANEL));
}

#[gpui_kit::test]
fn a_paused_run_goes_on_once(cx: &mut TestAppContext) {
    let mut shown = on_run("run-3", cx);
    shown.click("workflow-resume");
    shown.click("workflow-resume");
    let sent = shown.sent();
    assert!(matches!(&sent[..], [Command::Resume(_)]), "{sent:?}");
}

#[gpui_kit::test]
fn a_run_ends_once_the_user_confirms_it(cx: &mut TestAppContext) {
    let mut shown = on_run("run-2", cx);
    // With the keyboard alone, past the way back and the pause.
    shown.press("tab tab tab enter");
    let asks = |shown: &mut Shown| shown.cx.update(|window, cx| window.has_active_dialog(cx));
    assert!(asks(&mut shown));
    shown.press("escape");
    assert!(!asks(&mut shown));
    assert!(shown.sent().is_empty());

    shown.click("workflow-cancel");
    shown.press("enter");
    let sent = shown.sent();
    assert!(matches!(&sent[..], [Command::Cancel(_)]), "{sent:?}");
}

#[gpui_kit::test]
fn a_run_is_not_ended_in_place_of_the_one_the_user_was_asked_about(cx: &mut TestAppContext) {
    let mut shown = on_run("run-2", cx);
    shown.click("workflow-cancel");
    shown.change(|workflows| {
        let run = Some(WorkflowRunId("run-1".into()));
        testing::open_workflow_run(workflows, run, Timestamp::now());
    });
    shown.press("enter");
    assert!(shown.sent().is_empty());
}

#[gpui_kit::test]
fn the_run_scrolls_to_what_has_the_focus_and_by_the_arrows(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    // Beside the list, and too low for the whole question.
    shown.resize(1000., 320.);
    let view = Shown::beside_flow;
    let at = |shown: &mut Shown, what| shown.cx.debug_bounds(what).unwrap();
    assert!(at(&mut shown, NONE).top() > view(&mut shown).bottom());

    // Tab goes past the list, then through all that the question has.
    let mut stops = 0;
    for _ in 0..40 {
        shown.press("tab");
        let page = shown.page.clone();
        let focused = shown
            .cx
            .update(|window, cx| page.read(cx).stops.focused(window, cx));
        match focused {
            Some((_, stop)) => {
                assert_eq!(stop.intersect(&view(&mut shown)), stop, "stop {stops}");
                stops += 1;
            }
            None if stops > 0 => break,
            None => {}
        }
    }
    // Three threads and four choices.
    assert_eq!(stops, 7);

    shown.press("shift-tab");
    let list = shown.open_run();
    let before = at(&mut shown, CARD).top();
    shown.press("up");
    assert!(at(&mut shown, CARD).top() > before);
    shown.press("end");
    assert!(at(&mut shown, CARD).top() < before);
    shown.press("home");
    assert!(view(&mut shown).contains(&at(&mut shown, CARD).origin));
    assert_eq!(shown.open_run(), list);
}

#[gpui_kit::test]
fn the_run_scrolls_to_the_buttons_of_code_in_a_question(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let mut runs = testing::workflow_runs(now);
    // The second block is taller than the page.
    let long = "a line\n".repeat(60);
    let text = format!("```text\na\n```\n\n```text\n{long}```");
    runs.questions[0].text = Some(text);
    runs.revision += 1;
    let mut workflows = testing::workflows(now);
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-1".into())), now);
    let mut shown = on(workflows, cx);
    shown.resize(700., 320.);
    let focused = |shown: &mut Shown| {
        let page = shown.page.clone();
        shown.cx.update(|window, cx| {
            let page = page.read(cx);
            let stop = page.stops.focused(window, cx);
            stop.map(|(_, at)| (at, page.inspector.scroll().bounds().contains(&at.origin)))
        })
    };
    let short = "workflow-question-text-question-1-code-0";
    let long = "workflow-question-text-question-1-code-15";
    let on = |shown: &mut Shown, block| shown.cx.debug_bounds(block).map(|at| (at, true));
    for _ in 0..40 {
        if focused(&mut shown) == on(&mut shown, short) {
            break;
        }
        shown.press("tab");
    }
    // Over the code are the button that wraps its lines and the one that copies it.
    for block in [short, short, long, long] {
        assert_eq!(focused(&mut shown), on(&mut shown, block), "{block}");
        shown.press("tab");
    }
}

#[gpui_kit::test]
fn what_goes_out_shows_as_it_is_written_until_the_user_asks_for_more(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let mut runs = testing::workflow_runs(now);
    // The user's own workflow.
    for run in &mut runs.runs {
        run.workflow = "publish".into();
    }
    // As the server asks it.
    let text = "From the branch fix into main.\n\n\
                The commits that are pushed:\n\n```text\nc1 Fix it\n```\n\n\
                The title and the description:\n\n```text\nFix it\n\n## Why\n```";
    runs.questions[0].text = Some(text.into());
    runs.revision += 1;
    let mut workflows = testing::workflows(now);
    workflows.receive(WorkflowEvent::Runs(Box::new(runs)));
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-1".into())), now);
    let mut shown = on(workflows, cx);
    // Two spaces more end the line before each block.
    const COMMITS: &str = "workflow-question-text-question-1-code-66";
    const DESCRIPTION: &str = "workflow-question-text-question-1-code-123";
    const PREVIEW: &str = "workflow-question-text-question-1-code-123-previewed";
    let on = |shown: &mut Shown, block| {
        let page = shown.page.clone();
        let focused = shown
            .cx
            .update(|window, cx| page.read(cx).stops.focused(window, cx));
        focused.map(|(_, at)| at) == shown.cx.debug_bounds(block)
    };
    assert!(shown.shows(COMMITS) && shown.shows(DESCRIPTION) && !shown.shows(PREVIEW));
    for _ in 0..40 {
        if on(&mut shown, COMMITS) {
            break;
        }
        shown.press("tab");
    }
    // The commits have a button that wraps their lines and one that copies them.
    shown.press("tab");
    assert!(on(&mut shown, COMMITS));
    shown.press("tab");
    assert!(on(&mut shown, DESCRIPTION));
    // Here the one between them shows the description as it reads, and back.
    shown.press("tab enter");
    assert!(shown.shows(PREVIEW) && on(&mut shown, DESCRIPTION));
    shown.press("enter");
    assert!(!shown.shows(PREVIEW) && on(&mut shown, DESCRIPTION));
    assert!(shown.answers().is_empty(), "the keys are the block's");
}

#[gpui_kit::test]
fn a_review_under_a_question_reads_as_markdown_too(cx: &mut TestAppContext) {
    let now = Timestamp::now();
    let mut workflows = testing::workflows(now);
    testing::open_workflow_run(&mut workflows, Some(WorkflowRunId("run-1".into())), now);
    testing::change_workflow_run(&mut workflows, |detail| {
        // The user's own workflow.
        detail.run.workflow = "publish".into();
        let review = "# A\n".repeat(10);
        let said = format!("Changes were requested. ann wrote:\n\n```text\n{review}```");
        detail.steps[0].said = Some(said);
    });
    let mut shown = on(workflows, cx);
    let height = |shown: &mut Shown| shown.cx.debug_bounds(CARD).unwrap().size.height;
    let folded = height(&mut shown);
    shown.tab_to("workflow-fold-question-1-first-answer");
    shown.press("enter");
    let written = height(&mut shown);
    assert!(written > folded);
    // Back over the button that copies the code.
    shown.press("shift-tab shift-tab enter");
    assert!(height(&mut shown) > written + px(50.));
    shown.press("enter");
    assert_eq!(height(&mut shown), written);
}

#[gpui_kit::test]
fn the_digits_pick_a_choice_while_the_card_has_the_focus(cx: &mut TestAppContext) {
    let mut shown = on_run("run-1", cx);
    // The page alone sends nothing: a decision cannot be taken back.
    shown.press("1");
    assert!(shown.answers().is_empty());

    // A click beside what the card holds.
    let corner = shown.cx.debug_bounds(CARD).unwrap().origin + point(px(4.), px(4.));
    shown.cx.simulate_click(corner, Modifiers::default());
    shown.draw();
    shown.press("0 5 cmd-1");
    assert!(shown.answers().is_empty());
    // The one that needs a reason goes to the field, where digits are text.
    shown.press("4");
    assert_eq!(shown.reason().as_deref(), Some(""));
    shown.write("2 of 3 fail");
    shown.press("1");
    assert!(shown.answers().is_empty());
    shown.press("shift-tab 2");
    assert_eq!(shown.answers(), [("second".into(), None)]);
}
