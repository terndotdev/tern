//! The composer's text, in English and Korean: its placeholder, the `@`
//! `/` `$` menu, its controls and attachments, the queue, its menu items and
//! shortcuts, and the settings it reads. `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_composer::attachments::AttachError;
use tern_core::command::Attempt;
use tern_l10n::Locale;
use tern_protocol::command::BACKGROUND_WORK_REFUSAL;
use tern_ui::shortcut::PRIMARY_IS_CONTROL;

const CODEX_SWITCH: &str =
    "Could not verify the Codex account switch. Check the selected provider and try again.";
const CODEX_RESUME: &str = "A turn cannot resume in a different Codex home. Send a new message.";

/// How the server ends its refusals to snooze a thread, after the thread's id: a wake time that
/// has passed, an approval that waits, and a message in the queue.
const SNOOZE_PASSED: &str = " is not in the future.";
const SNOOZE_APPROVAL: &str = " has a pending approval and cannot be snoozed.";
const SNOOZE_QUEUED: &str = " has a queued run and cannot be snoozed.";

const SEND_MODIFIER: &str = if PRIMARY_IS_CONTROL { "Ctrl" } else { "⌘" };

/// The composer's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The composer's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    // The composer's text field: its placeholder, and the keys of a suggested prompt.
    pub composer_placeholder: &'static str,
    /// The composer's placeholder while approvals wait.
    pub decline_and_redirect: &'static str,
    pub suggestion_keys: &'static str,
    /// Its right-click menu.
    pub cut: &'static str,
    /// Other features show this word too, each from its own table.
    pub copy: &'static str,
    pub paste: &'static str,
    /// The file panel shows this word too, from `tern_conversation_view::text`.
    pub select_all: &'static str,

    // The `@` `/` `$` menu.
    /// What `/model` in the composer's command menu does.
    pub model_command: &'static str,
    /// What `/side` and `/btw` do.
    pub side_command: &'static str,
    pub btw_command: &'static str,
    /// What a provider's command does, when it does not say.
    pub provider_command: &'static str,
    pub no_matching_commands: &'static str,
    pub no_matching_skills: &'static str,
    pub skill_scope: fn(&str) -> String,
    pub provider_skill: &'static str,
    /// The file picker shows this word too, from `tern_search_view::text`.
    pub searching_files: &'static str,
    /// The file picker shows this word too, from `tern_search_view::text`.
    pub no_matching_files: &'static str,
    /// The file picker shows this word too, from `tern_search_view::text`.
    pub no_files: &'static str,

    // The card's controls and attachments.
    pub attach: &'static str,
    pub attach_tooltip: &'static str,
    pub remove_named: fn(&str) -> String,
    pub preparing: &'static str,
    pub send: &'static str,
    pub stop: &'static str,
    /// The conversation shows this word too, from `tern_conversation_view::text`.
    pub stopping: &'static str,
    /// What failed, by what it was meant to do. The sidebar says it too.
    pub could_not_send: fn(&str) -> String,
    pub could_not_change: fn(&str) -> String,
    pub could_not_do_that: fn(&str) -> String,
    codex_switch: &'static str,
    codex_resume: &'static str,
    /// What the server's `BACKGROUND_WORK_REFUSAL` says.
    pub background_work_refusal: &'static str,
    snooze_passed: &'static str,
    snooze_approval: &'static str,
    snooze_queued: &'static str,
    pub attach_error: fn(&AttachError) -> String,
    /// Why a file was turned away while a question that takes only its
    /// options waits, as upstream says it.
    pub question_takes_no_files: &'static str,
    pub edit_takes_no_files: &'static str,
    /// The send button's tooltip during a run, by what a click does, with
    /// the alternate shortcut when it has one.
    pub click_to_steer: fn(Option<&str>) -> String,
    pub click_to_queue: fn(Option<&str>) -> String,

    // The queue, as upstream's `QueuedRunsControl`, and the composer's
    // buttons for it.
    pub send_now: &'static str,
    /// Send now's tooltip, with the shortcut on the first message: when it
    /// starts a run, and when it joins the run under way.
    pub send_now_start_tooltip: fn(Option<&str>) -> String,
    pub send_now_steer_tooltip: fn(Option<&str>) -> String,
    pub saving: &'static str,
    pub editing_in_composer: &'static str,
    /// The edit button's tooltip, with the shortcut on the last message.
    pub edit_in_composer: fn(Option<&str>) -> String,
    pub edit_blocked_by_question: &'static str,
    pub remove_from_queue: &'static str,
    pub show_all_queued: fn(usize) -> String,
    pub show_fewer: &'static str,
    pub resume_thread: &'static str,
    pub update_queued_message: &'static str,
    /// What became of an edit whose message started before it was saved.
    pub edit_kept: &'static str,
    pub edit_discarded: &'static str,
    /// Other features show this word too, from the app's `l10n`.
    pub cancel: &'static str,

    // The menus, the palette and the key map.
    pub send_next_queued: &'static str,
    pub edit_last_queued: &'static str,
    pub suggest_next_prompt: &'static str,
    /// The command that sends the other way during a run.
    pub send_alternate: &'static str,
    pub shortcut_group_composer: &'static str,

    // The settings the composer reads.
    pub setting_suggestions: &'static str,
    pub setting_suggestions_help: &'static str,
    pub setting_suggestions_unknown: &'static str,
    pub setting_suggestions_keywords: &'static str,
    pub setting_skills_in_slash_menu: &'static str,
    pub setting_skills_in_slash_menu_help: &'static str,
    pub setting_skills_in_slash_menu_keywords: &'static str,
    pub setting_follow_up: &'static str,
    pub setting_follow_up_help: &'static str,
    pub setting_follow_up_shortcut_help: fn(&str) -> String,
    pub setting_follow_up_keywords: &'static str,
    pub setting_continue_markdown_lists: &'static str,
    pub setting_continue_markdown_lists_help: &'static str,
    pub setting_continue_markdown_lists_keywords: &'static str,
    /// The two choices of what a message sent during a run does.
    pub follow_up_queue: &'static str,
    pub follow_up_steer: &'static str,
}

