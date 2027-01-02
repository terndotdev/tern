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
    pub section_workflows: &'static str,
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
    pub subagents: &'static str,
    pub show_more_agents: fn(usize) -> String,
    pub stop_subagent: &'static str,
    pub open_subagent_in_main_view: &'static str,
    pub close_subagent: &'static str,

    // The Performance settings section.
    pub section_performance: &'static str,
    pub section_performance_help: &'static str,
    pub performance_memory: &'static str,
    pub performance_cpu: &'static str,
    pub performance_agents: &'static str,
    pub performance_terminals: &'static str,
    pub performance_machine: &'static str,
    pub performance_server: &'static str,
    pub performance_unavailable: &'static str,
    pub performance_old: &'static str,
    pub performance_disconnected: &'static str,
    pub performance_no_pressure: &'static str,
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
    section_workflows: "Workflows",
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
    subagents: "Subagents",
    show_more_agents: |count| format!("Show {count} more"),
    stop_subagent: "Stop subagent",
    open_subagent_in_main_view: "Open in main view",
    close_subagent: "Close subagent",

    section_performance: "Performance",
    section_performance_help: "Stopping idle agents, terminal scrollback, and live CPU and memory use",
    performance_memory: "Memory",
    performance_cpu: "CPU",
    performance_agents: "Agents",
    performance_terminals: "Terminals",
    performance_machine: "Machine",
    performance_server: "Connected server",
    performance_unavailable: "Could not read this server’s resource usage.",
    performance_old: "This server is too old to report its CPU and memory use.",
    performance_disconnected: "Connect to a server to see its usage.",
    performance_no_pressure: "This server’s platform does not report resource pressure.",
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
    section_workflows: "워크플로우",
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
    subagents: "서브에이전트",
    show_more_agents: |count| format!("{count}개 더 보기"),
    stop_subagent: "서브에이전트 중지",
    open_subagent_in_main_view: "대화 화면에서 열기",
    close_subagent: "서브에이전트 닫기",

    section_performance: "성능",
    section_performance_help: "에이전트 자동 종료, 터미널 출력 기록, 실시간 CPU 및 메모리 사용량",
    performance_memory: "메모리",
    performance_cpu: "CPU",
    performance_agents: "에이전트",
    performance_terminals: "터미널",
    performance_machine: "컴퓨터 전체",
    performance_server: "연결된 서버",
    performance_unavailable: "서버의 리소스 사용량을 가져오지 못했어요.",
    performance_old: "이전 버전의 서버는 CPU와 메모리 사용량을 제공하지 않아요.",
    performance_disconnected: "서버에 연결하면 해당 서버의 사용량을 볼 수 있어요.",
    performance_no_pressure: "이 서버의 운영체제에서는 리소스 부족 상태를 확인할 수 없어요.",
};
