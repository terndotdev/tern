//! What a person reads while they decide about a workflow run, in English and
//! Korean. `docs/l10n.md` governs how it reads.

use std::borrow::Cow;

use gpui_kit::App;
use tern_core::timestamps::Ago;
use tern_protocol::workflow::{WorkflowDecision, WorkflowDecisionOutcome};
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::{Command, Failure};

/// The text in the language the window shows.
pub(super) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(super) struct Text {
    pub needs_you: &'static str,
    pub asked: fn(Ago) -> String,
    pub closes: fn(&str) -> String,
    pub evidence: &'static str,
    pub loading_result: &'static str,
    pub no_result: &'static str,
    pub results_unread: &'static str,
    pub open_thread: fn(&str) -> String,
    pub reason_for: fn(&str) -> String,
    pub reason_placeholder: &'static str,
    pub needs_reason: fn(&str) -> String,
    pub enter_sends: fn(&str) -> String,
    pub reason_too_long: &'static str,
    pub sending: fn(&str) -> String,
    pub cancelling: &'static str,
    pub offline: &'static str,
    pub updating: &'static str,
    pub decided_here: &'static str,
    pub decided_by: fn(&str) -> String,
    pub decided_elsewhere: &'static str,
    pub withdrawn: &'static str,
    pub expired: &'static str,
    pub answer_unused: fn(&str) -> String,
    pub run_ended: &'static str,
    pub closed: &'static str,
    /// An answer that did not get through, while its question is open.
    pub not_sent: &'static str,
    pub unconfirmed: &'static str,
    pub unconfirmed_open: &'static str,
    pub answer_failed: fn(&str) -> String,
    /// A command that failed, and why.
    pub failed: fn(&Command) -> &'static str,
    /// The same for a command that nobody knows the end of.
    pub unsure: fn(&Command) -> &'static str,
    pub was_offline: &'static str,
    pub may_have_worked: &'static str,
    pub your_answer: fn(&str) -> String,
    pub dismiss: &'static str,
    pub paused: &'static str,
    pub paused_at: fn(&str) -> String,
    pub waits_for_you: &'static str,
    pub reruns: fn(&str) -> String,
    pub reruns_failed: &'static str,
    pub offline_course: &'static str,
    pub resume: &'static str,
    pub cancel_run: &'static str,
    pub cancel_title: &'static str,
    pub cancel_ok: &'static str,
    pub keep_going: &'static str,
    pub stops: fn(&str) -> String,
    pub stops_none: &'static str,
    pub stops_unknown: &'static str,
    pub cancel_is_final: &'static str,
}

impl Text {
    /// How a question ended: the choice, or that there was none.
    pub fn outcome<'a>(&self, decision: &'a WorkflowDecision, names: Names) -> Cow<'a, str> {
        match (&decision.choice, decision.outcome) {
            (Some(choice), _) => names.choice(choice),
            (None, WorkflowDecisionOutcome::Withdrawn) => self.withdrawn.into(),
            (None, WorkflowDecisionOutcome::Expired) => self.expired.into(),
            (None, _) => self.decided_elsewhere.into(),
        }
    }

    /// Why a command came to nothing, or may have.
    pub fn cause(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline => self.was_offline.to_owned(),
            Failure::Unanswered => self.may_have_worked.to_owned(),
            Failure::Refused(refusal) => refusal.message.clone(),
            Failure::Failed(reason) => reason.clone(),
        }
    }
}

