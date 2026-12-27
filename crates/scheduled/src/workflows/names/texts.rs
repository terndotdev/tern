//! tern's own workflows as their server words them
//! (`crates/server-scheduled/src/workflows/templates`), beside what tern calls
//! each part. `said.json` has all that the templates say, so a test there and
//! one here fail when one side misses something of the other.

/// In English and Korean, as `Locale` orders them.
pub(super) type Words = [&'static str; 2];

pub(super) struct Texts {
    pub workflow: &'static str,
    pub name: Words,
    /// What a run of it comes to.
    pub about: Words,
    /// What a start gives it, by the names the server has for them.
    pub inputs: &'static [(&'static str, Words)],
    pub steps: &'static [(&'static str, Words)],
    /// What the run asks a person.
    pub question: Sentence,
    /// What the server itself says of the steps before the question.
    pub lines: &'static [Sentence],
    pub choices: &'static [Choice],
    /// Why a run ended.
    pub endings: &'static [Sentence],
}

pub(super) struct Choice {
    pub value: &'static str,
    pub name: Words,
    /// What picking it does.
    pub means: Sentence,
}

/// What the server says and tern's words for it, with the same `{blanks}`.
pub(super) struct Sentence {
    pub said: &'static str,
    pub words: Words,
}

/// A sentence that English shows as the server says it.
const fn as_said(said: &'static str, korean: &'static str) -> Sentence {
    Sentence {
        said,
        words: [said, korean],
    }
}

const PROJECT: Words = ["Project", "프로젝트"];
const BRIEF: Words = ["Task", "할 일"];
const VERIFICATION: Words = ["How to verify", "검증 방법"];
const DECISION: Words = ["Decision", "결정"];
// Numbered, so that they read the same however many answers a run asks for.
const ANSWER_1: Words = ["Answer 1", "답변 1"];
const ANSWER_2: Words = ["Answer 2", "답변 2"];

/// What any number of can be in a run, by what comes before the number in the
/// id of a step or a choice: `answer-3`.
pub(super) static NUMBERED: &[(&str, Words)] = &[("answer", ["Answer", "답변"])];

