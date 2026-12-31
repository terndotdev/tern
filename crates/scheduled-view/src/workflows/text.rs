//! The workflows' text, in English and Korean: the Workflows page, the
//! sidebar's list, and what a step's thread says of its run. `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use jiff::Timestamp;
use tern_core::timestamps::{Ago, Elapsed};
use tern_l10n::Locale;
use tern_protocol::server::ConfirmPublishing;
use tern_protocol::workflow::{WorkflowDecision, WorkflowDecisionOutcome, WorkflowStepKind};
use tern_scheduled::workflows::activity::What;
use tern_scheduled::workflows::names::Names;
use tern_scheduled::workflows::steps::{StepState, Workers};
use tern_scheduled::workflows::{Failure, State};

/// The workflows' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    text(tern_ui::text::locale(cx))
}

/// The workflows' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    match locale {
        Locale::English => &EN,
        Locale::Korean => &KO,
    }
}

pub struct Text {
    pub title: &'static str,
    /// The command that opens the page, and the one that goes back.
    pub palette_open: &'static str,
    pub close: &'static str,
    pub palette_keywords: &'static str,
    /// The button that starts a workflow or leads to the library, and the one that
    /// starts one in a project.
    pub(super) launch: &'static str,
    pub(super) start_here: &'static str,
    /// The field that finds something on the list, and what the list says of it.
    pub(super) search: &'static str,
    pub(super) no_match: &'static str,
    /// While the server has older runs than are here.
    pub(super) searched: &'static str,
    /// What goes on in no project of the thread list.
    pub(super) elsewhere: &'static str,
    /// The runs that ended.
    pub(super) past: &'static str,
    pub(super) schedules: &'static str,
    pub(super) setting_help: &'static str,
    pub(super) setting_unknown: &'static str,
    pub(super) setting_unsupported: &'static str,
    pub(super) setting_offline: &'static str,
    pub(super) setting_section_help: &'static str,
    /// Each a label, what the setting does, and words it is also found by.
    pub(super) setting_agent_limit: [&'static str; 3],
    pub(super) setting_agents_start: [&'static str; 3],
    pub(super) setting_triggers_start: [&'static str; 3],
    pub(super) setting_confirm: [&'static str; 3],
    pub(super) confirms: fn(ConfirmPublishing) -> &'static str,
    pub(super) nothing: &'static str,
    pub(crate) state: fn(State) -> &'static str,
    pub(crate) step_state: fn(StepState) -> &'static str,
    pub(super) step_kind: fn(WorkflowStepKind) -> &'static str,
    pub(super) loading: &'static str,
    pub(super) no_server: &'static str,
    pub(super) unsupported: &'static str,
    pub(super) unsupported_hint: &'static str,
    pub(super) offline: &'static str,
    pub(super) offline_hint: &'static str,
    pub(super) unread: &'static str,
    pub(super) try_again: &'static str,
    pub(super) no_runs: &'static str,
    pub(super) no_runs_hint: &'static str,
    pub(super) no_templates: &'static str,
    pub(super) off: &'static str,
    pub(super) off_hint: &'static str,
    pub(super) off_runs: &'static str,
    pub(super) open_setting: &'static str,
    pub(super) stale: &'static str,
    pub(super) updating: &'static str,
    pub(super) stale_unread: fn(&str) -> String,
    pub(super) load_more: &'static str,
    pub(super) loading_more: &'static str,
    pub(super) more_unread: fn(&str) -> String,
    pub(super) questions_waiting: fn(usize) -> String,
    pub(super) pick_run: &'static str,
    pub(super) back: &'static str,
    pub(super) loading_run: &'static str,
    pub(super) run_unread: fn(&str) -> String,
    pub(super) workflow: &'static str,
    pub(super) subject: &'static str,
    pub(super) current_step: &'static str,
    pub(super) started: &'static str,
    pub(super) updated: &'static str,
    pub(super) ended: &'static str,
    pub(super) resumes: fn(&str) -> String,
    pub(super) retired: &'static str,
    pub(super) steps: &'static str,
    pub(super) no_plan: &'static str,
    /// The tabs beside a flow, and what the one for a step says before one is
    /// picked.
    pub(super) parts: &'static str,
    pub(super) picked_step: &'static str,
    pub(super) overview: &'static str,
    pub(super) pick_step: &'static str,
    /// The buttons under a flow that does not fit.
    pub(super) zoom_whole: &'static str,
    pub(super) zoom_out: &'static str,
    pub(super) zoom_reset: &'static str,
    pub(super) zoom_in: &'static str,
    /// The map over that flow, and what a press on it does.
    pub(super) map: &'static str,
    pub(super) map_moves: &'static str,
    pub(super) kind: &'static str,
    pub(super) model: &'static str,
    pub(super) workers: &'static str,
    /// How many work through a list, and how many of them at once.
    pub(super) workers_line: fn(Workers, Option<u32>) -> String,
    pub(super) up_to: fn(u32) -> String,
    pub(super) took: &'static str,
    pub(super) elapsed: fn(Elapsed) -> String,
    pub(super) attempts: &'static str,
    pub(super) attempt: fn(u32) -> String,
    pub(super) result: &'static str,
    pub(super) activity: &'static str,
    run_started: &'static str,
    run_ended: fn(State) -> &'static str,
    started_again: fn(u32) -> String,
    queued_behind: fn(u32) -> String,
    asked: &'static str,
    chose: fn(&str) -> String,
    /// Who decided: a person, on the client named, or the user's settings.
    decided_on: fn(&str) -> String,
    decided_by_settings: &'static str,
    pub(super) ahead: &'static str,
    pub(super) decision: &'static str,
    pub(super) withdrawn: &'static str,
    pub(super) expired: &'static str,
    pub(super) decided: &'static str,
    pub(super) open_thread: &'static str,
    pub(super) show_all: &'static str,
    pub(super) show_less: &'static str,
    /// The two above for what one step came to, as a screen reader says them.
    pub(super) show_all_of: fn(&str) -> String,
    pub(super) show_less_of: fn(&str) -> String,
    pub(crate) step_here: fn(&str) -> String,
    /// The threads that a run's steps work in, and the button that shows them.
    pub(crate) step_threads: &'static str,
    pub(super) show_threads: &'static str,
    pub(super) hide_threads: &'static str,
    /// The way from a step's thread to its run.
    pub(crate) back_to_run: fn(&str) -> String,
    just_now: &'static str,
    minutes_ago: fn(i64) -> String,
    hours_ago: fn(i64) -> String,
    days_ago: fn(i64) -> String,
}

impl Text {
    /// How long ago `at` was. `None` when it is no time tern can read.
    pub(super) fn ago(&self, at: &str) -> Option<String> {
        let at = at.parse::<Timestamp>().ok()?;
        Some(match Ago::between(at, Timestamp::now()) {
            Ago::Now => self.just_now.to_owned(),
            Ago::Minutes(count) => (self.minutes_ago)(count),
            Ago::Hours(count) => (self.hours_ago)(count),
            Ago::Days(count) => (self.days_ago)(count),
        })
    }

    /// What went wrong, in the server's own words where it has some.
    pub(super) fn failure(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline | Failure::Unanswered => self.offline.to_owned(),
            Failure::Refused(refusal) => refusal.message.clone(),
            Failure::Failed(reason) => reason.clone(),
        }
    }

    /// Why a setting was not saved, in a sentence.
    pub(super) fn not_saved(&self, failure: &Failure) -> String {
        match failure {
            Failure::Offline | Failure::Unanswered => self.setting_offline.to_owned(),
            Failure::Refused(refusal) => refusal.message.clone(),
            Failure::Failed(reason) => reason.clone(),
        }
    }

    /// How a question ended: the choice, or that there was none.
    pub(super) fn decision_line(&self, decision: &WorkflowDecision, names: Names) -> String {
        match decision.outcome {
            WorkflowDecisionOutcome::Answered => decision
                .choice
                .as_deref()
                .map_or(self.decided.into(), |choice| names.choice(choice))
                .into_owned(),
            WorkflowDecisionOutcome::Withdrawn => self.withdrawn.to_owned(),
            WorkflowDecisionOutcome::Expired => self.expired.to_owned(),
            WorkflowDecisionOutcome::Unknown => self.decided.to_owned(),
        }
    }

    /// Who decided a question, where that is known.
    pub(super) fn decided_by(&self, decision: &WorkflowDecision) -> Option<String> {
        match &decision.by {
            _ if decision.automatic => Some(self.decided_by_settings.to_owned()),
            Some(client) => Some((self.decided_on)(client)),
            None => None,
        }
    }

    /// What happened to a step, beside its name, or to the run.
    pub(super) fn happened(&self, what: &What, names: Names) -> String {
        match what {
            What::RunStarted => self.run_started.to_owned(),
            What::RunEnded(state) => (self.run_ended)(*state).to_owned(),
            What::Queued { ahead: 0 } => (self.step_state)(StepState::Queued).to_owned(),
            What::Queued { ahead } => (self.queued_behind)(*ahead),
            What::Started { attempt: 0 | 1 } => self.started.to_owned(),
            What::Started { attempt } => (self.started_again)(*attempt),
            What::Asked => self.asked.to_owned(),
            What::Decided(decision) => match &decision.choice {
                Some(choice) if decision.outcome == WorkflowDecisionOutcome::Answered => {
                    (self.chose)(&names.choice(choice))
                }
                _ => self.decision_line(decision, names),
            },
            What::Completed => (self.step_state)(StepState::Completed).to_owned(),
            What::Failed => (self.step_state)(StepState::Failed).to_owned(),
            What::Interrupted => (self.step_state)(StepState::Interrupted).to_owned(),
        }
    }
}

static EN: Text = Text {
    title: "Workflows",
    palette_open: "Open Workflows",
    close: "Close Workflows",
    palette_keywords: "workflow workflows run runs step steps agents automation needs review",
    launch: "Start and manage workflows",
    start_here: "Start in this project",
    search: "Search",
    no_match: "No workflow matches.",
    searched: "Only the workflows loaded so far were searched.",
    elsewhere: "Other",
    past: "Ended",
    schedules: "Schedules",
    setting_help: "Run several agents step by step and decide yourself where it counts. While this is off, runs that haven't ended wait until it's on again.",
    setting_unknown: "Shown once the server sends its settings.",
    setting_unsupported: "Update the server to use this setting.",
    setting_offline: "The server isn't connected. Try again once it is.",
    setting_section_help: "Choose how many agents work at once and how far publishing workflows run on their own",
    setting_agent_limit: [
        "Agents working at once",
        "Up to 20, 2 by default. More agents reach your usage limits sooner and keep the computer busier. Threads you start don't count.",
        "workflow agent limit number parallel concurrent simultaneous usage",
    ],
    setting_agents_start: [
        "Allow agent publishing",
        "Agents can start and resume approved workflows that push or open pull requests, within their own thread's permissions.",
        "workflow agent autonomy automatic publish push pull request permission",
    ],
    setting_triggers_start: [
        "Scheduled & GitHub publishing",
        "Approved publishing workflows also start on a schedule or from GitHub issues and pull requests. Agents may push while you're away.",
        "workflow schedule trigger github autonomy automatic publish push pull request",
    ],
    setting_confirm: [
        "Confirm pull requests",
        "Review pull requests before they are opened or updated. Ones published automatically are marked in the run.",
        "workflow autonomy automatic publish draft pull request approval ask",
    ],
    confirms: |confirm| match confirm {
        ConfirmPublishing::Always => "Every time",
        ConfirmPublishing::ExceptDrafts => "Except drafts",
        ConfirmPublishing::Never => "Never",
    },
    nothing: "Nothing is running.",
    state: |state| match state {
        State::NeedsYou => "Needs review",
        State::Working => "Working",
        State::Queued => "Queued",
        State::Waiting => "Waiting",
        State::Paused => "Paused",
        State::Completed => "Done",
        State::Stopped => "Stopped",
        State::Skipped => "Skipped",
        State::Cancelled => "Cancelled",
        State::Unknown => "Unknown",
    },
    step_state: |state| match state {
        StepState::Pending => "Not started",
        StepState::Queued => "Queued",
        StepState::Paused => "Paused",
        StepState::Working => "Working",
        StepState::Waiting => "Waiting",
        StepState::NeedsYou => "Needs review",
        StepState::Completed => "Done",
        StepState::Failed => "Failed",
        StepState::Interrupted => "Interrupted",
        StepState::Ended => "Stopped",
        StepState::NeverRan => "Didn't run",
        StepState::Unknown => "Unknown",
    },
    step_kind: |kind| match kind {
        WorkflowStepKind::Step => "Server task",
        WorkflowStepKind::Wait => "Signal",
        WorkflowStepKind::Agent => "Agent",
        WorkflowStepKind::Ask => "Question",
        WorkflowStepKind::Sleep => "Timer",
        WorkflowStepKind::Queue => "Queue",
        WorkflowStepKind::Unknown => "Unknown",
    },
    loading: "Loading workflow runs",
    no_server: "Connect to a server to see its workflows.",
    unsupported: "This server can't run workflows",
    unsupported_hint: "Update the server or connect to another one.",
    offline: "Not connected to the server",
    offline_hint: "tern keeps trying to connect. The runs show once the server is back.",
    unread: "Couldn't load the workflow runs",
    try_again: "Try again",
    no_runs: "No workflow runs yet",
    no_runs_hint: "A workflow runs agents step by step and asks you when it needs a decision. Runs show here.",
    no_templates: "This server has no workflows yet",
    off: "Workflows are off on this server",
    off_hint: "Turn them on in Settings > Labs.",
    off_runs: "Workflows are off on this server. Runs that haven't ended wait until they're on again.",
    open_setting: "Open Settings",
    stale: "Not connected to the server. These are the runs as they were last.",
    updating: "Updating the runs…",
    stale_unread: |reason| format!("Couldn't update the runs. {reason}"),
    load_more: "Load more",
    loading_more: "Loading more",
    more_unread: |reason| format!("Couldn't load more. {reason}"),
    questions_waiting: |count| match count {
        1 => "1 question waiting".into(),
        count => format!("{count} questions waiting"),
    },
    pick_run: "Pick a run to see its steps",
    back: "All runs",
    loading_run: "Loading the run",
    run_unread: |reason| format!("Couldn't load the run. {reason}"),
    workflow: "Workflow",
    subject: "About",
    current_step: "Current step",
    started: "Started",
    updated: "Last update",
    ended: "Ended",
    resumes: |when| format!("It goes on by itself {when}."),
    retired: "This server no longer has this version of the workflow, so the run can't go on. It can once the server runs a tern that has it.",
    steps: "Steps",
    no_plan: "The server no longer has this run's plan, so steps that haven't started don't show.",
    parts: "Details",
    picked_step: "Step",
    overview: "Overview",
    pick_step: "Pick a step to see its details.",
    zoom_whole: "Fit to view",
    zoom_out: "Zoom out",
    zoom_reset: "Actual size",
    zoom_in: "Zoom in",
    map: "Minimap",
    map_moves: "Click or drag to move there",
    kind: "Type",
    model: "Model",
    workers: "Workers",
    workers_line: |workers, at_once| {
        let count = match workers {
            Workers::UpTo(most) => {
                format!("Up to {most}. The steps before decide how many.")
            }
            Workers::InAll(count) => format!("{count} in all."),
        };
        match at_once {
            Some(at_once) => format!("{count} At most {at_once} work at a time."),
            None => count,
        }
    },
    up_to: |most| format!("Up to {most}"),
    took: "Duration",
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}s"),
        Elapsed::Minutes(minutes) => format!("{minutes}m"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}h {minutes}m"),
    },
    attempts: "Attempts",
    attempt: |attempt| format!("Attempt {attempt}"),
    result: "Result",
    activity: "Activity",
    run_started: "Run started",
    run_ended: |state| match state {
        State::Completed => "Run done",
        State::Stopped => "Run stopped",
        State::Skipped => "Run skipped",
        State::Cancelled => "Run cancelled",
        _ => "Run ended",
    },
    started_again: |attempt| format!("Started again, attempt {attempt}"),
    queued_behind: |ahead| format!("Queued, {ahead} ahead"),
    asked: "Asked for an answer",
    chose: |choice| format!("Decision: {choice}"),
    decided_on: |client| format!("Decided on {client}"),
    decided_by_settings: "Your settings allow it, so nobody was asked",
    ahead: "Ahead in the queue",
    decision: "Decision",
    withdrawn: "Closed without an answer",
    expired: "Ran out of time",
    decided: "Decided",
    open_thread: "Open thread",
    show_all: "Show all",
    show_less: "Show less",
    show_all_of: |step| format!("Show all of {step}"),
    show_less_of: |step| format!("Show less of {step}"),
    step_here: |step| format!("Step {step}"),
    step_threads: "Step threads",
    show_threads: "Show step threads",
    hide_threads: "Hide step threads",
    back_to_run: |run| format!("Go to the workflow {run}"),
    just_now: "just now",
    minutes_ago: |count| format!("{count}m ago"),
    hours_ago: |count| format!("{count}h ago"),
    days_ago: |count| format!("{count}d ago"),
};

static KO: Text = Text {
    title: "워크플로우",
    palette_open: "워크플로우 열기",
    close: "워크플로우 닫기",
    palette_keywords: "워크플로우 현황 실행 단계 에이전트 확인 필요 workflow workflows runs",
    launch: "워크플로우 시작과 관리",
    start_here: "이 프로젝트에서 시작",
    search: "검색",
    no_match: "일치하는 워크플로우가 없어요.",
    searched: "지금까지 불러온 워크플로우에서만 찾았어요.",
    elsewhere: "그 외",
    past: "완료됨",
    schedules: "예약",
    setting_help: "여러 에이전트에게 일을 단계별로 맡기고 중요한 결정은 직접 해요. 꺼 두면 끝나지 않은 워크플로우는 다시 켤 때까지 기다려요.",
    setting_unknown: "서버에서 설정을 받으면 표시돼요.",
    setting_unsupported: "서버를 업데이트하면 이 설정을 사용할 수 있어요.",
    setting_offline: "서버와 연결이 끊겼어요. 다시 연결되면 시도하세요.",
    setting_section_help: "동시에 일하는 에이전트 수와 게시 워크플로우를 자동으로 실행할 범위를 정해요",
    setting_agent_limit: [
        "동시에 일하는 에이전트 수",
        "최대 20개, 기본값은 2개예요. 늘리면 사용량 한도에 더 빨리 닿고 컴퓨터도 바빠져요. 직접 시작한 스레드는 제외돼요.",
        "워크플로우 에이전트 동시 병렬 개수 제한 한도 사용량 workflow agent limit parallel concurrent",
    ],
    setting_agents_start: [
        "에이전트 게시 허용",
        "승인된 워크플로우 중 푸시하거나 풀 리퀘스트를 여는 작업도 에이전트가 시작하고 재개할 수 있어요. 자기 스레드의 권한을 넘지는 못해요.",
        "워크플로우 에이전트 자율 자동 게시 푸시 풀 리퀘스트 권한 workflow agent autonomy publish",
    ],
    setting_triggers_start: [
        "예약과 GitHub 게시 허용",
        "승인된 게시 워크플로우를 예약이나 GitHub 이슈, 풀 리퀘스트로 자동 시작해요. 자리를 비운 사이에도 푸시될 수 있어요.",
        "워크플로우 예약 일정 트리거 자율 자동 게시 푸시 풀 리퀘스트 workflow schedule github autonomy publish",
    ],
    setting_confirm: [
        "풀 리퀘스트 확인",
        "풀 리퀘스트를 열거나 업데이트하기 전에 내용을 확인해요. 확인 없이 게시한 항목은 진행 상황에 표시돼요.",
        "워크플로우 자율 자동 게시 초안 풀 리퀘스트 승인 확인 workflow autonomy publish draft",
    ],
    confirms: |confirm| match confirm {
        ConfirmPublishing::Always => "매번 확인",
        ConfirmPublishing::ExceptDrafts => "초안은 확인 안 함",
        ConfirmPublishing::Never => "확인 안 함",
    },
    nothing: "진행 중인 워크플로우가 없어요.",
    state: |state| match state {
        State::NeedsYou => "확인 필요",
        State::Working => "작업 중",
        State::Queued => "순서 대기 중",
        State::Waiting => "대기 중",
        State::Paused => "일시 중지",
        State::Completed => "완료",
        State::Stopped => "중지됨",
        State::Skipped => "건너뜀",
        State::Cancelled => "취소됨",
        State::Unknown => "상태 모름",
    },
    step_state: |state| match state {
        StepState::Pending => "시작 전",
        StepState::Queued => "순서 대기 중",
        StepState::Paused => "일시 중지",
        StepState::Working => "작업 중",
        StepState::Waiting => "대기 중",
        StepState::NeedsYou => "확인 필요",
        StepState::Completed => "완료",
        StepState::Failed => "실패",
        StepState::Interrupted => "중단됨",
        StepState::Ended => "중지됨",
        StepState::NeverRan => "실행 안 함",
        StepState::Unknown => "상태 모름",
    },
    step_kind: |kind| match kind {
        WorkflowStepKind::Step => "서버 작업",
        WorkflowStepKind::Wait => "조건 대기",
        WorkflowStepKind::Agent => "에이전트",
        WorkflowStepKind::Ask => "질문",
        WorkflowStepKind::Sleep => "시간 대기",
        WorkflowStepKind::Queue => "순서 대기",
        WorkflowStepKind::Unknown => "알 수 없음",
    },
    loading: "워크플로우를 불러오는 중",
    no_server: "서버에 연결하면 워크플로우가 보여요.",
    unsupported: "이 서버는 워크플로우를 지원하지 않아요",
    unsupported_hint: "서버를 업데이트하거나 다른 서버에 연결해 주세요.",
    offline: "서버와 연결이 끊겼어요",
    offline_hint: "다시 연결하고 있어요. 연결되면 워크플로우가 보여요.",
    unread: "워크플로우를 불러오지 못했어요",
    try_again: "다시 시도",
    no_runs: "아직 실행한 워크플로우가 없어요",
    no_runs_hint: "워크플로우는 일을 단계별로 진행하고 결정이 필요할 때 물어봐요. 실행하면 여기에 보여요.",
    no_templates: "이 서버에는 아직 워크플로우가 없어요",
    off: "이 서버에서 워크플로우가 꺼져 있어요",
    off_hint: "설정의 실험실에서 켤 수 있어요.",
    off_runs: "이 서버에서 워크플로우가 꺼져 있어요. 끝나지 않은 워크플로우는 다시 켤 때까지 기다려요.",
    open_setting: "설정 열기",
    stale: "서버와 연결이 끊겼어요. 마지막으로 받은 상태예요.",
    updating: "새로 불러오는 중…",
    stale_unread: |reason| format!("새로 불러오지 못했어요. {reason}"),
    load_more: "더 불러오기",
    loading_more: "더 불러오는 중",
    more_unread: |reason| format!("더 불러오지 못했어요. {reason}"),
    questions_waiting: |count| format!("질문 {count}개 대기 중"),
    pick_run: "워크플로우를 고르면 단계가 보여요",
    back: "워크플로우 현황",
    loading_run: "워크플로우를 불러오는 중",
    run_unread: |reason| format!("워크플로우를 불러오지 못했어요. {reason}"),
    workflow: "워크플로우",
    subject: "대상",
    current_step: "현재 단계",
    started: "시작",
    updated: "마지막 업데이트",
    ended: "종료",
    resumes: |when| format!("{when}에 자동으로 다시 진행해요."),
    retired: "이 서버에 이 버전의 워크플로우가 없어서 더 진행할 수 없어요. 이 버전이 있는 tern으로 서버를 실행하면 이어서 진행해요.",
    steps: "단계",
    no_plan: "서버에 이 워크플로우의 계획이 없어서 시작하지 않은 단계는 보이지 않아요.",
    parts: "자세한 내용",
    picked_step: "선택한 단계",
    overview: "개요",
    pick_step: "단계를 고르면 자세한 내용이 보여요.",
    zoom_whole: "전체 보기",
    zoom_out: "축소",
    zoom_reset: "원래 크기로",
    zoom_in: "확대",
    map: "미니맵",
    map_moves: "클릭하거나 드래그하면 그 위치로 이동해요",
    kind: "종류",
    model: "모델",
    workers: "워커",
    workers_line: |workers, at_once| {
        let count = match workers {
            Workers::UpTo(most) => format!("최대 {most}개예요. 앞 단계의 결과에 따라 정해져요."),
            Workers::InAll(count) => format!("모두 {count}개예요."),
        };
        match at_once {
            Some(at_once) => format!("{count} 한 번에 {at_once}개까지 작업해요."),
            None => count,
        }
    },
    up_to: |most| format!("최대 {most}개"),
    took: "소요 시간",
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}초"),
        Elapsed::Minutes(minutes) => format!("{minutes}분"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}시간 {minutes}분"),
    },
    attempts: "시도 횟수",
    attempt: |attempt| format!("{attempt}번째 시도"),
    result: "결과",
    activity: "활동",
    run_started: "워크플로우 시작",
    run_ended: |state| match state {
        State::Completed => "워크플로우 완료",
        State::Stopped => "워크플로우 중지됨",
        State::Skipped => "워크플로우 건너뜀",
        State::Cancelled => "워크플로우 취소됨",
        _ => "워크플로우 종료",
    },
    started_again: |attempt| format!("다시 시작, {attempt}번째 시도"),
    queued_behind: |ahead| format!("순서 대기 중, 앞에 {ahead}개"),
    asked: "답변 요청",
    chose: |choice| format!("결정: {choice}"),
    decided_on: |client| format!("{client}에서 결정했어요"),
    decided_by_settings: "설정에 따라 묻지 않고 진행했어요",
    ahead: "앞선 작업",
    decision: "결정",
    withdrawn: "답 없이 닫음",
    expired: "기한이 지남",
    decided: "결정됨",
    open_thread: "스레드 열기",
    show_all: "모두 보기",
    show_less: "접기",
    show_all_of: |step| format!("{step} 결과 모두 보기"),
    show_less_of: |step| format!("{step} 결과 접기"),
    step_here: |step| format!("{step} 단계"),
    step_threads: "단계별 스레드",
    show_threads: "단계별 스레드 보기",
    hide_threads: "단계별 스레드 숨기기",
    back_to_run: |run| format!("{run} 워크플로우로 이동"),
    just_now: "방금",
    minutes_ago: |count| format!("{count}분 전"),
    hours_ago: |count| format!("{count}시간 전"),
    days_ago: |count| format!("{count}일 전"),
};
