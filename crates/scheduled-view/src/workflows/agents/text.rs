//! What a person reads while they pick another agent for a step, in English and
//! Korean. `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_protocol::workflow::{WorkflowAgentLock, WorkflowErrorReason};
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::state::agents::Missed;
use tern_scheduled::workflows::steps::StepAgent;

/// The text in the language the window shows.
pub(in crate::workflows) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(in crate::workflows) struct Text {
    /// Whether the step takes another agent, and why not.
    pub takes: fn(StepAgent) -> &'static str,
    /// The agent that a run's plan gives the step.
    pub planned: &'static str,
    pub to_planned: &'static str,
    /// The steps the user's pick is for.
    pub reach: &'static str,
    pub this_step: &'static str,
    pub whole_role: &'static str,
    pub changes: fn(&str) -> String,
    pub now: fn(&str) -> String,
    pub apply: &'static str,
    pub cancel: &'static str,
    pub retry: &'static str,
    pub retry_with: &'static str,
    pub retry_means: fn(&str) -> String,
    pub offline: &'static str,
    pub updating: &'static str,
    /// Why the step kept its agent, though the user was picking another.
    pub missed: fn(Missed) -> &'static str,
    pub dismiss: &'static str,
    not_sent: &'static str,
    unconfirmed: &'static str,
    not_changed: fn(&str) -> String,
    stale: &'static str,
    started: &'static str,
}

impl Text {
    /// Why a change of agents came to nothing, or may have.
    pub fn failed(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline => self.not_sent.to_owned(),
            Failure::Unanswered => self.unconfirmed.to_owned(),
            Failure::Refused(refusal) => self
                .refused(refusal.reason)
                .map_or_else(|| (self.not_changed)(&refusal.message), str::to_owned),
            Failure::Failed(reason) => (self.not_changed)(reason),
        }
    }

    /// Why the server refused a change of agents, for the reasons that need no
    /// words of its own.
    pub fn refused(&self, reason: WorkflowErrorReason) -> Option<&'static str> {
        match reason {
            WorkflowErrorReason::Stale => Some(self.stale),
            WorkflowErrorReason::Started => Some(self.started),
            _ => None,
        }
    }
}

static EN: Text = Text {
    takes: |agent| match agent {
        StepAgent::Open => "You can change its agent until it starts.",
        StepAgent::OnRetry => "It didn't finish. You can try it again with another agent.",
        StepAgent::Locked(lock) => match lock {
            WorkflowAgentLock::Running => "It's working, so its agent can't be changed.",
            WorkflowAgentLock::Completed => "It's done, so its agent can't be changed.",
            WorkflowAgentLock::Retrying => "It's being tried again, so its agent can't be changed.",
            WorkflowAgentLock::Failed => {
                "It didn't finish. Once the run is paused, you can try it again with another agent."
            }
            WorkflowAgentLock::Ended => "The run has ended, so its agent can't be changed.",
            WorkflowAgentLock::Unknown => "Its agent can't be changed right now.",
        },
    },
    planned: "The plan's default",
    to_planned: "Go back to the plan's default agent",
    reach: "Which steps to change",
    this_step: "This step only",
    whole_role: "All remaining steps with this role",
    changes: |steps| format!("Changes the agent of {steps}."),
    now: |model| format!("Current agent: {model}"),
    apply: "Apply",
    cancel: "Cancel",
    retry: "Try again with another agent",
    retry_with: "Try again with this agent",
    retry_means: |step| {
        format!("The run goes on and this agent runs {step} again. Later steps keep their agents.")
    },
    offline: "Not connected to the server. You can change the agent once it's back.",
    updating: "Getting the latest. You can change the agent in a moment.",
    missed: |missed| match missed {
        Missed::Started => {
            "The step started before you changed its agent, so it goes on with the one it had."
        }
        Missed::OneStarted => {
            "One of the steps started first, so none of them changed. Pick again for the steps that are left."
        }
        Missed::GoesOn => "The run already went on, so the agent wasn't changed.",
        Missed::Divided => {
            "The work was divided first, so nothing changed. Each worker has its own agent now. Pick again for those that haven't started."
        }
        Missed::NeverRuns => "This step no longer runs, so its agent wasn't changed.",
    },
    dismiss: "Dismiss",
    not_sent: "The server wasn't connected, so nothing changed. Try again once it's back.",
    unconfirmed: "The connection was lost before the server confirmed it. Once it's back, the step shows whether its agent changed.",
    not_changed: |reason| format!("Couldn't change the agent. {reason}"),
    stale: "The agent was changed elsewhere meanwhile, so nothing changed. Check its current agent and try again.",
    started: "The step started first, so its agent wasn't changed.",
};