pub(super) static TEXTS: [Texts; 3] = [
    Texts {
        workflow: super::SECOND_OPINION,
        name: ["Second opinion", "다른 의견 듣기"],
        about: [
            "Two models answer the same question without seeing each other's answer. Then the answers are compared, and you decide.",
            "두 모델이 서로의 답변을 보지 않고 같은 질문에 답해요. 두 답변을 비교한 내용을 보고 직접 결정해요.",
        ],
        inputs: &[
            ("project", PROJECT),
            ("question", ["Question", "질문"]),
            ("firstModel", ["Model for answer 1", "답변 1 모델"]),
            ("secondModel", ["Model for answer 2", "답변 2 모델"]),
            (
                "comparisonModel",
                ["Model for the comparison", "답변 비교 모델"],
            ),
        ],
        steps: &[
            ("first-answer", ANSWER_1),
            ("second-answer", ANSWER_2),
            ("compare", ["Comparison", "답변 비교"]),
            ("decide", DECISION),
        ],
        question: as_said("Which answer do you go with?", "어떤 답변으로 진행할까요?"),
        // The question goes by what the user asked.
        lines: &[],
        choices: &[
            Choice {
                value: "first",
                name: ANSWER_1,
                means: Sentence {
                    said: "The first answer, by {model}.",
                    words: ["By {model}.", "{model}의 답변이에요."],
                },
            },
            Choice {
                value: "second",
                name: ANSWER_2,
                means: Sentence {
                    said: "The second answer, by {model}.",
                    words: ["By {model}.", "{model}의 답변이에요."],
                },
            },
            Choice {
                value: "synthesis",
                name: ["Synthesis", "종합한 답변"],
                means: as_said(
                    "What the comparison makes of both answers.",
                    "두 답변을 비교해서 하나로 정리한 답변이에요.",
                ),
            },
            Choice {
                value: "none",
                name: ["None of them", "고르지 않음"],
                means: Sentence {
                    said: "None of them. The run ends here.",
                    words: [
                        "The run ends here.",
                        "어떤 답변도 고르지 않고 워크플로우를 끝내요.",
                    ],
                },
            },
        ],
        endings: &[
            as_said(
                "None of the answers was chosen.",
                "어떤 답변도 고르지 않았어요.",
            ),
            as_said(
                "The question ended without a decision.",
                "결정하지 않은 채 질문이 닫혔어요.",
            ),
        ],
    },
    Texts {
        workflow: "implement-review",
        name: ["Implement and review", "구현하고 리뷰하기"],
        about: [
            "One agent makes the change in a worktree of its own, and another reviews it. You accept the change or ask for another round.",
            "한 에이전트가 따로 만든 워크트리에서 구현하면 다른 에이전트가 리뷰해요. 결과를 받아들일지 한 번 더 고칠지 직접 결정해요.",
        ],
        inputs: &[
            ("project", PROJECT),
            ("base", ["Start from", "기준 브랜치"]),
            ("brief", BRIEF),
            (
                "implementationModel",
                ["Model for the implementation", "구현 모델"],
            ),
            ("reviewModel", ["Model for the review", "리뷰 모델"]),
            ("verification", VERIFICATION),
        ],
        steps: &[
            ("implement", ["Implementation", "구현"]),
            ("changes", ["Changes", "변경 사항"]),
            ("review", ["Review", "리뷰"]),
            ("summary", ["Summary", "요약"]),
            ("decide", DECISION),
            ("fix", ["Fixes", "수정"]),
        ],
        question: as_said("Do you accept the changes?", "변경 사항을 받아들일까요?"),
        lines: &[
            as_said(
                "Changes: {size}, on the branch {branch}.",
                "변경 사항: {size}, 브랜치 {branch}",
            ),
            as_said(
                "Verification: passed, says the agent that made the changes.",
                "검증: 구현한 에이전트가 통과했다고 해요.",
            ),
            as_said(
                "Verification: failed, says the agent that made the changes.",
                "검증: 구현한 에이전트가 실패했다고 해요.",
            ),
            as_said(
                "Verification: not run, says the agent that made the changes.",
                "검증: 구현한 에이전트가 실행하지 않았다고 해요.",
            ),
            as_said(
                "Verification: unknown, because the agent that made the changes did not say how it went.",
                "검증: 구현한 에이전트가 결과를 말하지 않아서 알 수 없어요.",
            ),
            as_said(
                "Review: the reviewer found nothing to fix.",
                "리뷰: 리뷰한 에이전트가 고칠 점이 없다고 해요.",
            ),
            as_said(
                "Review: the reviewer found something to fix.",
                "리뷰: 리뷰한 에이전트가 고칠 점이 있다고 해요.",
            ),
            as_said(
                "Review: the reviewer did not say whether something has to be fixed. Read what it says.",
                "리뷰: 리뷰한 에이전트가 고칠 점이 있는지 분명히 말하지 않았어요. 리뷰 내용을 읽어 보세요.",
            ),
            as_said(
                "This was the run's last round. To go on after it, end the run and work in its worktree.",
                "이 워크플로우에서는 더 고칠 수 없어요. 계속 고치려면 워크플로우를 끝내고 워크트리에서 이어서 작업해 주세요.",
            ),
            as_said("The review:", "리뷰 내용:"),
            as_said("On the changes:", "구현한 에이전트의 설명:"),
        ],
        choices: &[
            Choice {
                value: "accept",
                name: ["Accept", "받아들이기"],
                means: as_said(
                    "Take the changes as they were reviewed. They stay in their worktree, and nothing is pushed.",
                    "리뷰한 그대로 받아들여요. 변경 사항은 워크트리에 남고 푸시하지 않아요.",
                ),
            },
            Choice {
                value: "another-round",
                name: ["Another round", "한 번 더 고치기"],
                means: as_said(
                    "Say what should change. An agent works on it, and it is reviewed again.",
                    "고칠 점을 적으면 에이전트가 고치고 다시 리뷰해요.",
                ),
            },
            Choice {
                value: "stop",
                name: ["Stop", "여기서 끝내기"],
                means: as_said(
                    "End the run. The changes stay in their worktree as is.",
                    "워크플로우를 끝내요. 변경 사항은 워크트리에 그대로 남아요.",
                ),
            },
        ],
        endings: &[
            as_said(
                "The changes were accepted. They are in the run's worktree.",
                "변경 사항을 받아들였어요. 이 워크플로우의 워크트리에 있어요.",
            ),
            as_said(
                "The changes were not accepted. They are still in the run's worktree.",
                "변경 사항을 받아들이지 않았어요. 이 워크플로우의 워크트리에 그대로 있어요.",
            ),
            as_said(
                "The question ended without a decision. The changes are still in the run's worktree.",
                "결정하지 않은 채 질문이 닫혔어요. 변경 사항은 이 워크플로우의 워크트리에 그대로 있어요.",
            ),
        ],
    },
    Texts {
        workflow: "compare-implementations",
        name: ["Compare implementations", "두 가지로 구현하고 비교하기"],
        about: [
            "Two agents do the same task, each in a worktree of its own. Then the implementations are compared, and you pick the one to keep.",
            "두 에이전트가 같은 일을 각자의 워크트리에서 구현해요. 두 구현을 비교한 내용을 보고 어떤 구현으로 진행할지 직접 골라요.",
        ],
        inputs: &[
            ("project", PROJECT),
            ("brief", BRIEF),
            ("modelA", ["Model for implementation A", "구현 A 모델"]),
            ("modelB", ["Model for implementation B", "구현 B 모델"]),
            (
                "instructionsA",
                ["Instructions for implementation A", "구현 A 추가 지시"],
            ),
            (
                "instructionsB",
                ["Instructions for implementation B", "구현 B 추가 지시"],
            ),
            ("verification", VERIFICATION),
            (
                "comparisonModel",
                ["Model for the comparison", "구현 비교 모델"],
            ),
        ],
        steps: &[
            ("implement-a", ["Implementation A", "구현 A"]),
            ("implement-b", ["Implementation B", "구현 B"]),
            ("results", ["Results", "구현 결과"]),
            ("compare", ["Comparison", "구현 비교"]),
            ("decide", DECISION),
        ],
        question: as_said(
            "Which implementation do you keep?",
            "어떤 구현으로 진행할까요?",
        ),
        lines: &[
            as_said(
                "A: {size}, on the branch {branch}. {checks}",
                "구현 A: {size}, 브랜치 {branch}. {checks}",
            ),
            as_said(
                "B: {size}, on the branch {branch}. {checks}",
                "구현 B: {size}, 브랜치 {branch}. {checks}",
            ),
        ],
        choices: &[
            Choice {
                value: "keep-a",
                name: ["Keep A", "구현 A"],
                means: as_said(
                    "Go on with A, by {model}. B stays in its worktree until you remove it.",
                    "{model}의 구현으로 진행해요. 구현 B는 지울 때까지 워크트리에 남아요.",
                ),
            },
            Choice {
                value: "keep-b",
                name: ["Keep B", "구현 B"],
                means: as_said(
                    "Go on with B, by {model}. A stays in its worktree until you remove it.",
                    "{model}의 구현으로 진행해요. 구현 A는 지울 때까지 워크트리에 남아요.",
                ),
            },
            Choice {
                value: "keep-both",
                name: ["Keep both", "둘 다"],
                means: as_said(
                    "Go on with both, each in its own worktree.",
                    "두 구현을 각자의 워크트리에서 이어서 진행해요.",
                ),
            },
        ],
        endings: &[
            as_said(
                "A was kept. B is still in its worktree, until you remove it from the run.",
                "구현 A를 골랐어요. 구현 B는 이 워크플로우에서 지울 때까지 워크트리에 남아요.",
            ),
            as_said(
                "B was kept. A is still in its worktree, until you remove it from the run.",
                "구현 B를 골랐어요. 구현 A는 이 워크플로우에서 지울 때까지 워크트리에 남아요.",
            ),
            as_said(
                "Both were kept, each in its own worktree.",
                "두 구현을 모두 골랐어요. 각자의 워크트리에 있어요.",
            ),
            as_said(
                "The question ended without a decision. Both implementations are still in their worktrees.",
                "결정하지 않은 채 질문이 닫혔어요. 두 구현은 각자의 워크트리에 그대로 있어요.",
            ),
        ],
    },
];

