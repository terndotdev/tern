use serde_json::Value;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::WorkflowOrigin;

use super::*;
use crate::testing;

/// What the server's own templates say to a person. `tern-server-scheduled`'s
/// tests keep it as they are.
const SAID: &str = include_str!("said.json");

const EN: Locale = Locale::English;
const KO: Locale = Locale::Korean;

fn is_korean(text: &str) -> bool {
    text.chars().any(|at| ('가'..='힣').contains(&at))
}

/// Whether some of `text` is in English still, but for what fills a blank.
fn has_english(text: &str) -> bool {
    let text = text.replace("{branch}", "");
    let words = text.split(|at: char| !at.is_ascii_alphabetic());
    // The two implementations go by a letter each.
    words.into_iter().any(|word| word.len() > 1)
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
        assert!(names.about().is_some_and(is_korean), "{workflow}");
        for input in texts(&said["inputs"]) {
            assert!(is_korean(names.input(&input)), "{workflow}: {input}");
        }
        for step in texts(&said["steps"]) {
            assert!(is_korean(&names.step(&step)), "{workflow}: {step}");
        }
        for title in texts(&said["questions"]) {
            assert!(is_korean(&names.question(&title)), "{workflow}: {title}");
        }
        for line in texts(&said["lines"]) {
            let shown = names.text(&line);
            assert!(is_korean(&shown) && !has_english(&shown), "{line}: {shown}");
            assert_eq!(shown.contains("{branch}"), line.contains("{branch}"));
        }
        for ending in texts(&said["endings"]) {
            assert!(is_korean(&names.detail(&ending)), "{workflow}: {ending}");
        }
        for (value, says) in said["choices"].as_object().unwrap() {
            let says = says.as_str().unwrap();
            let choice = choice(value, Some(&says.replace("{model}", "gpt-5.4")));
            let means = names.means(&choice).unwrap();
            assert!(is_korean(&names.choice(value)), "{workflow}: {value}");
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
fn each_of_any_number_of_answers_goes_by_its_number() {
    let names = |locale| Names::of(SECOND_OPINION, locale);
    for (first, second) in [("first-answer", "second-answer"), ("answer-1", "answer-2")] {
        assert_eq!(names(EN).steps([first, second]), "Answer 1, Answer 2");
        assert_eq!(names(KO).steps([first, second]), "답변 1, 답변 2");
    }
    assert_eq!(names(KO).step("answer-12"), "답변 12");
    for (first, second) in [("first", "second"), ("answer-1", "answer-2")] {
        assert_eq!(names(EN).choice(first), "Answer 1");
        assert_eq!(names(KO).choice(second), "답변 2");
    }
    for other in ["answer", "answer-", "answer-b", "answer-2-3"] {
        assert_eq!(names(KO).step(other), other);
        assert_eq!(names(KO).choice(other), other);
    }
    // What another workflow means by it is not known.
    assert_eq!(Names::of("release-notes", KO).step("answer-1"), "answer-1");
}

#[test]
fn a_users_own_workflow_keeps_the_names_it_gives_its_steps() {
    for step in ["split", "review-2", "answer-1", "worker", "worker-1"] {
        assert_eq!(Names::of("custom/split", EN).step(step), step);
        assert_eq!(Names::of("custom/split", KO).step(step), step);
    }
}

#[test]
fn a_users_own_workflow_asks_in_terns_words_before_it_publishes() {
    let names = Names::of("custom/build-and-publish", KO);
    let opens = names.question("Open a pull request in acme/demo?");
    assert_eq!(opens, "acme/demo에 풀 리퀘스트를 열까요?");
    let updates = names.question("Update the pull request #7 in acme/demo?");
    assert_eq!(updates, "acme/demo의 #7 풀 리퀘스트를 업데이트할까요?");
    let leave = choice("leave-unpublished", Some("Nothing is published."));
    assert_eq!(names.choice(&leave.value), "게시 안 함");
    let means = names.means(&leave);
    assert_eq!(means.as_deref(), Some("아무것도 게시하지 않아요."));
    // What goes out is shown as it goes out.
    let text = "Changes: nothing changed, on the branch main.";
    assert_eq!(names.text(text), text);
}

#[test]
fn what_tern_does_not_know_shows_as_the_server_sent_it() {
    let newer = choice("first", Some("The first answer, which took a minute."));
    let names = Names::of(SECOND_OPINION, KO);
    assert_eq!(names.choice("first"), "답변 1");
    assert_eq!(names.means(&newer).as_deref(), newer.description.as_deref());
    assert_eq!(names.question("Which one?"), "Which one?");
    assert_eq!(names.step("measure"), "measure");

    let other = Names::of("release-notes", KO);
    assert_eq!(other.workflow(), "release-notes");
    assert_eq!(other.about(), None);
    assert_eq!(other.input("question"), "question");
    assert_eq!(other.step("compare"), "compare");
    assert_eq!(other.choice("first"), "first");
    // What only says its name again adds nothing to it.
    assert_eq!(other.means(&choice("ship", Some(" ship "))), None);
    assert_eq!(other.means(&choice("ship", None)), None);
}

#[test]
fn a_choice_names_its_model_as_the_model_picker_does() {
    let models = testing::models();
    let choice = |model: &str| choice("first", Some(&format!("The first answer, by {model}.")));
    let named = |model: &str, locale| {
        let names = Names::of(SECOND_OPINION, locale).with_models(&models);
        names.means(&choice(model)).unwrap().into_owned()
    };
    assert_eq!(named("gpt-5-mini", EN), "By GPT-5 mini.");
    assert_eq!(named("gpt-5-mini", KO), "GPT-5 mini의 답변이에요.");
    // The server no longer has it, so nothing says what it was called.
    assert_eq!(named("gpt-4", KO), "gpt-4의 답변이에요.");
}

#[test]
fn a_question_says_what_the_run_found_and_keeps_the_agents_words() {
    let review = "Changes: +120 −8 lines in 3 files, on the branch tern/list.\n\
                  Verification: passed, says the agent that made the changes.\n\
                  Review: the reviewer found something to fix.\n\n\
                  The review:\n\n1. **Lock** the list.\nReview: findings\n\n\
                  On the changes:\n\nVerification: passed";
    // Two spaces keep Markdown from joining the next line to it.
    assert_eq!(
        Names::of("implement-review", KO).text(review),
        "변경 사항: 파일 3개에서 +120 −8줄, 브랜치 tern/list  \n\
         검증: 구현한 에이전트가 통과했다고 해요.  \n\
         리뷰: 리뷰한 에이전트가 고칠 점이 있다고 해요.  \n\n\
         리뷰 내용:  \n\n1. **Lock** the list.\nReview: findings\n\n\
         구현한 에이전트의 설명:  \n\nVerification: passed"
    );
    let results = "A: +3 −1 lines in 1 file, on the branch tern/a. Verification passed, says its agent.\n\
                   B: nothing changed, on the branch tern/b. Verification failed, says its agent.";
    assert_eq!(
        Names::of("compare-implementations", KO).text(results),
        "구현 A: 파일 1개에서 +3 −1줄, 브랜치 tern/a. 에이전트가 검증을 통과했다고 해요.  \n\
         구현 B: 바뀐 것 없음, 브랜치 tern/b. 에이전트가 검증에 실패했다고 해요.  "
    );
    // In English the words are the server's, and the lines stay apart too.
    assert_eq!(
        Names::of("compare-implementations", EN).text(results),
        format!("{}  ", results.replace('\n', "  \n"))
    );
    // Here the user asked it.
    let own = "The review:\nis it right?";
    assert_eq!(Names::of(SECOND_OPINION, KO).text(own), own);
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
        "Answer 2: Is the list slow: why?"
    );
    assert_eq!(
        title(asked, "second-answer", KO),
        "답변 2: Is the list slow: why?"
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
        "Answer 2 failed: Overloaded. Resume the run to try it again, or cancel it. \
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
