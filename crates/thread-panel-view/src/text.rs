//! The thread panel's text, in English and Korean. `docs/l10n.md` governs
//! how it reads.

use gpui_kit::App;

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
};
