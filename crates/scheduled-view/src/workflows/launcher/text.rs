//! The launcher's text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_protocol::workflow::WorkflowErrorReason;
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::launch::Why;

pub(super) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(super) struct Text {
    pub loading: &'static str,
    pub version: fn(u32) -> String,
    pub optional: &'static str,
    pub choose_project: &'static str,
    pub agents: &'static str,
    pub choose_agent: &'static str,
    /// Under a role that no agent here can take.
    pub no_agent: &'static str,
    pub cancel: &'static str,
    pub start: &'static str,
    pub try_again: &'static str,
    // Why there is nothing to fill in.
    pub gone: &'static str,
    pub needs_project: &'static str,
    pub unread: fn(&str) -> String,
    // Why it cannot start, or did not.
    pub offline: &'static str,
    pub off: &'static str,
    pub missing: fn(&str, Why) -> String,
    unanswered: &'static str,
    failed: fn(&str) -> String,
}

impl Text {
    /// Why the run did not start, or may not have.
    pub fn unstarted(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline => self.offline.to_owned(),
            Failure::Unanswered => self.unanswered.to_owned(),
            Failure::Refused(refusal) if refusal.reason == WorkflowErrorReason::Off => {
                self.off.to_owned()
            }
            Failure::Refused(refusal) => refusal.message.clone(),
            Failure::Failed(reason) => (self.failed)(reason),
        }
    }
}

static EN: Text = Text {
    loading: "Loading what the workflow needs",
    version: |version| format!("It starts as version {version}, which you approved."),
    optional: "Optional",
    choose_project: "Choose a project",
    agents: "Agents",
    choose_agent: "Choose a model",
    no_agent: "No agent here has the access this needs. Connect one in Settings > Providers.",
    cancel: "Cancel",
    start: "Start",
    try_again: "Try again",
    gone: "The server has no version of this workflow that can start.",
    needs_project: "Add a project to this server and connect an agent first.",
    unread: |reason| format!("Couldn't load what the workflow needs. {reason}"),
    offline: "Not connected to the server. You can start once it's back.",
    off: "Workflows are off on this server. Turn them on in Settings > Labs.",
    missing: |input, why| match why {
        Why::Empty => format!("Fill in ‘{input}’."),
        Why::TooLong(most) => format!("‘{input}’ can have up to {most} characters."),
        Why::NoProject => "Choose a project.".into(),
        Why::NoAgent => format!("Choose a model for ‘{input}’."),
        Why::Unknown => format!("This version of tern can't fill in ‘{input}’. Update tern."),
    },
    unanswered: "The server didn't answer. The run may have started. Starting it again won't make a second one.",
    failed: |reason| format!("Couldn't start the run. {reason}"),
};

static KO: Text = Text {
    loading: "필요한 내용을 불러오는 중",
    version: |version| format!("승인한 버전({version})으로 시작해요."),
    optional: "선택 사항",
    choose_project: "프로젝트 선택",
    agents: "담당 에이전트",
    choose_agent: "모델 선택",
    no_agent: "필요한 권한으로 작업할 수 있는 에이전트가 없어요. 설정의 에이전트에서 연결하세요.",
    cancel: "취소",
    start: "시작",
    try_again: "다시 시도",
    gone: "서버에 시작할 수 있는 버전이 없어요.",
    needs_project: "이 서버에 프로젝트를 추가하고 에이전트를 먼저 연결하세요.",
    unread: |reason| format!("필요한 내용을 불러오지 못했어요. {reason}"),
    offline: "서버와 연결이 끊겼어요. 다시 연결되면 시작할 수 있어요.",
    off: "이 서버에서 워크플로우가 꺼져 있어요. 설정의 실험실에서 켜세요.",
    missing: |input, why| match why {
        Why::Empty => format!("‘{input}’ 항목을 입력하세요."),
        Why::TooLong(most) => format!("‘{input}’ 항목은 {most}자까지 입력할 수 있어요."),
        Why::NoProject => "프로젝트를 선택하세요.".into(),
        Why::NoAgent => format!("‘{input}’ 항목의 모델을 선택하세요."),
        Why::Unknown => {
            format!(
                "이 버전의 tern에서는 ‘{input}’ 항목을 입력할 수 없어요. tern을 업데이트하세요."
            )
        }
    },
    unanswered: "서버가 응답하지 않았어요. 이미 시작됐을 수도 있어요. 다시 시작해도 두 번 실행되지 않아요.",
    failed: |reason| format!("시작하지 못했어요. {reason}"),
};