impl Text {
    /// What did not happen when `attempt` failed, and why.
    pub fn failed(&self, attempt: Attempt, reason: &str) -> String {
        let heading = match attempt {
            Attempt::Message => self.could_not_send,
            Attempt::Change => self.could_not_change,
            Attempt::Action => self.could_not_do_that,
        };
        heading(self.reason(reason))
    }

    /// `reason` as the server gave it, or in the user's language when it is
    /// one the app knows.
    fn reason<'a>(&self, reason: &'a str) -> &'a str {
        if reason.ends_with(BACKGROUND_WORK_REFUSAL) {
            self.background_work_refusal
        } else if reason.ends_with(CODEX_SWITCH) {
            self.codex_switch
        } else if reason.ends_with(CODEX_RESUME) {
            self.codex_resume
        } else if reason.contains(" snooze wake time ") && reason.ends_with(SNOOZE_PASSED) {
            self.snooze_passed
        } else if reason.ends_with(SNOOZE_APPROVAL) {
            self.snooze_approval
        } else if reason.ends_with(SNOOZE_QUEUED) {
            self.snooze_queued
        } else {
            reason
        }
    }
}

static EN: Text = Text {
    composer_placeholder: "Ask anything. @ to mention a file, $ to use a skill, / to run a command.",
    decline_and_redirect: "Send a message to decline and redirect the agent",
    suggestion_keys: "→ to use, Esc to dismiss",
    cut: "Cut",
    copy: "Copy",
    paste: "Paste",
    select_all: "Select All",

    model_command: "Switch the model for this thread",
    side_command: "Ask a side question in a new side chat",
    btw_command: "Same as /side",
    provider_command: "Run the provider's command",
    no_matching_commands: "No matching commands.",
    no_matching_skills: "No skills found. Try / to browse provider commands.",
    skill_scope: |scope| format!("{scope} skill"),
    provider_skill: "Run the provider's skill",
    searching_files: "Searching files…",
    no_matching_files: "No matching files.",
    no_files: "No files found.",

    attach: "Attach",
    attach_tooltip: "Attach images or files",
    remove_named: |name| format!("Remove {name}"),
    preparing: "Preparing",
    send: "Send",
    stop: "Stop",
    stopping: "Stopping…",
    could_not_send: |reason| format!("Could not send: {reason}"),
    could_not_change: |reason| format!("Could not make the change: {reason}"),
    could_not_do_that: |reason| format!("Could not do that: {reason}"),
    codex_switch: CODEX_SWITCH,
    codex_resume: CODEX_RESUME,
    background_work_refusal: "Background work is still running in this thread, and this change would end it. Wait for it to finish or stop it, then try again.",
    snooze_passed: "That time has already passed. Pick a later one.",
    snooze_approval: "This thread is waiting for your approval. Answer it, then try again.",
    snooze_queued: "This thread has a queued message. Send or remove it, then try again.",
    attach_error: AttachError::to_string,
    question_takes_no_files: "This question cannot accept attachments.",
    edit_takes_no_files: "Files can't be attached while you edit a queued message.",
    click_to_steer: |shortcut| match shortcut {
        Some(shortcut) => {
            format!("Click to steer. {SEND_MODIFIER}-click or press {shortcut} to queue")
        }
        None => format!("Click to steer. {SEND_MODIFIER}-click to queue"),
    },
    click_to_queue: |shortcut| match shortcut {
        Some(shortcut) => {
            format!("Click to queue. {SEND_MODIFIER}-click or press {shortcut} to steer")
        }
        None => format!("Click to queue. {SEND_MODIFIER}-click to steer"),
    },

    send_now: "Send now",
    send_now_start_tooltip: |shortcut| match shortcut {
        Some(shortcut) => format!("Start a turn with this message ({shortcut})"),
        None => "Start a turn with this message".into(),
    },
    send_now_steer_tooltip: |shortcut| match shortcut {
        Some(shortcut) => format!("Send into the current turn ({shortcut})"),
        None => "Send into the current turn".into(),
    },
    saving: "Saving",
    editing_in_composer: "Editing in the composer",
    edit_in_composer: |shortcut| match shortcut {
        Some(shortcut) => format!("Edit in the composer ({shortcut})"),
        None => "Edit in the composer".into(),
    },
    edit_blocked_by_question: "Answer the question to edit queued messages",
    remove_from_queue: "Remove from queue",
    show_all_queued: |count| format!("Show all {count} queued"),
    show_fewer: "Show fewer",
    resume_thread: "Resume thread",
    update_queued_message: "Update queued message",
    edit_kept: "The message is no longer queued. Your unsaved edit was kept in the composer.",
    edit_discarded: "The message is no longer queued. Your unsaved edit was discarded.",
    cancel: "Cancel",

    send_next_queued: "Send Next Queued Message Now",
    edit_last_queued: "Edit Last Queued Message",
    suggest_next_prompt: "Suggest Next Prompt",
    send_alternate: "Send the Other Way",
    shortcut_group_composer: "Composer",

    setting_suggestions: "Suggest next prompt",
    setting_suggestions_help: "Let the server guess the next prompt after a turn. This is saved on the server.",
    setting_suggestions_unknown: "Shown once the server sends its settings.",
    setting_suggestions_keywords: "prompt suggestion",
    setting_skills_in_slash_menu: "Skills in the / menu",
    setting_skills_in_slash_menu_help: "Also list skills in the / command menu. Skills always show when you type $.",
    setting_skills_in_slash_menu_keywords: "skill slash command composer",
    setting_follow_up: "Follow-up behavior",
    setting_follow_up_help: if PRIMARY_IS_CONTROL {
        "Choose whether a message waits for the run to end or joins it now. Hold Ctrl while clicking Send to switch for one message."
    } else {
        "Choose whether a message waits for the run to end or joins it now. Hold ⌘ while clicking Send to switch for one message."
    },
    setting_follow_up_shortcut_help: |shortcut| format!("You can also press {shortcut}."),
    setting_follow_up_keywords: "follow-up queue steer send run composer",
    setting_continue_markdown_lists: "Continue Markdown lists",
    setting_continue_markdown_lists_help: "Start the next numbered, bulleted or task item when you add a line at the end of a list item.",
    setting_continue_markdown_lists_keywords: "list numbering bullet checkbox newline shift enter",
    follow_up_queue: "Queue",
    follow_up_steer: "Steer",
};