static KO: Text = Text {
    takes: |agent| match agent {
        StepAgent::Open => "시작하기 전까지 에이전트를 바꿀 수 있어요.",
        StepAgent::OnRetry => "끝내지 못한 단계예요. 다른 에이전트로 다시 시도할 수 있어요.",
        StepAgent::Locked(lock) => match lock {
            WorkflowAgentLock::Running => "작업 중이라 에이전트를 바꿀 수 없어요.",
            WorkflowAgentLock::Completed => "완료한 단계라 에이전트를 바꿀 수 없어요.",
            WorkflowAgentLock::Retrying => "다시 시도하는 중이라 에이전트를 바꿀 수 없어요.",
            WorkflowAgentLock::Failed => {
                "끝내지 못한 단계예요. 워크플로우가 일시 중지되면 다른 에이전트로 다시 시도할 수 있어요."
            }
            WorkflowAgentLock::Ended => "끝난 워크플로우라 에이전트를 바꿀 수 없어요.",
            WorkflowAgentLock::Unknown => "지금은 에이전트를 바꿀 수 없어요.",
        },
    },
    planned: "계획 기본값",
    to_planned: "계획의 기본 에이전트로 되돌리기",
    reach: "바꿀 단계",
    this_step: "이 단계만",
    whole_role: "같은 역할의 남은 단계 모두",
    changes: |steps| format!("{steps} 단계의 에이전트를 바꿔요."),
    now: |model| format!("현재 에이전트: {model}"),
    apply: "적용",
    cancel: "취소",
    retry: "다른 에이전트로 다시 시도",
    retry_with: "이 에이전트로 다시 시도",
    retry_means: |step| {
        format!(
            "워크플로우를 다시 진행하고 {step} 단계는 이 에이전트로 다시 실행해요. 이후 단계의 에이전트는 그대로예요."
        )
    },
    offline: "서버와 연결이 끊겼어요. 다시 연결되면 에이전트를 바꿀 수 있어요.",
    updating: "새로 불러오는 중이에요. 잠시 뒤에 에이전트를 바꿀 수 있어요.",
    missed: |missed| match missed {
        Missed::Started => "에이전트를 바꾸기 전에 단계가 시작됐어요. 원래 에이전트로 진행해요.",
        Missed::OneStarted => {
            "고른 단계 중 하나가 먼저 시작돼서 아무것도 바꾸지 않았어요. 남은 단계만 다시 골라 주세요."
        }
        Missed::GoesOn => "워크플로우를 이미 다시 진행하고 있어서 에이전트를 바꾸지 않았어요.",
        Missed::Divided => {
            "작업이 먼저 나뉘어서 바꾸지 않았어요. 이제 워커마다 에이전트를 정해요. 시작 전인 워커에서 다시 골라 주세요."
        }
        Missed::NeverRuns => "이제 실행하지 않는 단계라 에이전트를 바꾸지 않았어요.",
    },
    dismiss: "닫기",
    not_sent: "서버와 연결되지 않아서 바꾸지 못했어요. 다시 연결되면 시도해 주세요.",
    unconfirmed: "서버가 확인하기 전에 연결이 끊겼어요. 다시 연결되면 에이전트가 바뀌었는지 보여요.",
    not_changed: |reason| format!("에이전트를 바꾸지 못했어요. {reason}"),
    stale: "그사이 다른 곳에서 에이전트를 바꿔서 적용하지 않았어요. 현재 에이전트를 확인하고 다시 시도해 주세요.",
    started: "단계가 먼저 시작돼서 에이전트를 바꾸지 않았어요.",
};