/// What the server says in a blank of a longer sentence, by the blank.
pub(super) static PARTS: &[(&str, &[Sentence])] = &[
    (
        "size",
        &[
            as_said("nothing changed", "바뀐 것 없음"),
            as_said(
                "+{added} −{deleted} lines in 1 file",
                "파일 1개에서 +{added} −{deleted}줄",
            ),
            as_said(
                "+{added} −{deleted} lines in {files} files",
                "파일 {files}개에서 +{added} −{deleted}줄",
            ),
        ],
    ),
    (
        "checks",
        &[
            as_said(
                "Verification passed, says its agent.",
                "에이전트가 검증을 통과했다고 해요.",
            ),
            as_said(
                "Verification failed, says its agent.",
                "에이전트가 검증에 실패했다고 해요.",
            ),
            as_said(
                "Not verified: its agent says that it did not run every check.",
                "에이전트가 검증을 다 하지 않았다고 해요.",
            ),
            as_said(
                "Not verified: its agent did not say how the checks went.",
                "에이전트가 검증 결과를 말하지 않았어요.",
            ),
        ],
    ),
];

/// What the server asks before it publishes a pull request
/// (`crates/server-workflow-model/src/pull_request.rs`), which a user's own
/// workflow can have it do. `confirm.json` has all that it asks, so a test
/// there and one here fail when one side misses something of the other.
pub(super) static CONFIRM_QUESTIONS: &[Sentence] = &[
    as_said(
        "Open a pull request in {repository}?",
        "{repository}에 풀 리퀘스트를 열까요?",
    ),
    as_said(
        "Update the pull request #{number} in {repository}?",
        "{repository}의 #{number} 풀 리퀘스트를 업데이트할까요?",
    ),
    as_said(
        "Open a draft pull request in {repository}?",
        "{repository}에 초안 풀 리퀘스트를 열까요?",
    ),
    as_said(
        "Update the draft pull request #{number} in {repository}?",
        "{repository}의 #{number} 초안 풀 리퀘스트를 업데이트할까요?",
    ),
];

