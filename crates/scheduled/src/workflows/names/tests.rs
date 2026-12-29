use serde_json::Value;
use tern_protocol::ids::WorkflowRunId;
use tern_protocol::shell::WorkflowOrigin;

use super::*;
use crate::testing;

/// What the server's own templates say to a person. `tern-server-scheduled`'s
/// tests keep it as they are.
const SAID: &str = include_str!("said.json");

/// What the server asks before it publishes a pull request, which tests of
/// `tern-server-workflow-model` and `tern-server-scheduled` keep as it is.
const CONFIRM: &str = include_str!("confirm.json");

/// All that a wait for a pull request comes to, which a test of
/// `tern-server-workflow-model` keeps as it is.
const AWAITED: &str = include_str!("awaited.json");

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
            let shown = names.text(&line).text;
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
    let confirm: Value = serde_json::from_str(CONFIRM).unwrap();
    let asked: Vec<[String; 2]> = serde_json::from_value(confirm["asked"].clone()).unwrap();
    let shown = asked.iter().map(|[title, text]| {
        // Two spaces only end a line of Markdown.
        let text = names.text(text).text.replace("  \n", "\n");
        [names.question(title).into_owned(), text]
    });
    // What goes out shows as it goes out, also where it reads as the server's words.
    let opens = "acme/demo에 풀 리퀘스트를 열까요?";
    let new = "브랜치: tern/build → main\n\n변경 내용: 바뀐 것 없음\n\n\
               제목 (설명 없음):\n\n```text\nFix it\n```";
    let update = "브랜치: tern/build → main\n\n변경 내용: 바뀐 것 없음\n\n\
                  제목 (기존 설명 유지):\n\n```text\nFix it\n```";
    let words = [
        [
            opens,
            "브랜치: tern/build → main\n\n\
             변경 내용: 파일 1개에서 +1 −0줄\n\n\
             me/demo에 브랜치를 푸시해요.\n\n\
             푸시할 커밋:\n\n```text\nc1 Fix it\n```\n\n\
             아직 커밋하지 않은 변경 사항은 풀 리퀘스트 제목을 커밋 메시지로 먼저 커밋해요.\n\n\
             제목과 설명:\n\n````text\nFix it\n\nThe commits that are pushed:\n```sh\nrun\n```\n\
             Changes: nothing changed.\n````",
        ],
        [opens, new],
        ["acme/demo의 #7 풀 리퀘스트를 업데이트할까요?", update],
        ["acme/demo에 초안 풀 리퀘스트를 열까요?", new],
        ["acme/demo의 #7 초안 풀 리퀘스트를 업데이트할까요?", update],
    ];
    assert_eq!(shown.collect::<Vec<_>>(), words);
    for (value, name, means) in [
        (
            "publish-pull-request",
            "게시",
            "확인한 내용 그대로 브랜치를 푸시하고 풀 리퀘스트를 게시해요.",
        ),
        (
            "leave-unpublished",
            "게시 안 함",
            "아무것도 게시하지 않아요.",
        ),
    ] {
        let choice = choice(value, confirm["choices"][value].as_str());
        assert_eq!(names.choice(value), name);
        assert_eq!(names.means(&choice).as_deref(), Some(means));
    }
    let ending = names.detail(confirm["ending"].as_str().unwrap());
    assert_eq!(
        ending,
        "풀 리퀘스트 게시가 확인되지 않아 아무것도 게시하지 않았어요."
    );
    // Here the user or an agent says it.
    let text = "The title and the description:\n\nChanges: nothing changed.";
    assert_eq!(names.text(text).text, text);
}

#[test]
fn a_description_and_a_review_are_markdown_and_a_title_and_commits_are_not() {
    let confirm: Value = serde_json::from_str(CONFIRM).unwrap();
    let asked: Vec<[String; 2]> = serde_json::from_value(confirm["asked"].clone()).unwrap();
    let asked = asked.into_iter().map(|[_, text]| text);
    let awaited: Vec<String> = serde_json::from_str(AWAITED).unwrap();
    let texts: Vec<String> = asked.chain(awaited).collect();
    let description = "````text\nFix it\n\nThe commits that are pushed:";
    let review = "```text\nRename it.\n\nann wrote:\n```";
    for locale in [EN, KO] {
        let names = Names::of("custom/build-and-publish", locale);
        let mut found = Vec::new();
        for text in &texts {
            let shown = names.text(text);
            for start in shown.markdown {
                let code = &shown.text[start..];
                let known = [description, review].into_iter();
                found.extend(known.filter(|known| code.starts_with(known)));
            }
        }
        assert_eq!(found, [description, review, review], "{locale:?}");
    }
    // An agent's own words and code are not the server's to tell of.
    let names = Names::of("custom/build-and-publish", KO);
    let text = "As we agreed:\n\nann wrote:\n\n```text\nRename it.\n```";
    assert!(names.text(text).markdown.is_empty());
}

