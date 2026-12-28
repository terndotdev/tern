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
    // A schedule.
    pub new_schedule: &'static str,
    pub edit_schedule: &'static str,
    /// What the schedule does, with what the workflow is called.
    pub schedules: fn(&str) -> String,
    /// That an edit leaves the version it starts now for the one of now.
    pub newer: fn(u32, u32) -> String,
    pub name: &'static str,
    pub schedule: &'static str,
    pub long_interval: &'static str,
    pub create: &'static str,
    pub save: &'static str,
    pub try_again: &'static str,
    // Why there is nothing to fill in.
    pub gone: &'static str,
    pub needs_project: &'static str,
    /// The setting for it is only there while workflows are on, as the flag says.
    pub manual_only: fn(bool) -> &'static str,
    pub unread: fn(&str) -> String,
    // Why nothing can be sent, or came of it. What takes a flag says it of a
    // schedule for `true`, and else of a run.
    pub offline: fn(bool) -> &'static str,
    /// Once another server is the active one.
    pub server_changed: fn(bool) -> &'static str,
    pub off: &'static str,
    pub missing: fn(&str, Why) -> String,
    unanswered: fn(bool) -> &'static str,
    changed: &'static str,
    failed: fn(bool, &str) -> String,
}

impl Text {
    /// Why the run did not start or the schedule was not saved, or may not have
    /// been.
    pub fn unsent(&self, failure: &Failure, scheduled: bool) -> String {
        match failure {
            Failure::Offline => (self.offline)(scheduled).to_owned(),
            Failure::Unanswered => (self.unanswered)(scheduled).to_owned(),
            Failure::Refused(refusal) => match refusal.reason {
                WorkflowErrorReason::Off => self.off.to_owned(),
                WorkflowErrorReason::Stale => self.changed.to_owned(),
                _ => refusal.message.clone(),
            },
            Failure::Failed(reason) => (self.failed)(scheduled, reason),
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
    new_schedule: "New schedule",
    edit_schedule: "Edit schedule",
    schedules: |title| {
        format!(
            "Starts ‘{title}’ at the times you set. A time is skipped while the run before it hasn't ended."
        )
    },
    newer: |now, newer| {
        format!("It starts version {now} now. Once you save, it starts version {newer}.")
    },
    name: "Name",
    schedule: "Schedule",
    long_interval: "An interval can be up to 366 days.",
    create: "Create",
    save: "Save",
    try_again: "Try again",
    gone: "The server has no version of this workflow that can start.",
    needs_project: "Add a project to this server and connect an agent first.",
    manual_only: |on| match on {
        true => {
            "This workflow can't start on a schedule. It doesn't allow one, or a step may push or post. Schedules can start those too once you allow it in Settings > Workflows."
        }
        false => {
            "This workflow can't start on a schedule. It doesn't allow one, or a step may push or post. Schedules can start those too once you turn workflows on in Settings > Labs and allow it in Settings > Workflows."
        }
    },
    unread: |reason| format!("Couldn't load what the workflow needs. {reason}"),
    offline: |scheduled| match scheduled {
        true => "Not connected to the server. You can save once it's back.",
        false => "Not connected to the server. You can start once it's back.",
    },
    server_changed: |scheduled| match scheduled {
        true => "The active server changed. Switch back to the one this was opened on to save.",
        false => "The active server changed. Switch back to the one this was opened on to start.",
    },
    off: "Workflows are off on this server. Turn them on in Settings > Labs.",
    missing: |input, why| match why {
        Why::Empty => format!("Fill in '{input}'."),
        Why::TooLong(most) => format!("'{input}' can have up to {most} characters."),
        Why::NoProject => "Choose a project.".into(),
        Why::NoAgent => format!("Choose a model for '{input}'."),
        Why::Unknown => format!("This version of tern can't fill in '{input}'. Update tern."),
    },
    unanswered: |scheduled| match scheduled {
        true => {
            "The server didn't answer. The schedule may have been saved. Saving it again won't make a second one."
        }
        false => {
            "The server didn't answer. The run may have started. Starting it again won't make a second one."
        }
    },
    changed: "The schedule changed since you opened it, so nothing was saved. Close this and edit it again.",
    failed: |scheduled, reason| match scheduled {
        true => format!("Couldn't save the schedule. {reason}"),
        false => format!("Couldn't start the run. {reason}"),
    },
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
    new_schedule: "새 예약",
    edit_schedule: "예약 편집",
    schedules: |title| {
        format!(
            "정한 때마다 ‘{title}’ 워크플로우를 시작해요. 먼저 시작한 워크플로우가 아직 끝나지 않았으면 그 차례는 건너뛰어요."
        )
    },
    newer: |now, newer| {
        format!("지금은 이전 버전({now})으로 시작해요. 저장하면 새 버전({newer})으로 시작해요.")
    },
    name: "이름",
    schedule: "시작 시간",
    long_interval: "간격은 366일까지 정할 수 있어요.",
    create: "만들기",
    save: "저장",
    try_again: "다시 시도",
    gone: "서버에 시작할 수 있는 버전이 없어요.",
    needs_project: "이 서버에 프로젝트를 추가하고 에이전트를 먼저 연결하세요.",
    manual_only: |on| match on {
        true => {
            "이 워크플로우는 예약으로 시작할 수 없어요. 예약을 허용하지 않거나 외부에 게시하는 단계가 있어요. 외부에 게시하는 워크플로우도 예약으로 시작하려면 설정의 '워크플로우'에서 허용하세요."
        }
        false => {
            "이 워크플로우는 예약으로 시작할 수 없어요. 예약을 허용하지 않거나 외부에 게시하는 단계가 있어요. 외부에 게시하는 워크플로우도 예약으로 시작하려면 설정의 '실험실'에서 워크플로우를 켠 뒤 '워크플로우'에서 허용하세요."
        }
    },
    unread: |reason| format!("필요한 내용을 불러오지 못했어요. {reason}"),
    offline: |scheduled| match scheduled {
        true => "서버와 연결이 끊겼어요. 다시 연결되면 저장할 수 있어요.",
        false => "서버와 연결이 끊겼어요. 다시 연결되면 시작할 수 있어요.",
    },
    server_changed: |scheduled| match scheduled {
        true => "현재 서버가 바뀌었어요. 원래 서버로 돌아가면 저장할 수 있어요.",
        false => "현재 서버가 바뀌었어요. 원래 서버로 돌아가면 시작할 수 있어요.",
    },
    off: "이 서버에서 워크플로우가 꺼져 있어요. 설정의 실험실에서 켜세요.",
    missing: |input, why| match why {
        Why::Empty => format!("'{input}' 항목을 입력하세요."),
        Why::TooLong(most) => format!("'{input}' 항목은 {most}자까지 입력할 수 있어요."),
        Why::NoProject => "프로젝트를 선택하세요.".into(),
        Why::NoAgent => format!("'{input}' 항목의 모델을 선택하세요."),
        Why::Unknown => {
            format!(
                "이 버전의 tern에서는 '{input}' 항목을 입력할 수 없어요. tern을 업데이트하세요."
            )
        }
    },
    unanswered: |scheduled| match scheduled {
        true => {
            "서버가 응답하지 않았어요. 이미 저장됐을 수도 있어요. 다시 저장해도 두 개가 되지 않아요."
        }
        false => {
            "서버가 응답하지 않았어요. 이미 시작됐을 수도 있어요. 다시 시작해도 두 번 실행되지 않아요."
        }
    },
    changed: "편집하는 동안 예약이 바뀌어서 저장하지 않았어요. 창을 닫고 다시 편집하세요.",
    failed: |scheduled, reason| match scheduled {
        true => format!("저장하지 못했어요. {reason}"),
        false => format!("시작하지 못했어요. {reason}"),
    },
};