/// What the server itself says in a text of any workflow, of which there is more
/// than its own words.
pub(super) struct Own {
    /// What such a text starts with.
    pub starts: &'static [Sentence],
    pub goes_on: &'static [Sentence],
    /// Those of them that come before a code fence of Markdown, as GitHub takes
    /// it or a reviewer wrote it there.
    pub before_markdown: &'static [&'static str],
}

pub(super) static OWN: &[Own] = &[CONFIRM, AWAITED];

/// What stands around what goes out, which is in code fences.
const CONFIRM: Own = Own {
    starts: &[as_said(
        "From the branch {branch} into {base}.",
        "브랜치: {branch} → {base}",
    )],
    goes_on: &[
        as_said("Changes: {size}.", "변경 내용: {size}"),
        as_said(
            "The branch is pushed to {head}.",
            "{head}에 브랜치를 푸시해요.",
        ),
        as_said("The commits that are pushed:", "푸시할 커밋:"),
        as_said(
            "What is not committed yet is committed first, with the title as its message.",
            "아직 커밋하지 않은 변경 사항은 풀 리퀘스트 제목을 커밋 메시지로 먼저 커밋해요.",
        ),
        as_said("The title and the description:", "제목과 설명:"),
        as_said("The title, without a description:", "제목 (설명 없음):"),
        as_said(
            "The title. The description stays as it is:",
            "제목 (기존 설명 유지):",
        ),
    ],
    // The commits and a title alone are plain text.
    before_markdown: &["The title and the description:"],
};

/// What became of a pull request that a step waited for
/// (`crates/server-workflow-model/src/pull_request.rs`), which `awaited.json`
/// has all of. What a reviewer wrote is in code fences.
const AWAITED: Own = Own {
    starts: &[
        as_said("All checks passed: {url}", "모든 검사를 통과했어요: {url}"),
        as_said(
            "All required checks passed: {url}",
            "필수 검사를 모두 통과했어요: {url}",
        ),
        as_said(
            "{count} of the checks failed:",
            "검사 {count}개가 실패했어요:",
        ),
        as_said(
            "{count} of the required checks failed:",
            "필수 검사 {count}개가 실패했어요:",
        ),
        as_said(
            "The pull request has no checks: {url}",
            "풀 리퀘스트에 등록된 검사가 없어요: {url}",
        ),
        as_said(
            "The checks did not finish in the time the step waits: {url}",
            "제한 시간 안에 검사가 끝나지 않았어요: {url}",
        ),
        as_said(
            "No review that decides came in the time the step waits: {url}",
            "제한 시간 안에 승인이나 변경 요청이 오지 않았어요: {url}",
        ),
        as_said(
            "{name} approved the pull request: {url}",
            "{name} 님이 풀 리퀘스트를 승인했어요: {url}",
        ),
        as_said(
            "Changes were requested. {name} wrote:",
            "변경 요청을 받았어요. {name} 님의 리뷰:",
        ),
        as_said(
            "Changes were requested. {name} wrote nothing with it.",
            "변경 요청을 받았어요. {name} 님이 남긴 코멘트는 없어요.",
        ),
        as_said(
            "The pull request was merged: {url}",
            "풀 리퀘스트가 병합됐어요: {url}",
        ),
        as_said(
            "The pull request was closed: {url}",
            "풀 리퀘스트가 닫혔어요: {url}",
        ),
    ],
    goes_on: &[
        as_said("{name} wrote:", "{name} 님의 리뷰:"),
        as_said(
            "{name} wrote nothing with it.",
            "{name} 님이 남긴 코멘트는 없어요.",
        ),
        as_said("The pull request: {url}", "풀 리퀘스트: {url}"),
    ],
    before_markdown: &["Changes were requested. {name} wrote:", "{name} wrote:"],
};