#[test]
fn a_users_own_workflow_says_in_terns_words_what_became_of_a_pull_request() {
    let names = Names::of("custom/build-and-publish", KO);
    let awaited: Vec<String> = serde_json::from_str(AWAITED).unwrap();
    let shown = awaited.iter().map(|text| {
        let text = text.replace("https://github.com/acme/demo/pull/7", "URL");
        names
            .text(&text)
            .text
            .replace("  \n", "\n")
            .trim_end()
            .to_owned()
    });
    let review = "```text\nRename it.\n\nann wrote:\n```";
    let words = [
        "모든 검사를 통과했어요: URL",
        "필수 검사를 모두 통과했어요: URL",
        "검사 1개가 실패했어요:\n- lint\n\n풀 리퀘스트: URL",
        "필수 검사 2개가 실패했어요:\n- lint\n- test\n\n풀 리퀘스트: URL",
        "풀 리퀘스트에 등록된 검사가 없어요: URL",
        "제한 시간 안에 검사가 끝나지 않았어요: URL\n- test",
        "제한 시간 안에 승인이나 변경 요청이 오지 않았어요: URL",
        "ann 님이 풀 리퀘스트를 승인했어요: URL",
        &format!(
            "변경 요청을 받았어요. bob 님의 리뷰:\n\n{review}\n\neve 님의 리뷰:\n\n{review}\n\n\
             dan 님이 남긴 코멘트는 없어요.\n\n풀 리퀘스트: URL"
        ),
        "변경 요청을 받았어요. dan 님이 남긴 코멘트는 없어요.\n\n풀 리퀘스트: URL",
        "풀 리퀘스트가 병합됐어요: URL",
        "풀 리퀘스트가 닫혔어요: URL",
    ];
    assert_eq!(shown.collect::<Vec<_>>(), words);
    // An agent says it.
    for text in [
        "As ann wrote:",
        "Two or three of the checks failed:",
        "The pull request: URL",
    ] {
        assert_eq!(names.text(text).text, text);
    }
}

#[test]
fn a_line_of_code_stays_as_it_is() {
    let shown = |text: &str| {
        let shown = Names::of("implement-review", KO).text(text);
        shown.text.replace("리뷰 내용:  ", "(words)")
    };
    // Each as Markdown reads it: what opens a fence, closes it or is in it.
    for (text, words) in [
        (
            "```\nThe review:\n```\nThe review:",
            "```\nThe review:\n```\n(words)",
        ),
        ("~~~ sh\n```\nThe review:", "~~~ sh\n```\nThe review:"),
        ("````\n```\nThe review:", "````\n```\nThe review:"),
        (
            "```\n``` x\n    ```\nThe review:",
            "```\n``` x\n    ```\nThe review:",
        ),
        ("   ```\n`````  \nThe review:", "   ```\n`````  \n(words)"),
        ("```a``` b\n``\nThe review:", "```a``` b\n``\n(words)"),
    ] {
        assert_eq!(shown(text), words);
    }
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
        Names::of("implement-review", KO).text(review).text,
        "변경 사항: 파일 3개에서 +120 −8줄, 브랜치 tern/list  \n\
         검증: 구현한 에이전트가 통과했다고 해요.  \n\
         리뷰: 리뷰한 에이전트가 고칠 점이 있다고 해요.  \n\n\
         리뷰 내용:  \n\n1. **Lock** the list.\nReview: findings\n\n\
         구현한 에이전트의 설명:  \n\nVerification: passed"
    );
    let results = "A: +3 −1 lines in 1 file, on the branch tern/a. Verification passed, says its agent.\n\
                   B: nothing changed, on the branch tern/b. Verification failed, says its agent.";
    assert_eq!(
        Names::of("compare-implementations", KO).text(results).text,
        "구현 A: 파일 1개에서 +3 −1줄, 브랜치 tern/a. 에이전트가 검증을 통과했다고 해요.  \n\
         구현 B: 바뀐 것 없음, 브랜치 tern/b. 에이전트가 검증에 실패했다고 해요.  "
    );
    // In English the words are the server's, and the lines stay apart too.
    assert_eq!(
        Names::of("compare-implementations", EN).text(results).text,
        format!("{}  ", results.replace('\n', "  \n"))
    );
    // Here the user asked it.
    let own = "The review:\nis it right?";
    assert_eq!(Names::of(SECOND_OPINION, KO).text(own).text, own);
}

#[test]
fn a_steps_thread_says_which_step_it_is_in_words() {
    let title = |title: &str, step: &str, locale| {
        let started = "2026-12-24T00:00:00Z";
        let mut thread = tern_core::testing::thread("t", testing::PROJECT, title, started);
        thread.lineage.workflow_step = Some(true);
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

    // The title of a subagent is what it was asked, however that ends.
    let started = "2026-12-24T00:00:00Z".parse().unwrap();
    let step = testing::step_thread("t", "run-1", "compare", 1, started);
    let mut subagent = testing::subagent_thread("s", &step);
    subagent.title = "Read both: compare".into();
    assert_eq!(thread_title(&subagent, KO), "Read both: compare");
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
        "답변 비교 단계가 3번 연속 실패했어요. Busy. 다시 진행하거나 워크플로우를 끝내 주세요."
    );
    // The same of a workflow tern has no names for.
    let other = Names::of("release-notes", KO);
    assert_eq!(
        other.detail(
            "Step ship was interrupted: The server stopped. Check what it did, then resume \
                      the run to run it again, or cancel it."
        ),
        "ship 단계가 중단됐어요. The server stopped. 어디까지 했는지 확인한 뒤 다시 진행하거나 \
         워크플로우를 끝내 주세요."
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
