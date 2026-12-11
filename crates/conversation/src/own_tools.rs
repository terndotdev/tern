//! tern's own MCP tools, which the server gives every agent: which calls are
//! theirs, and what each reads as in the timeline.
//!
//! The server registers its tools under `t3-code`, the name agents and the
//! upstream harnesses already know, and Codex keeps some of them under
//! `t3-code-direct`. Those names stay on the wire but never reach the screen:
//! a call to one of these tools reads as what it did, beside the name `tern`.

/// The name the timeline gives the server of tern's own tools.
pub const SERVER: &str = "tern";

/// The names agents give the server of tern's own tools, in lowercase.
const SERVER_NAMES: [&str; 6] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
    "tern",
];

/// What each of tern's tools reads as once it ran, in English and Korean.
#[rustfmt::skip]
const LABELS: &[(&str, &str, &str)] = &[
    ("link_pull_request", "Linked a pull request", "풀 리퀘스트 연결함"),
    ("link_pull_requests", "Linked pull requests", "풀 리퀘스트 연결함"),
    ("unlink_pull_request", "Unlinked a pull request", "풀 리퀘스트 연결 해제함"),
    ("unlink_pull_requests", "Unlinked pull requests by state", "상태별로 풀 리퀘스트 연결 해제함"),
    ("list_thread_pull_requests", "Checked linked pull requests", "연결된 풀 리퀘스트 확인함"),
    ("watch_pull_request", "Watching a pull request", "풀 리퀘스트 지켜보는 중"),
    ("unwatch_pull_request", "Stopped watching a pull request", "풀 리퀘스트 그만 지켜봄"),
    ("write_pull_request_guides", "Started writing review guides", "리뷰 가이드 작성 시작함"),
    ("read_pull_request_guide", "Read a review guide", "리뷰 가이드 읽음"),
    ("list_issues", "Listed issues", "이슈 목록 확인함"),
    ("read_issue", "Read an issue", "이슈 읽음"),
    ("create_issue", "Filed an issue", "이슈 등록함"),
    ("comment_on_issue", "Commented on an issue", "이슈에 댓글 남김"),
    ("set_issue_state", "Changed an issue's state", "이슈 상태 바꿈"),
    ("link_issue", "Linked an issue", "이슈 연결함"),
    ("unlink_issue", "Unlinked an issue", "이슈 연결 해제함"),
    ("list_thread_issues", "Checked linked issues", "연결된 이슈 확인함"),
    ("pull_request_read", "Read a pull request", "풀 리퀘스트 읽음"),
    ("pull_request_list", "Listed pull requests", "풀 리퀘스트 목록 확인함"),
    ("pull_request_create", "Opened a pull request", "풀 리퀘스트 만듦"),
    ("pull_request_update", "Updated a pull request", "풀 리퀘스트 수정함"),
    ("pull_request_respond", "Responded on a pull request", "풀 리퀘스트에 답함"),
    ("pull_request_review", "Reviewed a pull request", "풀 리퀘스트 리뷰함"),
    ("ci_logs", "Read CI logs", "CI 로그 읽음"),
    ("ci_rerun", "Re-ran CI", "CI 다시 실행함"),
    ("pull_request_merge", "Merged a pull request", "풀 리퀘스트 머지함"),
    ("orchestrator_capabilities", "Checked what agents it can delegate to", "위임할 수 있는 에이전트 확인함"),
    ("delegate_task", "Delegated a task", "작업 위임함"),
    ("task_status", "Checked a delegated task", "위임한 작업 확인함"),
    ("task_cancel", "Asked to cancel a delegated task", "위임한 작업 취소 요청함"),
    ("schedule_task", "Scheduled a task", "작업 예약함"),
    ("list_scheduled_tasks", "Listed scheduled tasks", "예약 작업 목록 확인함"),
    ("update_scheduled_task", "Updated a scheduled task", "예약 작업 수정함"),
    ("delete_scheduled_task", "Asked to delete a scheduled task", "예약 작업 삭제 요청함"),
    ("request_secret", "Asked for a secret", "비밀 정보 요청함"),
    ("create_threads", "Created threads", "스레드 만듦"),
    ("t3_thread_start", "Started a thread", "스레드 시작함"),
    ("t3_thread_list", "Listed threads", "스레드 목록 확인함"),
    ("t3_thread_read", "Read a thread", "스레드 읽음"),
    ("t3_thread_send", "Sent to a thread", "스레드에 보냄"),
    ("t3_thread_wait", "Waited for a thread", "스레드 기다림"),
    ("t3_workflow_stop", "Asked to stop a workflow", "워크플로 중지 요청함"),
    ("t3_background_wait", "Updated background waits", "백그라운드 대기 갱신함"),
    ("t3_thread_interrupt", "Asked to interrupt a thread", "스레드 중단 요청함"),
    ("t3_worktree_handoff", "Handed off the thread to a worktree", "스레드를 워크트리로 넘김"),
    ("t3_worktree_status", "Checked the thread's worktree", "스레드 워크트리 확인함"),
    ("preview_status", "Checked the preview browser", "미리보기 브라우저 확인함"),
    ("preview_open", "Opened a page in the preview browser", "미리보기 브라우저에서 페이지 엶"),
    ("preview_navigate", "Navigated the preview browser", "미리보기 브라우저 이동함"),
    ("preview_dialog", "Answered a preview browser dialog", "미리보기 브라우저 대화상자에 응답함"),
    ("preview_snapshot", "Took a snapshot of the preview page", "미리보기 페이지 스냅숏 찍음"),
    ("preview_act", "Used the preview browser", "미리보기 브라우저 사용함"),
    ("preview_click", "Clicked in the preview browser", "미리보기 브라우저에서 클릭함"),
    ("preview_press", "Pressed a key in the preview browser", "미리보기 브라우저에서 키 누름"),
    ("preview_type", "Typed in the preview browser", "미리보기 브라우저에 입력함"),
    ("preview_hover", "Hovered in the preview browser", "미리보기 브라우저에서 포인터 올림"),
    ("preview_select", "Chose an option in the preview browser", "미리보기 브라우저에서 옵션 고름"),
    ("preview_drag", "Dragged in the preview browser", "미리보기 브라우저에서 끌어 옮김"),
    ("preview_upload", "Uploaded files to the preview browser", "미리보기 브라우저에 파일 올림"),
    ("preview_scroll", "Scrolled the preview browser", "미리보기 브라우저 스크롤함"),
    ("preview_resize", "Resized the preview browser", "미리보기 브라우저 크기 바꿈"),
    ("preview_evaluate", "Ran a script in the preview browser", "미리보기 브라우저에서 스크립트 실행함"),
    ("preview_wait_for", "Waited for the preview page", "미리보기 페이지 기다림"),
    ("preview_set_appearance", "Set the preview browser's appearance", "미리보기 브라우저 모양 설정함"),
    ("preview_recording_start", "Started recording the preview browser", "미리보기 브라우저 녹화 시작함"),
    ("preview_recording_stop", "Stopped recording the preview browser", "미리보기 브라우저 녹화 멈춤"),
    ("device_list", "Listed simulators and emulators", "시뮬레이터와 에뮬레이터 목록 확인함"),
    ("device_open", "Opened a device in the Device panel", "기기 패널에서 기기 엶"),
    ("device_screenshot", "Took a screenshot of the device", "기기 스크린샷 찍음"),
    ("device_close", "Closed a device", "기기 닫음"),
    ("run_scheduled_task_now", "Asked to run a scheduled task", "예약 작업 실행 요청함"),
    ("t3_queue", "Managed queued messages", "대기 중인 메시지 관리함"),
    ("t3_pending_request", "Handled pending questions", "대기 중인 질문 처리함"),
    ("t3_workflow", "Used workflow runs", "워크플로 실행 사용함"),
    ("t3_submit_output", "Submitted the result", "결과 제출함"),
    ("t3_queue_list", "Listed queued messages", "대기 중인 메시지 목록 확인함"),
    ("t3_queue_read", "Read a queued message", "대기 중인 메시지 읽음"),
    ("t3_queue_edit", "Edited a queued message", "대기 중인 메시지 수정함"),
    ("t3_queue_cancel", "Asked to cancel a queued run", "대기 중인 실행 취소 요청함"),
    ("t3_queue_reorder", "Reordered a queued run", "대기 중인 실행 순서 바꿈"),
    ("t3_queue_promote_to_steer", "Asked to steer with a queued message", "대기 중인 메시지로 방향 전환 요청함"),
    ("t3_pending_request_list", "Listed pending questions", "대기 중인 질문 목록 확인함"),
    ("t3_pending_request_read", "Read pending questions", "대기 중인 질문 읽음"),
    ("t3_pending_request_respond", "Answered pending questions", "대기 중인 질문에 답함"),
    ("t3_thread_configuration", "Read the thread's settings", "스레드 설정 읽음"),
    ("t3_thread_configure", "Changed the thread's model settings", "스레드 모델 설정 바꿈"),
    ("t3_thread_transfer", "Used thread transfers", "스레드 전달 사용함"),
    ("t3_thread_fork", "Asked to fork this thread", "스레드 분기 요청함"),
    ("t3_thread_merge_back", "Asked to merge a thread's context back", "스레드 맥락 병합 요청함"),
    ("t3_thread_search", "Searched threads", "스레드 검색함"),
    ("t3_thread_transfers", "Read thread transfers", "스레드 전달 기록 읽음"),
    ("t3_thread_organize", "Organized a thread", "스레드 정리함"),
    ("t3_thread_update", "Updated a thread", "스레드 정보 수정함"),
    ("t3_worktree_list", "Listed workspace branches", "작업 공간 브랜치 목록 확인함"),
    ("t3_preview_list", "Listed preview tabs", "미리보기 탭 목록 확인함"),
    ("t3_preview_close", "Closed a preview tab", "미리보기 탭 닫음"),
    ("t3_environment_read", "Read environment preferences", "환경 설정 읽음"),
    ("t3_environment_links", "Listed linked environments", "연결된 환경 목록 확인함"),
    ("t3_environment_link", "Asked to link an environment", "환경 연결 요청함"),
    ("t3_environment_unlink", "Forgot a linked environment", "연결된 환경 삭제함"),
    ("t3_environment_preferences_update", "Updated environment preferences", "환경 설정 수정함"),
    ("t3_theme_read", "Read themes", "테마 읽음"),
    ("t3_theme_set", "Set the theme", "테마 설정함"),
    ("t3_thread_launch", "Launched a project thread", "프로젝트 스레드 시작함"),
    ("t3_project_list", "Listed projects", "프로젝트 목록 확인함"),
    ("t3_project_read", "Read a project", "프로젝트 읽음"),
    ("t3_project_create", "Added a project", "프로젝트 추가함"),
    ("t3_project_update", "Updated a project", "프로젝트 수정함"),
    ("t3_project_delete", "Deleted a project", "프로젝트 삭제함"),
    ("t3_project_clone", "Cloned a repository", "저장소 복제함"),
    ("t3_attachment_prepare_upload", "Prepared an attachment upload", "첨부 파일 업로드 준비함"),
    ("t3_attachment_discard", "Discarded a pending attachment", "대기 중인 첨부 파일 버림"),
    ("t3_thread_send_attachments", "Sent attachments", "첨부 파일 보냄"),
    ("html_preview", "Previewed an HTML page", "HTML 페이지 미리 봄"),
    ("html_render", "Rendered an HTML page", "HTML 페이지 그림"),
    ("send_to_user", "Sent a message", "메시지 보냄"),
    ("tool_call", "Called a tern tool", "tern 도구 호출함"),
];