static KO: Text = Text {
    composer_placeholder: "무엇이든 물어보세요. @로 파일 참조, $로 스킬 사용, /로 명령 실행",
    decline_and_redirect: "메시지를 보내면 승인을 거절하고 방향을 바꿔요",
    suggestion_keys: "→ 키로 사용, Esc로 닫기",
    cut: "잘라내기",
    copy: "복사",
    paste: "붙여넣기",
    select_all: "모두 선택",

    model_command: "이 스레드의 모델 바꾸기",
    side_command: "새 사이드 채팅에서 곁가지 질문하기",
    btw_command: "/side와 같아요",
    provider_command: "에이전트 명령 실행",
    no_matching_commands: "일치하는 명령이 없어요.",
    no_matching_skills: "일치하는 스킬이 없어요. /를 입력하면 에이전트 명령을 볼 수 있어요.",
    skill_scope: |scope| format!("{scope} 스킬"),
    provider_skill: "에이전트 스킬 실행",
    searching_files: "파일을 찾는 중…",
    no_matching_files: "일치하는 파일이 없어요.",
    no_files: "파일이 없어요.",

    attach: "첨부",
    attach_tooltip: "이미지나 파일 첨부",
    remove_named: |name| format!("{name} 삭제"),
    preparing: "준비 중",
    send: "보내기",
    stop: "중지",
    stopping: "중지하는 중…",
    could_not_send: |reason| format!("보내지 못했어요: {reason}"),
    could_not_change: |reason| format!("변경하지 못했어요: {reason}"),
    could_not_do_that: |reason| format!("실행하지 못했어요: {reason}"),
    codex_switch: "Codex 계정 전환을 확인하지 못했어요. 선택한 에이전트를 확인한 뒤 다시 시도하세요.",
    codex_resume: "다른 Codex 홈에서는 이전 작업을 이어갈 수 없어요. 새 메시지를 보내세요.",
    background_work_refusal: "이 스레드에서 백그라운드 작업이 실행 중이에요. 지금 변경하면 작업이 중단돼요. 작업이 끝나길 기다리거나 중지한 뒤 다시 시도하세요.",
    snooze_passed: "고른 시각이 이미 지났어요. 더 늦은 시각을 고르세요.",
    snooze_approval: "승인을 기다리는 스레드예요. 승인하거나 거절한 뒤 다시 시도하세요.",
    snooze_queued: "대기 중인 메시지가 있어요. 메시지를 보내거나 제거한 뒤 다시 시도하세요.",
    question_takes_no_files: "이 질문에는 파일을 첨부할 수 없어요.",
    edit_takes_no_files: "대기 중인 메시지를 편집하는 동안에는 파일을 첨부할 수 없어요.",
    attach_error: |error| match error {
        AttachError::TooLarge(name) => {
            format!("{name}: 이미지는 10 MiB까지 첨부할 수 있어요")
        }
        AttachError::FileTooLarge(name) => format!("{name}: 파일은 50 MiB까지 첨부할 수 있어요"),
        AttachError::Empty(name) => format!("{name}은(는) 빈 파일이에요"),
        AttachError::Unreadable(name) => format!("{name}을(를) 읽지 못했어요"),
        AttachError::Unsupported(name) => format!(
            "{name}: 에이전트가 받지 않는 이미지 형식이에요. GIF, JPEG, PNG, WebP 이미지를 첨부하세요"
        ),
        AttachError::TooMany => "메시지 하나에 100개까지 첨부할 수 있어요".to_owned(),
        AttachError::TooMuch => {
            "메시지 하나에 이미지는 합쳐서 80 MiB까지 첨부할 수 있어요".to_owned()
        }
    },
    click_to_steer: |shortcut| match shortcut {
        Some(shortcut) => {
            format!(
                "클릭하면 지금 보내요. {SEND_MODIFIER} 키를 누른 채 클릭하거나 {shortcut} 키를 누르면 실행이 끝난 뒤 보내요"
            )
        }
        None => format!(
            "클릭하면 지금 보내요. {SEND_MODIFIER} 키를 누른 채 클릭하면 실행이 끝난 뒤 보내요"
        ),
    },
    click_to_queue: |shortcut| match shortcut {
        Some(shortcut) => {
            format!(
                "클릭하면 실행이 끝난 뒤 보내요. {SEND_MODIFIER} 키를 누른 채 클릭하거나 {shortcut} 키를 누르면 지금 보내요"
            )
        }
        None => format!(
            "클릭하면 실행이 끝난 뒤 보내요. {SEND_MODIFIER} 키를 누른 채 클릭하면 지금 보내요"
        ),
    },

    send_now: "지금 보내기",
    send_now_start_tooltip: |shortcut| match shortcut {
        Some(shortcut) => format!("이 메시지로 실행 시작 ({shortcut})"),
        None => "이 메시지로 실행 시작".into(),
    },
    send_now_steer_tooltip: |shortcut| match shortcut {
        Some(shortcut) => format!("진행 중인 실행에 보내기 ({shortcut})"),
        None => "진행 중인 실행에 보내기".into(),
    },
    saving: "저장 중",
    editing_in_composer: "입력창에서 편집 중",
    edit_in_composer: |shortcut| match shortcut {
        Some(shortcut) => format!("입력창에서 편집 ({shortcut})"),
        None => "입력창에서 편집".into(),
    },
    edit_blocked_by_question: "대기 중인 메시지를 편집하려면 질문에 답하세요",
    remove_from_queue: "대기열에서 제거",
    show_all_queued: |count| format!("대기 중인 {count}개 모두 보기"),
    show_fewer: "간략히 보기",
    resume_thread: "스레드 재개",
    update_queued_message: "대기 중인 메시지 수정",
    edit_kept: "메시지가 더 이상 대기 중이 아니에요. 저장하지 않은 편집 내용은 입력창에 남아 있어요.",
    edit_discarded: "메시지가 더 이상 대기 중이 아니에요. 저장하지 않은 편집 내용은 지워졌어요.",
    cancel: "취소",

    send_next_queued: "대기 중인 다음 메시지 지금 보내기",
    edit_last_queued: "마지막 대기 메시지 편집",
    suggest_next_prompt: "다음 프롬프트 제안",
    send_alternate: "반대로 보내기",
    shortcut_group_composer: "입력창",

    setting_suggestions: "다음 프롬프트 제안",
    setting_suggestions_help: "답변이 끝나면 서버가 다음에 보낼 프롬프트를 추천해요. 이 설정은 서버에 저장돼요.",
    setting_suggestions_unknown: "서버에서 설정을 받으면 표시돼요.",
    setting_suggestions_keywords: "추천 prompt",
    setting_skills_in_slash_menu: "/ 메뉴에 스킬 표시",
    setting_skills_in_slash_menu_help: "/ 명령 메뉴에 스킬도 함께 보여요. $를 입력하면 스킬이 항상 보여요.",
    setting_skills_in_slash_menu_keywords: "skill 스킬 슬래시 명령 입력창",
    setting_follow_up: "실행 중에 보낸 메시지",
    setting_follow_up_help: if PRIMARY_IS_CONTROL {
        "실행 중에 보낸 메시지를 실행이 끝난 뒤 보낼지, 지금 실행에 보낼지 정해요. Ctrl 키를 누른 채 보내기 버튼을 누르면 그 메시지만 반대로 보내요."
    } else {
        "실행 중에 보낸 메시지를 실행이 끝난 뒤 보낼지, 지금 실행에 보낼지 정해요. ⌘ 키를 누른 채 보내기 버튼을 누르면 그 메시지만 반대로 보내요."
    },
    setting_follow_up_shortcut_help: |shortcut| format!("{shortcut} 키를 눌러도 돼요."),
    setting_follow_up_keywords: "follow-up queue steer 대기 지금 보내기 실행 입력창",
    setting_continue_markdown_lists: "마크다운 목록 이어 쓰기",
    setting_continue_markdown_lists_help: "입력창에서 목록 항목 끝에 줄을 바꾸면 다음 번호나 글머리 기호, 체크박스가 들어가요.",
    setting_continue_markdown_lists_keywords: "번호 매기기 글머리 기호 할 일 체크박스 줄바꿈 markdown list newline shift enter",
    follow_up_queue: "끝나면 보내기",
    follow_up_steer: "지금 보내기",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_complete_codex_refusals_are_translated() {
        for locale in [Locale::English, Locale::Korean] {
            let t = text(locale);
            for (reason, expected) in [
                (CODEX_SWITCH, t.codex_switch),
                (CODEX_RESUME, t.codex_resume),
            ] {
                assert_eq!(
                    t.failed(Attempt::Message, &format!("server: {reason}")),
                    (t.could_not_send)(expected)
                );
                let other = format!("{reason} More information.");
                assert_eq!(t.reason(&other), other);
            }
        }
    }

    #[test]
    fn a_refused_snooze_says_why_in_the_users_language() {
        for locale in [Locale::English, Locale::Korean] {
            let t = text(locale);
            for (reason, expected) in [
                (
                    "snooze wake time 2026-12-01T09:00:00.000Z is not in the future.",
                    t.snooze_passed,
                ),
                (
                    "has a pending approval and cannot be snoozed.",
                    t.snooze_approval,
                ),
                ("has a queued run and cannot be snoozed.", t.snooze_queued),
            ] {
                let refused = format!("the server rejected the request: Thread t1 {reason}");
                assert_eq!(
                    t.failed(Attempt::Action, &refused),
                    (t.could_not_do_that)(expected)
                );
            }
            // Another refusal that ends alike is not about a snooze.
            let other = "The run time is not in the future.";
            assert_eq!(t.reason(other), other);
        }
    }

    #[test]
    fn a_failure_says_what_did_not_happen() {
        let failed = |locale, attempt| text(locale).failed(attempt, "why");
        for (attempt, english, korean) in [
            (
                Attempt::Message,
                "Could not send: why",
                "보내지 못했어요: why",
            ),
            (
                Attempt::Change,
                "Could not make the change: why",
                "변경하지 못했어요: why",
            ),
            (
                Attempt::Action,
                "Could not do that: why",
                "실행하지 못했어요: why",
            ),
        ] {
            assert_eq!(failed(Locale::English, attempt), english);
            assert_eq!(failed(Locale::Korean, attempt), korean);
        }
    }

    #[test]
    fn a_change_background_work_holds_up_says_why_in_the_users_language() {
        let refused = format!("the server rejected the request: {BACKGROUND_WORK_REFUSAL}");
        for locale in [Locale::English, Locale::Korean] {
            let text = text(locale);
            assert_eq!(
                text.failed(Attempt::Change, &refused),
                (text.could_not_change)(text.background_work_refusal)
            );
        }
    }
}