static EN: Text = Text {
    needs_you: "Needs you",
    asked: |ago| match ago {
        Ago::Now => "Asked just now".into(),
        Ago::Minutes(count) => format!("Asked {count}m ago"),
        Ago::Hours(count) => format!("Asked {count}h ago"),
        Ago::Days(count) => format!("Asked {count}d ago"),
    },
    closes: |when| format!("It closes without an answer {when}."),
    evidence: "What to go by",
    loading_result: "Loading what this step said",
    no_result: "This step left nothing to read.",
    results_unread: "Couldn't load what the steps said. You can still answer.",
    open_thread: |step| format!("Open the thread of {step}"),
    reason_for: |question| format!("Reason for your answer to {question}"),
    reason_placeholder: "Why, in a sentence. It goes with your answer.",
    needs_reason: |choice| format!("‘{choice}’ needs a reason."),
    enter_sends: |choice| format!("Press Enter to send ‘{choice}’ with this reason."),
    reason_too_long: "Only the first 2,000 characters are kept.",
    sending: |choice| format!("Sending your answer ‘{choice}’…"),
    cancelling: "Cancelling the run…",
    offline: "Not connected to the server. You can answer once it's back.",
    updating: "Getting the latest. You can answer in a moment.",
    decided_here: "You decided",
    decided_by: |by| format!("Decided on {by}"),
    decided_elsewhere: "Decided elsewhere",
    withdrawn: "Closed without an answer",
    expired: "Ran out of time",
    answer_unused: |choice| {
        format!("Another answer was first, so your answer ‘{choice}’ changed nothing.")
    },
    run_ended: "The run ended before this was answered.",
    closed: "This question is closed. Loading what was decided…",
    not_sent: "The server wasn't connected, so your answer wasn't sent. Send it again.",
    unconfirmed: "The connection was lost before the server confirmed your answer. Once it's back, you'll see whether it got through.",
    unconfirmed_open: "The connection was lost before the server confirmed your answer, and the question is still open. Send it again.",
    answer_failed: |reason| format!("Your answer wasn't taken. {reason}"),
    failed: |command| match command {
        Command::Start(_) => "Couldn't start the run",
        Command::Resume(_) => "Couldn't resume the run",
        Command::Pause(_) => "Couldn't pause the run",
        Command::SetAgents(_) => "Couldn't change the agent",
        Command::RetryWithAgents(_) => "Couldn't try again with another agent",
        Command::Cancel(_) => "Couldn't cancel the run",
        Command::Answer(_) | Command::Withdraw(_) => "Your answer changed nothing",
    },
    unsure: |command| match command {
        Command::Start(_) => "The run may not have started",
        Command::Resume(_) => "The run may not have resumed",
        Command::Pause(_) => "The run may not have paused",
        Command::SetAgents(_) => "The agent may not have changed",
        Command::RetryWithAgents(_) => "The run may not have tried again with another agent",
        Command::Cancel(_) => "The run may not have been cancelled",
        Command::Answer(_) | Command::Withdraw(_) => "Your answer may not have arrived",
    },
    was_offline: "The server wasn't connected. Try again once it's back.",
    may_have_worked: "The connection was lost before the server confirmed it. The run shows whether it worked once it's up to date.",
    your_answer: |answer| format!("Your answer was {answer}"),
    dismiss: "Dismiss",
    paused: "Paused",
    paused_at: |steps| format!("Paused at {steps}"),
    waits_for_you: "It waits until you resume it.",
    reruns: |steps| format!("Resuming runs {steps} again. Finished steps stay as they are."),
    reruns_failed: "Resuming runs the failed steps again. Finished steps stay as they are.",
    offline_course: "Not connected to the server. You can resume once it's back.",
    resume: "Resume",
    cancel_run: "Cancel run",
    cancel_title: "Cancel this run?",
    cancel_ok: "Cancel run",
    keep_going: "Keep it",
    stops: |steps| format!("The agents working on {steps} stop right away."),
    stops_none: "No agent is working on it right now.",
    stops_unknown: "Any agent working on it stops right away.",
    cancel_is_final: "A cancelled run can't be resumed. Its threads and worktrees stay.",
};

