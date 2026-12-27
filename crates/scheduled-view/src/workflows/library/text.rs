//! The library's text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_protocol::server::ConfirmPublishing;
use tern_protocol::workflow::{WorkflowDefinitionMark, WorkflowStartKind};
use tern_scheduled::workflows::Failure;
use tern_scheduled::workflows::state::library::DefinitionState;

use super::super::list::Words;

pub(in crate::workflows) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(in crate::workflows) struct Text {
    // The list.
    pub list: Words,
    pub off: &'static str,
    pub yours: &'static str,
    pub refresh: &'static str,
    pub built_in: &'static str,
    /// Where definitions come from, while there are none.
    pub none: &'static str,
    pub state: fn(DefinitionState) -> &'static str,
    pub pick: &'static str,
    pub back: &'static str,
    // The open workflow.
    pub loading_open: &'static str,
    pub open_unread: fn(&str) -> String,
    pub gone: &'static str,
    pub gone_hint: &'static str,
    pub needs_project: &'static str,
    pub name: &'static str,
    pub saved: &'static str,
    pub approved: &'static str,
    pub version: fn(u32) -> String,
    by_agent: &'static str,
    pub by_hand: &'static str,
    pub starts: &'static str,
    by_you: &'static str,
    by_schedule: &'static str,
    by_github: &'static str,
    pub start: &'static str,
    pub schedule: &'static str,
    // What keeps it from being used as its file has it.
    pub invalid: &'static str,
    pub missing: &'static str,
    pub still_used: fn(u32) -> String,
    // The approval.
    pub review: &'static str,
    pub review_about: &'static str,
    pub review_change: &'static str,
    pub review_change_about: fn(u32) -> String,
    pub hash: &'static str,
    pub approve: &'static str,
    pub approve_offline: &'static str,
    pub outdated: &'static str,
    pub outdated_refused: &'static str,
    pub outdated_hint: &'static str,
    pub show_latest: &'static str,
    // What agents may do.
    pub permissions: &'static str,
    pub no_agents: &'static str,
    pub mode_later: &'static str,
    pub in_worktree: &'static str,
    pub in_project: &'static str,
    /// What an agent's step may do that can publish something.
    pub publishes: &'static str,
    /// When the server itself publishes a pull request, as the user has it.
    pub publishes_confirmed: fn(ConfirmPublishing) -> &'static str,
    pub for_steps: fn(&str) -> String,
    // Which content shows.
    pub sides: &'static str,
    pub draft_side: &'static str,
    pub approved_side: &'static str,
    // What a start gives it.
    pub inputs: &'static str,
    pub roles: &'static str,
    pub optional: &'static str,
    pub project_model: &'static str,
    pub picked_at_start: &'static str,
    // A step.
    pub you_decide: &'static str,
    pub choice_count: fn(usize) -> String,
    pub only_reads: &'static str,
    pub role: &'static str,
    pub access: &'static str,
    pub place: &'static str,
    pub worktree: fn(&str) -> String,
    pub own_worktrees: &'static str,
    pub publishing: &'static str,
    pub question: &'static str,
    pub choices: &'static str,
    pub next: &'static str,
    pub otherwise: &'static str,
    pub ends: &'static str,
    pub prompt: &'static str,
    // The whole file.
    pub show_json: &'static str,
    pub hide_json: &'static str,
    // Deleting it.
    pub delete: &'static str,
    pub delete_title: fn(&str) -> String,
    pub delete_about: &'static str,
    pub delete_ok: &'static str,
    pub keep: &'static str,
    not_found: &'static str,
}

impl Text {
    /// Who did something: the client a person did it with, or an agent.
    pub fn who<'a>(&'a self, mark: &'a WorkflowDefinitionMark) -> Option<&'a str> {
        match (&mark.by, &mark.thread_id) {
            (_, Some(_)) => Some(self.by_agent),
            (by, None) => by.as_deref(),
        }
    }

    pub fn start(&self, start: WorkflowStartKind) -> Option<&'static str> {
        match start {
            WorkflowStartKind::Manual => Some(self.by_you),
            WorkflowStartKind::Schedule => Some(self.by_schedule),
            WorkflowStartKind::Github => Some(self.by_github),
            WorkflowStartKind::Unknown => None,
        }
    }

    /// What the server says of a refusal, in the user's language where it only
    /// has one meaning here.
    pub fn refused(&self, failure: &Failure) -> Option<&'static str> {
        use tern_protocol::workflow::WorkflowErrorReason::NotFound;
        (failure.refusal() == Some(NotFound)).then_some(self.not_found)
    }
}

