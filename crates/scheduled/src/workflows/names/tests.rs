use serde_json::Value;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::WorkflowOrigin;

use super::*;
use crate::testing;
use crate::workflows::launch::SECOND_OPINION;

/// What the server's own templates say to a person. `tern-server-scheduled`'s
/// tests keep it as they are.
const SAID: &str = include_str!("said.json");

const EN: Locale = Locale::English;
const KO: Locale = Locale::Korean;

fn is_korean(text: &str) -> bool {
    text.chars().any(|at| ('가'..='힣').contains(&at))
}

#[test]
fn all_that_the_servers_own_workflows_say_has_words_in_korean() {
    let said: Value = serde_json::from_str(SAID).unwrap();
    let texts = |of: &Value| -> Vec<String> {
        let texts = of.as_array().unwrap().iter();
        texts.map(|text| text.as_str().unwrap().into()).collect()
    };
    for (workflow, said) in said.as_object().unwrap() {
        let names = Names::of(workflow, KO);
        assert!(is_korean(names.workflow()), "{workflow}");
        for step in texts(&said["steps"]) {
            assert!(is_korean(&names.step(&step)), "{workflow}: {step}");
        }
        for title in texts(&said["questions"]) {
            assert!(is_korean(&names.question(&title)), "{workflow}: {title}");
        }
        for ending in texts(&said["endings"]) {
            assert!(is_korean(&names.detail(&ending)), "{workflow}: {ending}");
        }
        for (value, says) in said["choices"].as_object().unwrap() {
            let says = says.as_str().unwrap();
            let choice = choice(value, Some(&says.replace("{model}", "gpt-5.4")));
            let means = names.means(&choice).unwrap();
            assert!(is_korean(names.choice(value)), "{workflow}: {value}");
            assert!(is_korean(&means), "{workflow}: {says}");
            assert_eq!(
                means.contains("gpt-5.4"),
                says.contains("{model}"),
                "{says}"
            );
        }
    }
}

#[test]
fn a_step_of_a_later_round_says_which() {
    let names = |locale| Names::of("implement-review", locale);
    assert_eq!(names(EN).step("review"), "Review");
    assert_eq!(names(EN).step("review-2"), "Review (round 2)");
    assert_eq!(names(KO).step("fix-3"), "3차 수정");
    // Not a round of a step that tern knows.
    assert_eq!(names(EN).step("deploy-2"), "deploy-2");
    assert_eq!(names(EN).step("review-b"), "review-b");
}

#[test]
fn what_tern_does_not_know_shows_as_the_server_sent_it() {
    let newer = choice("first", Some("The first answer, which took a minute."));
    let names = Names::of(SECOND_OPINION, KO);
    assert_eq!(names.choice("first"), "첫 번째 답변");
    assert_eq!(names.means(&newer).as_deref(), newer.description.as_deref());
    assert_eq!(names.question("Which one?"), "Which one?");
    assert_eq!(names.step("measure"), "measure");

    let other = Names::of("release-notes", KO);
    assert_eq!(other.workflow(), "release-notes");
    assert_eq!(other.step("compare"), "compare");
    assert_eq!(other.choice("first"), "first");
    // What only says its name again adds nothing to it.
    assert_eq!(other.means(&choice("ship", Some(" ship "))), None);
    assert_eq!(other.means(&choice("ship", None)), None);
}

#[test]
fn a_steps_thread_says_which_step_it_is_in_words() {
    let title = |title: &str, step: &str, locale| {
        let started = "2026-12-24T00:00:00Z";
        let mut thread = tern_core::testing::thread("t", testing::PROJECT, title, started);
        thread.workflow_run = Some(WorkflowOrigin {
            environment_id: "here".into(),
            run_id: WorkflowRunId("run-1".into()),
            workflow: SECOND_OPINION.into(),
            step: step.into(),
        });
        thread_title(&thread, locale).into_owned()
    };
    let asked = "Is the list slow: why?: second-answer";
    assert_eq!(
        title(asked, "second-answer", EN),
        "Second answer: Is the list slow: why?"
    );
    assert_eq!(
        title(asked, "second-answer", KO),
        "두 번째 답변: Is the list slow: why?"
    );
    // A run without a title goes by its workflow.
    assert_eq!(
        title("second-opinion: compare", "compare", KO),
        "답변 비교: 다른 의견 듣기"
    );
    // The user called it something else, or the step is a newer server's.
    assert_eq!(title("The better one", "compare", KO), "The better one");
    assert_eq!(
        title("Is it slow?: measure", "measure", KO),
        "Is it slow?: measure"
    );
}

#[test]
fn a_run_that_waits_says_why_with_the_name_of_its_step() {
    let names = Names::of(SECOND_OPINION, EN);
    let said = "Step second-answer failed: Overloaded. Resume the run to try it again, or cancel it. \
                Resume the run to try it again, or cancel it.";
    assert_eq!(
        names.detail(said),
        "Second answer failed: Overloaded. Resume the run to try it again, or cancel it. \
         Resume the run to try it again, or cancel it."
    );
    let names = Names::of(SECOND_OPINION, KO);
    assert_eq!(
        names.detail("Step compare failed: Busy. tern tries it again in 5 minutes."),
        "답변 비교 단계가 실패했어요. Busy. 5분 뒤에 자동으로 다시 시도해요."
    );
    let times = "Step compare failed 3 times in a row: Busy. Resume the run to try it again, \
                 or cancel it.";
    assert_eq!(
        names.detail(times),
        "답변 비교 단계가 3번 연속 실패했어요. Busy. 다시 진행하거나 실행을 끝내 주세요."
    );
    // The same of a workflow tern has no names for.
    let other = Names::of("release-notes", KO);
    assert_eq!(
        other.detail(
            "Step ship was interrupted: The server stopped. Check what it did, then resume \
                      the run to run it again, or cancel it."
        ),
        "ship 단계가 중단됐어요. The server stopped. 어디까지 했는지 확인한 뒤 다시 진행하거나 \
         실행을 끝내 주세요."
    );
    for unknown in ["Step compare failed", "It took too long.", ""] {
        assert_eq!(names.detail(unknown), unknown);
    }
}

fn choice(value: &str, description: Option<&str>) -> WorkflowChoice {
    WorkflowChoice {
        value: value.into(),
        description: description.map(str::to_owned),
        require_reason: false,
    }
}
