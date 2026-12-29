//! The schedules' text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_scheduled::workflows::state::schedules::ScheduleState;

use super::super::list::Words;

pub(in crate::workflows) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(in crate::workflows) struct Text {
    // The list.
    pub list: Words,
    pub off: &'static str,
    pub none: &'static str,
    pub none_hint: &'static str,
    pub new: &'static str,
    pub state: fn(ScheduleState) -> &'static str,
    pub pick: &'static str,
    pub back: &'static str,
    // The open schedule.
    pub edit: &'static str,
    pub delete: &'static str,
    pub delete_title: fn(&str) -> String,
    pub delete_about: &'static str,
    pub keep: &'static str,
    /// Its version is gone, and the workflow has another.
    pub retired: fn(u32) -> String,
    /// Its workflow is gone.
    pub gone: &'static str,
    pub newer: fn(u32, u32) -> String,
    pub schedule: &'static str,
    pub next: &'static str,
    pub due: &'static str,
    pub no_next: &'static str,
    pub last: &'static str,
    pub never_run: &'static str,
    pub show_run: &'static str,
    pub workflow: &'static str,
    pub version: fn(&str, u32) -> String,
    pub show_workflow: &'static str,
    pub project: &'static str,
    // The times that started no run.
    pub skipped: &'static str,
    pub missed: &'static str,
    pub overlap: &'static str,
    pub refused: fn(&str) -> String,
    pub show_earlier: &'static str,
    pub input: &'static str,
}

static EN: Text = Text {
    list: Words {
        loading: "Loading the schedules",
        offline_hint: "tern keeps trying to connect. The schedules show once the server is back.",
        unread: "Couldn't load the schedules",
        stale: "Not connected to the server. These are the schedules as they were last.",
        updating: "Updating the schedules…",
        stale_unread: |reason| format!("Couldn't update the schedules. {reason}"),
    },
    off: "Workflows are off on this server, so no schedule starts a run.",
    none: "No schedules yet",
    none_hint: "Make one to have a workflow start by itself, each day or at an interval.",
    new: "New schedule",
    state: |state| match state {
        ScheduleState::On => "On",
        ScheduleState::Skipped => "Skipped last time",
        ScheduleState::Off => "Off",
        ScheduleState::Retired => "Can't start",
    },
    pick: "Pick a schedule to see its next run and what it skipped",
    back: "All schedules",
    edit: "Edit…",
    delete: "Delete",
    delete_title: |name| format!("Delete '{name}'?"),
    delete_about: "It starts no more runs. The runs it started stay. You can't undo this.",
    keep: "Cancel",
    retired: |version| {
        format!(
            "The server no longer has version {version}, so nothing starts. Edit and save the schedule to start the current version."
        )
    },
    gone: "The server no longer has this workflow, so nothing starts. Delete the schedule, or put the workflow back and approve it.",
    newer: |now, newer| {
        format!(
            "It starts version {now}. Version {newer} was approved since. Edit and save the schedule to start that one."
        )
    },
    schedule: "Schedule",
    next: "Next run",
    due: "Any moment now",
    no_next: "None",
    last: "Last run",
    never_run: "None yet",
    show_run: "Show the run",
    workflow: "Workflow",
    version: |title, version| format!("{title}, version {version}"),
    show_workflow: "Show the workflow",
    project: "Project",
    skipped: "Skipped runs",
    missed: "The server or its workflows were off at this time, and it was too late once they were on again.",
    overlap: "The run before it hadn't ended.",
    refused: |detail| format!("It couldn't start. {detail}"),
    show_earlier: "Show the run before",
    input: "Starts with",
};

static KO: Text = Text {
    list: Words {
        loading: "예약을 불러오는 중",
        offline_hint: "다시 연결하고 있어요. 연결되면 예약이 보여요.",
        unread: "예약을 불러오지 못했어요",
        stale: "서버와 연결이 끊겼어요. 마지막으로 받은 상태예요.",
        updating: "새로 불러오는 중…",
        stale_unread: |reason| format!("새로 불러오지 못했어요. {reason}"),
    },
    off: "이 서버에서 워크플로우가 꺼져 있어서 예약한 시간이 되어도 시작하지 않아요.",
    none: "아직 예약이 없어요",
    none_hint: "매일 또는 일정한 간격으로 워크플로우를 시작할 수 있어요.",
    new: "새 예약",
    state: |state| match state {
        ScheduleState::On => "켜짐",
        ScheduleState::Skipped => "지난번 건너뜀",
        ScheduleState::Off => "꺼짐",
        ScheduleState::Retired => "시작할 수 없음",
    },
    pick: "예약을 고르면 다음 실행 시간과 건너뛴 기록이 보여요",
    back: "예약 목록",
    edit: "편집…",
    delete: "삭제",
    delete_title: |name| format!("'{name}' 예약을 삭제할까요?"),
    delete_about: "더는 저절로 시작하지 않아요. 이미 시작한 워크플로우는 그대로 남아요. 되돌릴 수 없어요.",
    keep: "취소",
    retired: |version| {
        format!(
            "이 예약의 버전({version})이 서버에 더 이상 없어서 시작하지 않아요. 예약을 편집해서 저장하면 지금 버전으로 시작해요."
        )
    },
    gone: "서버에 이 워크플로우가 더 이상 없어서 시작하지 않아요. 예약을 삭제하거나 워크플로우를 다시 추가하고 승인하세요.",
    newer: |now, newer| {
        format!(
            "이전 버전({now})으로 시작해요. 그 뒤에 승인한 버전({newer})으로 바꾸려면 예약을 편집해서 저장하세요."
        )
    },
    schedule: "시작 시간",
    next: "다음 실행",
    due: "곧 시작",
    no_next: "없음",
    last: "마지막 실행",
    never_run: "아직 없음",
    show_run: "진행 상황 보기",
    workflow: "워크플로우",
    version: |title, version| format!("{title}, 버전 {version}"),
    show_workflow: "워크플로우 보기",
    project: "프로젝트",
    skipped: "건너뛴 기록",
    missed: "이때 서버나 워크플로우가 꺼져 있었고 다시 켜졌을 때는 너무 늦었어요.",
    overlap: "먼저 시작한 워크플로우가 아직 끝나지 않았어요.",
    refused: |detail| format!("시작할 수 없었어요. {detail}"),
    show_earlier: "먼저 시작한 워크플로우 보기",
    input: "시작할 때 넣는 내용",
};