pub(super) static EN: Text = Text {
    list: Words {
        loading: "Loading the workflows",
        offline_hint: "tern keeps trying to connect. The workflows show once the server is back.",
        unread: "Couldn't load the workflows",
        stale: "Not connected to the server. These are the workflows as they were last.",
        updating: "Updating the workflows…",
        stale_unread: |reason| format!("Couldn't update the workflows. {reason}"),
    },
    off: "Workflows are off on this server, so none can start.",
    yours: "Your workflows",
    refresh: "Refresh",
    built_in: "Built in",
    none: "Put a workflow's JSON file in the server's `userdata/workflows` folder and it shows here. It can run once you approve it.",
    state: |state| match state {
        DefinitionState::Draft => "Draft",
        DefinitionState::Approved => "Approved",
        DefinitionState::Changed => "Changed",
        DefinitionState::Invalid => "Has an error",
        DefinitionState::Missing => "File missing",
        DefinitionState::Unknown => "Unknown",
    },
    pick: "Pick a workflow to see its steps",
    back: "All workflows",
    loading_open: "Loading the workflow",
    open_unread: |reason| format!("Couldn't load the workflow. {reason}"),
    gone: "This workflow was deleted",
    gone_hint: "Runs it started go on.",
    needs_project: "Its steps show once the server has a project and an agent to use.",
    name: "Name",
    saved: "Last saved",
    approved: "Approved",
    version: |version| format!("Version {version}"),
    by_agent: "an agent",
    by_hand: "File edited by hand",
    starts: "How it starts",
    by_you: "Manual",
    by_schedule: "Schedule",
    by_github: "GitHub",
    start: "Start…",
    schedule: "Schedule…",
    invalid: "No run can follow this file. Fix it, then refresh the list.",
    missing: "The file of this workflow is gone.",
    still_used: |version| format!("Version {version}, which you approved, is still in use."),
    review: "Review it before you approve",
    review_about: "Check the steps, what each may do and its instructions. Once you approve, runs can start from exactly this content.",
    review_change: "Changed since you approved it",
    review_change_about: |version| {
        format!("Runs start from version {version} until you approve the change.")
    },
    hash: "Content hash",
    approve: "Approve",
    approve_offline: "Not connected to the server. You can approve once it's back.",
    outdated: "This workflow changed while you read it",
    outdated_refused: "It wasn't approved. Read the latest content, then approve it again.",
    outdated_hint: "What you see is no longer what the file has, so it can't be approved. Read the latest content.",
    show_latest: "Show the latest",
    permissions: "What its agents may do",
    no_agents: "No step uses an agent.",
    mode_later: "Decided during the run",
    in_worktree: "In a worktree of its own",
    in_project: "In the project's own folder",
    publishes: "May push or post without asking you",
    publishes_confirmed: |confirm| match confirm {
        ConfirmPublishing::Always => "Posts what you confirm",
        ConfirmPublishing::ExceptDrafts => {
            "Posts drafts without asking, and the rest once you confirm"
        }
        ConfirmPublishing::Never => "Posts without asking you, as your settings allow",
    },
    for_steps: |steps| format!("Steps: {steps}"),
    sides: "Content",
    draft_side: "File now",
    approved_side: "Approved version",
    inputs: "What a start needs",
    roles: "Agents",
    optional: "Optional",
    project_model: "The project's default model",
    picked_at_start: "You pick it when you start",
    you_decide: "You decide",
    choice_count: |count| match count {
        1 => "1 choice".into(),
        count => format!("{count} choices"),
    },
    only_reads: "Only reads",
    role: "Role",
    access: "Access",
    place: "Works in",
    worktree: |name| format!("The run's worktree `{name}`"),
    own_worktrees: "A worktree for each worker",
    publishing: "Publishing",
    question: "Question",
    choices: "Choices",
    next: "Next",
    otherwise: "Otherwise",
    ends: "The run ends",
    prompt: "Instructions",
    show_json: "Show the JSON",
    hide_json: "Hide the JSON",
    delete: "Delete",
    delete_title: |name| format!("Delete ‘{name}’?"),
    delete_about: "Its file and every approval go, and nothing starts from it again. Runs it started go on. You can't undo this.",
    delete_ok: "Delete",
    keep: "Cancel",
    not_found: "The server no longer has this workflow.",
};