/// Whether `server` names the server of tern's own tools.
pub fn is_own_server(server: &str) -> bool {
    let server = server.trim();
    SERVER_NAMES
        .iter()
        .any(|name| name.eq_ignore_ascii_case(server))
}

/// The tern tool a call's name names: Claude's `mcp__<server>__<tool>`, or
/// `<server>.<tool>` as Codex and ACP agents write it, also with `:` or `/`.
pub fn tool(name: &str) -> Option<&str> {
    let name = name.trim();
    if let Some(mcp) = crate::mcp::tool(name) {
        return (is_own_server(mcp.server) && !mcp.tool.is_empty()).then_some(mcp.tool);
    }
    let (server, tool) = name.split_once(['.', ':', '/'])?;
    (is_own_server(server) && !tool.trim().is_empty()).then(|| tool.trim())
}

/// What a call to `tool` reads as. A tool tern does not know yet reads as its
/// name in words, such as `Thread launch` for `t3_thread_launch`.
pub fn label(tool: &str, korean: bool) -> String {
    if let Some((_, english, korean_text)) = LABELS.iter().find(|(name, ..)| *name == tool) {
        return if korean { korean_text } else { english }.to_string();
    }
    let bare = tool.strip_prefix("t3_").unwrap_or(tool);
    let words = bare
        .split(['_', '-'])
        .filter(|word| !word.is_empty())
        .collect::<Vec<_>>()
        .join(" ");
    let mut chars = words.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().chain(chars).collect(),
        None => tool.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tern_tools_under_every_name_agents_give_the_server() {
        for name in [
            "mcp__t3-code__t3_thread_launch",
            "mcp__T3_CODE__t3_thread_launch",
            "mcp__tern__t3_thread_launch",
            "t3-code.t3_thread_launch",
            "t3-code-direct.t3_thread_launch",
            "t3code:t3_thread_launch",
            "t3_code/t3_thread_launch",
            " tern.t3_thread_launch ",
        ] {
            assert_eq!(tool(name), Some("t3_thread_launch"), "{name}");
        }
    }

    #[test]
    fn another_servers_tools_are_not_terns() {
        for name in [
            "mcp__notion__search",
            "notion.search",
            "t3_thread_launch",
            "Bash",
            "mcp__t3-codex__t3_thread_launch",
            "t3-code.",
            "src/main.rs",
        ] {
            assert_eq!(tool(name), None, "{name}");
        }
    }

    #[test]
    fn a_tool_reads_as_what_it_did_in_the_users_language() {
        assert_eq!(
            label("t3_thread_launch", false),
            "Launched a project thread"
        );
        assert_eq!(label("t3_thread_launch", true), "프로젝트 스레드 시작함");
        assert_eq!(label("tool_call", false), "Called a tern tool");
    }

    #[test]
    fn no_label_names_t3() {
        for (tool, english, korean) in LABELS {
            assert!(!english.contains("T3"), "{tool}");
            assert!(!korean.contains("T3"), "{tool}");
        }
    }

    #[test]
    fn a_new_tool_reads_as_its_name_in_words() {
        assert_eq!(label("t3_thread_frobnicate", false), "Thread frobnicate");
        assert_eq!(label("frob_widget", true), "Frob widget");
        assert_eq!(label("_", false), "_");
    }
}
