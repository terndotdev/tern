//! The launcher's text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_protocol::workflow::WorkflowErrorReason;
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::launch::QuestionError;

pub(super) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(super) struct Text {
    pub about: &'static str,
    pub question: &'static str,
    pub question_placeholder: &'static str,
    pub project: &'static str,
    pub choose_project: &'static str,
    pub choose_model: &'static str,
    pub steps: &'static str,
    pub agent_calls: fn(usize) -> String,
    pub you_choose: &'static str,
    pub read_only: &'static str,
    pub try_again: &'static str,
    pub cancel: &'static str,
    pub start: &'static str,
    pub offline: &'static str,
    pub not_offered: &'static str,
    pub no_projects: &'static str,
    pub no_models: &'static str,
    no_question: &'static str,
    long_question: &'static str,
    unplanned: fn(&str) -> String,
    unanswered: &'static str,
    off: &'static str,
    unstarted: fn(&str) -> String,
}

impl Text {
    pub fn question_error(&self, error: QuestionError) -> &'static str {
        match error {
            QuestionError::Empty => self.no_question,
            QuestionError::TooLong => self.long_question,
        }
    }

    /// Why there are no steps to show, in the server's own words where it has
    /// some.
    pub fn plan_failure(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline | Failure::Unanswered => self.offline.to_owned(),
            Failure::Refused(refusal) => refusal.message.clone(),
            Failure::Failed(reason) => (self.unplanned)(reason),
        }
    }

    /// Why the run did not start, or may not have.
    pub fn start_failure(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline => self.offline.to_owned(),
            Failure::Unanswered => self.unanswered.to_owned(),
            Failure::Refused(refusal) if refusal.reason == WorkflowErrorReason::Off => {
                self.off.to_owned()
            }
            Failure::Refused(refusal) => refusal.message.clone(),
            Failure::Failed(reason) => (self.unstarted)(reason),
        }
    }
}

pub(super) static EN: Text = Text {
    about: "Two models answer the same question without seeing each other's answer. Then the answers are compared, and you decide.",
    question: "Question",
    question_placeholder: "What do you want a second opinion on?",
    project: "Project",
    choose_project: "Choose a project",
    choose_model: "Choose a model",
    steps: "Steps",
    agent_calls: |calls| match calls {
        1 => "1 agent call".into(),
        calls => format!("{calls} agent calls"),
    },
    you_choose: "You choose",
    read_only: "The agents only read the project. They change no files and publish nothing.",
    try_again: "Try again",
    cancel: "Cancel",
    start: "Start",
    offline: "Not connected to the server. You can start once it's back.",
    not_offered: "This server doesn't have this workflow. Update the server to use it.",
    no_projects: "Add a project to this server first.",
    no_models: "No agent here can answer. Connect one in Settings > Providers.",
    no_question: "Enter a question.",
    long_question: "A question can have up to 20,000 characters.",
    unplanned: |reason| format!("Couldn't load the steps. {reason}"),
    unanswered: "The server didn't answer. The run may have started. Starting it again won't make a second one.",
    off: "Workflows are off on this server. Turn them on in Settings > Labs.",
    unstarted: |reason| format!("Couldn't start the run. {reason}"),
};

static KO: Text = Text {
    about: "두 모델이 서로의 답변을 보지 않고 같은 질문에 답해요. 두 답변을 비교한 내용을 보고 직접 결정해요.",
    question: "질문",
    question_placeholder: "어떤 문제에 다른 의견이 필요한가요?",
    project: "프로젝트",
    choose_project: "프로젝트 선택",
    choose_model: "모델 선택",
    steps: "단계",
    agent_calls: |calls| format!("에이전트 호출 {calls}번"),
    you_choose: "직접 선택",
    read_only: "에이전트는 프로젝트를 읽기만 해요. 파일을 바꾸거나 외부에 게시하지 않아요.",
    try_again: "다시 시도",
    cancel: "취소",
    start: "시작",
    offline: "서버와 연결이 끊겼어요. 다시 연결되면 시작할 수 있어요.",
    not_offered: "이 서버에는 이 워크플로우가 없어요. 서버를 업데이트하면 사용할 수 있어요.",
    no_projects: "이 서버에 프로젝트를 먼저 추가하세요.",
    no_models: "답할 수 있는 에이전트가 없어요. 설정의 에이전트에서 연결하세요.",
    no_question: "질문을 입력하세요.",
    long_question: "질문은 20,000자까지 입력할 수 있어요.",
    unplanned: |reason| format!("단계를 불러오지 못했어요. {reason}"),
    unanswered: "서버가 응답하지 않았어요. 이미 시작됐을 수도 있어요. 다시 시작해도 두 번 실행되지 않아요.",
    off: "이 서버에서 워크플로우가 꺼져 있어요. 설정의 실험실에서 켜세요.",
    unstarted: |reason| format!("시작하지 못했어요. {reason}"),
};