static KO: Text = Text {
    needs_you: "확인 필요",
    asked: |ago| match ago {
        Ago::Now => "방금 물었어요".into(),
        Ago::Minutes(count) => format!("{count}분 전에 물었어요"),
        Ago::Hours(count) => format!("{count}시간 전에 물었어요"),
        Ago::Days(count) => format!("{count}일 전에 물었어요"),
    },
    closes: |when| format!("{when}에 답 없이 닫혀요."),
    evidence: "참고할 결과",
    loading_result: "이 단계의 결과를 불러오는 중",
    no_result: "이 단계는 남긴 글이 없어요.",
    results_unread: "단계의 결과를 불러오지 못했어요. 답은 보낼 수 있어요.",
    open_thread: |step| format!("{step} 스레드 열기"),
    reason_for: |question| format!("{question} 이 질문에 답하는 이유"),
    reason_placeholder: "이유를 적으면 고른 답과 함께 보내요.",
    needs_reason: |choice| format!("‘{choice}’ 선택에는 이유가 필요해요."),
    enter_sends: |choice| format!("Enter 키를 누르면 이 이유와 함께 ‘{choice}’ 선택을 보내요."),
    reason_too_long: "앞에서부터 2,000자까지만 저장돼요.",
    sending: |choice| format!("‘{choice}’ 선택을 보내는 중…"),
    cancelling: "실행을 끝내는 중…",
    offline: "서버와 연결이 끊겼어요. 다시 연결되면 답할 수 있어요.",
    updating: "새로 불러오는 중이에요. 잠시 뒤에 답할 수 있어요.",
    decided_here: "내가 결정했어요",
    decided_by: |by| format!("{by}에서 결정했어요"),
    decided_elsewhere: "다른 곳에서 결정했어요",
    withdrawn: "답 없이 닫음",
    expired: "기한이 지남",
    answer_unused: |choice| format!("다른 답이 먼저 와서 ‘{choice}’ 선택은 반영되지 않았어요."),
    run_ended: "답하기 전에 실행이 끝났어요.",
    closed: "닫힌 질문이에요. 결정한 내용을 불러오는 중…",
    not_sent: "서버와 연결되지 않아서 답을 보내지 못했어요. 다시 보내 주세요.",
    unconfirmed: "서버가 답을 확인하기 전에 연결이 끊겼어요. 다시 연결되면 답이 전달됐는지 보여요.",
    unconfirmed_open: "서버가 답을 확인하기 전에 연결이 끊겼고 질문이 아직 열려 있어요. 다시 보내 주세요.",
    answer_failed: |reason| format!("답이 반영되지 않았어요. {reason}"),
    failed: |command| match command {
        Command::Start(_) => "실행을 시작하지 못했어요",
        Command::Resume(_) => "실행을 다시 진행하지 못했어요",
        Command::Pause(_) => "실행을 일시 중지하지 못했어요",
        Command::SetAgents(_) => "에이전트를 바꾸지 못했어요",
        Command::RetryWithAgents(_) => "다른 에이전트로 다시 시도하지 못했어요",
        Command::Cancel(_) => "실행을 끝내지 못했어요",
        Command::Answer(_) | Command::Withdraw(_) => "보낸 답이 반영되지 않았어요",
    },
    unsure: |command| match command {
        Command::Start(_) => "실행이 시작됐는지 알 수 없어요",
        Command::Resume(_) => "실행이 다시 진행됐는지 알 수 없어요",
        Command::Pause(_) => "실행이 일시 중지됐는지 알 수 없어요",
        Command::SetAgents(_) => "에이전트가 바뀌었는지 알 수 없어요",
        Command::RetryWithAgents(_) => "다른 에이전트로 다시 시도하는지 알 수 없어요",
        Command::Cancel(_) => "실행이 끝났는지 알 수 없어요",
        Command::Answer(_) | Command::Withdraw(_) => "답이 전달됐는지 알 수 없어요",
    },
    was_offline: "서버와 연결되지 않았어요. 다시 연결되면 시도해 주세요.",
    may_have_worked: "서버가 확인하기 전에 연결이 끊겼어요. 다시 연결되면 실행에 결과가 보여요.",
    your_answer: |answer| format!("보낸 답: {answer}"),
    dismiss: "닫기",
    paused: "일시 중지",
    paused_at: |steps| format!("{steps} 단계에서 일시 중지"),
    waits_for_you: "다시 진행할 때까지 기다려요.",
    reruns: |steps| format!("다시 진행하면 {steps} 단계를 다시 실행해요. 끝난 단계는 그대로예요."),
    reruns_failed: "다시 진행하면 실패한 단계를 다시 실행해요. 끝난 단계는 그대로예요.",
    offline_course: "서버와 연결이 끊겼어요. 다시 연결되면 진행할 수 있어요.",
    resume: "다시 진행",
    cancel_run: "실행 끝내기",
    cancel_title: "이 실행을 끝낼까요?",
    cancel_ok: "끝내기",
    keep_going: "계속 진행",
    stops: |steps| format!("{steps} 단계에서 작업 중인 에이전트가 바로 멈춰요."),
    stops_none: "지금 작업 중인 에이전트는 없어요.",
    stops_unknown: "작업 중인 에이전트가 있으면 바로 멈춰요.",
    cancel_is_final: "끝낸 실행은 다시 진행할 수 없어요. 스레드와 워크트리는 그대로 남아요.",
};
