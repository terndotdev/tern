//! The thread panel's text, in English and Korean. `docs/l10n.md` governs
//! how it reads.

use gpui_kit::App;
use tern_core::timestamps::Elapsed;
use tern_protocol::thread::SubagentStatus;

/// The thread panel's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub struct Text {
    pub thread_panel: &'static str,
    pub thread_panel_title: &'static str,
    pub pin_thread_panel: &'static str,
    pub unpin_thread_panel: &'static str,
    pub choose_thread_sections: &'static str,
    pub reset_thread_sections: &'static str,
    pub thread_panel_empty: &'static str,
    pub section_resources: &'static str,
    pub memory: &'static str,
    pub shared: &'static str,
    pub shared_threads: fn(usize) -> String,
    pub section_workspace: &'static str,
    pub section_git: &'static str,
    pub section_automations: &'static str,
    pub section_agents: &'static str,
    pub section_tasks: &'static str,
    pub usage_limits: &'static str,
    pub section_context: &'static str,
    pub tasks_done: fn(usize, usize) -> String,

    // The agents section and a subagent's tab.
    /// A subagent with no name.
    pub subagent: &'static str,
    pub subagent_status: fn(SubagentStatus) -> &'static str,
    /// How long a subagent worked.
    pub elapsed: fn(Elapsed) -> String,
    pub agents_running: fn(usize) -> String,
    pub agents_failed: fn(usize) -> String,
    pub previous_agents: &'static str,
    pub show_more_agents: fn(usize) -> String,
    pub stop_subagent: &'static str,
    pub open_subagent_in_main_view: &'static str,
    pub close_subagent: &'static str,
}

static EN: Text = Text {
    thread_panel: "Thread Panel",
    thread_panel_title: "Thread",
    pin_thread_panel: "Keep beside the conversation",
    unpin_thread_panel: "Unpin",
    choose_thread_sections: "Choose what to show",
    reset_thread_sections: "Reset to Default",
    thread_panel_empty: "Nothing to show here.",
    section_workspace: "Workspace",
    section_resources: "Resources",
    memory: "Memory",
    shared: "shared",
    shared_threads: |count| {
        if count == 1 {
            "Shared Codex process used by 1 thread".to_owned()
        } else {
            format!("Shared Codex process used by {count} threads")
        }
    },
    section_git: "Git",
    section_automations: "Automations",
    section_agents: "Lineage",
    section_tasks: "Tasks",
    usage_limits: "Usage Limits",
    section_context: "Context",
    tasks_done: |done, total| format!("{done}/{total}"),

    subagent: "Subagent",
    subagent_status: |status| match status {
        SubagentStatus::Idle => "Idle",
        SubagentStatus::Pending => "Pending",
        SubagentStatus::Running => "Running",
        SubagentStatus::Waiting => "Waiting",
        SubagentStatus::Completed => "Completed",
        SubagentStatus::Failed => "Failed",
        SubagentStatus::Cancelled => "Cancelled",
        SubagentStatus::Interrupted => "Stopped",
        SubagentStatus::Unknown => "Unknown",
    },
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}s"),
        Elapsed::Minutes(minutes) => format!("{minutes}m"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}h {minutes}m"),
    },
    agents_running: |running| format!("{running} running"),
    agents_failed: |failed| format!("{failed} failed"),
    previous_agents: "Subagents",
    show_more_agents: |count| format!("Show {count} more"),
    stop_subagent: "Stop subagent",
    open_subagent_in_main_view: "Open in main view",
    close_subagent: "Close subagent",
};

static KO: Text = Text {
    thread_panel: "스레드 패널",
    thread_panel_title: "스레드",
    pin_thread_panel: "대화 옆에 고정",
    unpin_thread_panel: "고정 해제",
    choose_thread_sections: "보일 항목 선택",
    reset_thread_sections: "기본값으로 되돌리기",
    thread_panel_empty: "보여 줄 항목이 없어요.",
    section_workspace: "작업 공간",
    section_resources: "리소스",
    memory: "메모리",
    shared: "공유",
    shared_threads: |count| format!("스레드 {count}개가 사용하는 Codex 공유 프로세스"),

    section_git: "Git",
    section_automations: "자동화",
    section_agents: "에이전트",
    section_tasks: "할 일",
    usage_limits: "사용량 한도",
    section_context: "컨텍스트",
    tasks_done: |done, total| format!("{done}/{total}"),

    subagent: "서브에이전트",
    subagent_status: |status| match status {
        SubagentStatus::Idle => "대기 중",
        SubagentStatus::Pending => "준비 중",
        SubagentStatus::Running => "실행 중",
        SubagentStatus::Waiting => "응답 대기 중",
        SubagentStatus::Completed => "완료",
        SubagentStatus::Failed => "실패",
        SubagentStatus::Cancelled => "취소됨",
        SubagentStatus::Interrupted => "중지됨",
        SubagentStatus::Unknown => "상태 모름",
    },
    elapsed: |elapsed| match elapsed {
        Elapsed::Seconds(seconds) => format!("{seconds}초"),
        Elapsed::Minutes(minutes) => format!("{minutes}분"),
        Elapsed::HoursMinutes(hours, minutes) => format!("{hours}시간 {minutes}분"),
    },
    agents_running: |running| format!("{running}개 실행 중"),
    agents_failed: |failed| format!("{failed}개 실패"),
    previous_agents: "서브에이전트",
    show_more_agents: |count| format!("{count}개 더 보기"),
    stop_subagent: "서브에이전트 중지",
    open_subagent_in_main_view: "대화 화면에서 열기",
    close_subagent: "서브에이전트 닫기",
};