pub(super) static KO: Text = Text {
    list: Words {
        loading: "워크플로우를 불러오는 중",
        offline_hint: "다시 연결하고 있어요. 연결되면 워크플로우가 보여요.",
        unread: "워크플로우를 불러오지 못했어요",
        stale: "서버와 연결이 끊겼어요. 마지막으로 받은 상태예요.",
        updating: "새로 불러오는 중…",
        stale_unread: |reason| format!("새로 불러오지 못했어요. {reason}"),
    },
    off: "이 서버에서 워크플로우가 꺼져 있어서 시작할 수 없어요.",
    yours: "내 워크플로우",
    refresh: "새로고침",
    built_in: "기본 제공",
    none: "서버의 `userdata/workflows` 폴더에 워크플로우 JSON 파일을 넣으면 여기에 보여요. 승인하면 실행할 수 있어요.",
    state: |state| match state {
        DefinitionState::Draft => "초안",
        DefinitionState::Approved => "승인됨",
        DefinitionState::Changed => "변경됨",
        DefinitionState::Invalid => "오류 있음",
        DefinitionState::Missing => "파일 없음",
        DefinitionState::Unknown => "알 수 없음",
    },
    pick: "워크플로우를 고르면 단계가 보여요",
    back: "워크플로우 목록",
    loading_open: "워크플로우를 불러오는 중",
    open_unread: |reason| format!("워크플로우를 불러오지 못했어요. {reason}"),
    gone: "삭제된 워크플로우예요",
    gone_hint: "이미 시작한 워크플로우는 계속 진행돼요.",
    needs_project: "서버에 프로젝트와 사용할 에이전트가 있으면 단계가 보여요.",
    name: "이름",
    saved: "마지막 저장",
    approved: "승인",
    version: |version| format!("버전 {version}"),
    by_agent: "에이전트",
    by_hand: "파일을 직접 수정함",
    starts: "시작 방법",
    by_you: "직접 시작",
    by_schedule: "일정",
    by_github: "GitHub",
    start: "시작…",
    schedule: "일정 만들기…",
    invalid: "이 파일로는 실행할 수 없어요. 파일을 고친 뒤 목록을 새로고침하세요.",
    missing: "이 워크플로우의 파일이 없어졌어요.",
    still_used: |version| format!("승인한 버전({version})은 계속 사용할 수 있어요."),
    review: "내용을 확인하고 승인하세요",
    review_about: "단계마다 할 수 있는 일과 지시문을 확인하세요. 승인하면 지금 보는 내용 그대로만 실행할 수 있어요.",
    review_change: "승인한 뒤에 내용이 바뀌었어요",
    review_change_about: |version| {
        format!("바뀐 내용을 승인하기 전에는 이전 버전({version})으로 실행돼요.")
    },
    hash: "내용 해시",
    approve: "승인",
    approve_offline: "서버와 연결이 끊겼어요. 다시 연결되면 승인할 수 있어요.",
    outdated: "보는 동안 워크플로우가 바뀌었어요",
    outdated_refused: "승인하지 않았어요. 최신 내용을 확인하고 다시 승인하세요.",
    outdated_hint: "지금 보이는 내용은 파일과 달라서 승인할 수 없어요. 최신 내용을 확인하세요.",
    show_latest: "최신 내용 보기",
    permissions: "에이전트 권한",
    no_agents: "에이전트를 사용하는 단계가 없어요.",
    mode_later: "진행 중에 정해짐",
    in_worktree: "따로 만든 워크트리에서 작업해요",
    in_project: "프로젝트 폴더에서 바로 작업해요",
    publishes: "묻지 않고 푸시하거나 외부에 게시할 수 있어요",
    publishes_confirmed: |confirm| match confirm {
        ConfirmPublishing::Always => "확인한 내용만 게시해요",
        ConfirmPublishing::ExceptDrafts => "초안은 묻지 않고, 나머지는 확인한 내용만 게시해요",
        ConfirmPublishing::Never => "설정에 따라 묻지 않고 게시해요",
    },
    for_steps: |steps| format!("단계: {steps}"),
    sides: "보여 줄 내용",
    draft_side: "현재 파일",
    approved_side: "승인한 버전",
    inputs: "시작할 때 필요한 내용",
    roles: "담당 에이전트",
    optional: "선택 사항",
    project_model: "프로젝트 기본 모델",
    picked_at_start: "시작할 때 선택",
    you_decide: "직접 결정",
    choice_count: |count| format!("선택지 {count}개"),
    only_reads: "읽기만 해요",
    role: "역할",
    access: "권한",
    place: "작업 위치",
    worktree: |name| format!("이 워크플로우의 워크트리 `{name}`"),
    own_worktrees: "워커마다 따로 만든 워크트리",
    publishing: "외부 게시",
    question: "질문",
    choices: "선택지",
    next: "다음 단계",
    otherwise: "그 외",
    ends: "워크플로우 종료",
    prompt: "지시문",
    show_json: "JSON 보기",
    hide_json: "JSON 숨기기",
    delete: "삭제",
    delete_title: |name| format!("‘{name}’ 워크플로우를 삭제할까요?"),
    delete_about: "파일과 승인 기록이 모두 지워지고 더는 실행할 수 없어요. 이미 시작한 워크플로우는 계속 진행돼요. 되돌릴 수 없어요.",
    delete_ok: "삭제",
    keep: "취소",
    not_found: "서버에 이 워크플로우가 더 이상 없어요.",
};