/// The blanks that are one word: the rest of a sentence around them is little,
/// and what others wrote could read as it.
pub(super) const ONE_WORD: [&str; 3] = ["count", "name", "url"];

pub(super) static CONFIRM_CHOICES: &[Choice] = &[
    Choice {
        value: "publish-pull-request",
        name: ["Publish", "게시"],
        means: as_said(
            "The branch is pushed and the pull request published, exactly as shown.",
            "확인한 내용 그대로 브랜치를 푸시하고 풀 리퀘스트를 게시해요.",
        ),
    },
    Choice {
        value: "leave-unpublished",
        name: ["Don't publish", "게시 안 함"],
        means: as_said("Nothing is published.", "아무것도 게시하지 않아요."),
    },
];

/// Why a run ended that asked and was not told to publish.
pub(super) static CONFIRM_ENDINGS: &[Sentence] = &[as_said(
    "The pull request was not confirmed, so nothing was published.",
    "풀 리퀘스트 게시가 확인되지 않아 아무것도 게시하지 않았어요.",
)];

/// What the server's engine says of a run of any workflow that waits for a
/// person or that one ended (`crates/server-scheduled/src/workflows/engine.rs`).
/// The reason in it stays in the words of what failed.
pub(super) static HELD: &[Sentence] = &[
    Sentence {
        said: "Step {step} failed: {reason} Resume the run to try it again, or cancel it.",
        words: [
            "{step} failed: {reason} Resume the run to try it again, or cancel it.",
            "{step} 단계가 실패했어요. {reason} 다시 진행하거나 워크플로우를 끝내 주세요.",
        ],
    },
    Sentence {
        said: "Step {step} failed: {reason} tern tries it again in {minutes} minutes.",
        words: [
            "{step} failed: {reason} tern tries it again in {minutes} minutes.",
            "{step} 단계가 실패했어요. {reason} {minutes}분 뒤에 자동으로 다시 시도해요.",
        ],
    },
    Sentence {
        said: "Step {step} failed {times} times in a row: {reason} Resume the run to try it again, or cancel it.",
        words: [
            "{step} failed {times} times in a row: {reason} Resume the run to try it again, or cancel it.",
            "{step} 단계가 {times}번 연속 실패했어요. {reason} 다시 진행하거나 워크플로우를 끝내 주세요.",
        ],
    },
    Sentence {
        said: "Step {step} was interrupted: {reason} Check what it did, then resume the run to run it again, or cancel it.",
        words: [
            "{step} was interrupted: {reason} Check what it did, then resume the run to run it again, or cancel it.",
            "{step} 단계가 중단됐어요. {reason} 어디까지 했는지 확인한 뒤 다시 진행하거나 워크플로우를 끝내 주세요.",
        ],
    },
    as_said(
        "Workflows were turned off, so the run paused after the step it was running. Turn workflows on and resume the run to go on.",
        "워크플로우가 꺼져서 하던 단계까지만 마치고 멈췄어요. 워크플로우를 켜고 다시 진행해 주세요.",
    ),
    as_said(
        "Paused by you. Resume the run to go on.",
        "직접 일시 중지했어요. 다시 진행하면 이어서 해요.",
    ),
    as_said("Cancelled by you.", "직접 끝낸 워크플로우예요."),
    as_said(
        "Paused by the thread that started it. Resume the run to go on.",
        "이 워크플로우를 시작한 스레드가 일시 중지했어요. 다시 진행하면 이어서 해요.",
    ),
    as_said(
        "Cancelled by the thread that started it.",
        "이 워크플로우를 시작한 스레드가 끝냈어요.",
    ),
];
