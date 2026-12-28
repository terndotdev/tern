//! What renaming and deleting a run says, in English and Korean. `docs/l10n.md`
//! governs how it reads.

use gpui_kit::App;

/// The text in the language the window shows.
pub(in crate::workflows) fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub(in crate::workflows) struct Text {
    /// What the mark of a pinned run says to a screen reader.
    pub pinned: &'static str,
    pub rename_title: &'static str,
    pub save: &'static str,
    pub cancel: &'static str,
    pub delete_title: fn(&str) -> String,
    pub delete_about: &'static str,
    /// The choice to delete the threads of the steps too, and what becomes of
    /// those that stay.
    pub delete_threads: fn(usize) -> String,
    pub kept_threads: &'static str,
    pub delete_ok: &'static str,
    /// Why nothing came of what was asked of a run.
    pub gone: &'static str,
}

static EN: Text = Text {
    pinned: "Pinned",
    rename_title: "Rename run",
    save: "Save",
    cancel: "Cancel",
    delete_title: |run| format!("Delete '{run}'?"),
    delete_about: "The run goes with all that its steps came to, and you can't undo this. Its worktrees and branches stay.",
    delete_threads: |count| match count {
        1 => "Also delete the thread of its step".into(),
        _ => format!("Also delete the {count} threads of its steps"),
    },
    kept_threads: "Threads you keep are in no list. Only a link to one opens it.",
    delete_ok: "Delete",
    gone: "The server no longer has this run. It may have been deleted.",
};

static KO: Text = Text {
    pinned: "고정됨",
    rename_title: "워크플로우 이름 변경",
    save: "저장",
    cancel: "취소",
    delete_title: |run| format!("'{run}' 워크플로우를 삭제할까요?"),
    delete_about: "실행 기록과 단계 결과가 모두 지워지고 되돌릴 수 없어요. 워크트리와 브랜치는 그대로 남아요.",
    delete_threads: |count| format!("단계의 스레드 {count}개도 삭제"),
    kept_threads: "남긴 스레드는 목록에 보이지 않고 링크로만 열 수 있어요.",
    delete_ok: "삭제",
    gone: "서버에 이 워크플로우가 더 이상 없어요. 삭제됐을 수 있어요.",
};
