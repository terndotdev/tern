//! tern's own MCP tools, which the server gives every agent: which calls are
//! theirs, and what each reads as in the timeline and while it waits for
//! approval.
//!
//! The server registers its tools under `tern`, and Codex keeps some of them
//! under `tern-direct`. Until #910 the servers were `t3-code` and
//! `t3-code-direct` and the tools `t3_thread_launch` and so on, which stored
//! threads still say. None of those names reach the screen: a call to one of
//! these tools reads as what it did, and its approval as what it would do,
//! beside the name `tern`.

use std::borrow::Cow;

/// The name the timeline and approvals give the server of tern's own tools.
pub const SERVER: &str = "tern";

/// The names agents give the server of tern's own tools, in lowercase.
const SERVER_NAMES: [&str; 8] = [
    "t3-code",
    "t3_code",
    "t3code",
    "t3-code-direct",
    "t3_code_direct",
    "tern-direct",
    "tern_direct",
    "tern",
];

/// What each of tern's tools reads as once it ran, then as its approval asks
/// before it does, each in English and Korean.
#[rustfmt::skip]
const LABELS: &[(&str, &str, &str, &str, &str)] = &[
    ("link_pull_request", "Linked a pull request", "풀 리퀘스트 연결함", "Link a pull request?", "풀 리퀘스트를 연결할까요?"),
    ("link_pull_requests", "Linked pull requests", "풀 리퀘스트 연결함", "Link pull requests?", "풀 리퀘스트를 연결할까요?"),
    ("unlink_pull_request", "Unlinked a pull request", "풀 리퀘스트 연결 해제함", "Unlink a pull request?", "풀 리퀘스트 연결을 해제할까요?"),
    ("unlink_pull_requests", "Unlinked pull requests by state", "상태별로 풀 리퀘스트 연결 해제함", "Unlink pull requests by state?", "상태별로 풀 리퀘스트 연결을 해제할까요?"),
    ("list_thread_pull_requests", "Checked linked pull requests", "연결된 풀 리퀘스트 확인함", "Check linked pull requests?", "연결된 풀 리퀘스트를 확인할까요?"),
    ("watch_pull_request", "Watching a pull request", "풀 리퀘스트 지켜보는 중", "Watch a pull request?", "풀 리퀘스트를 지켜볼까요?"),
    ("unwatch_pull_request", "Stopped watching a pull request", "풀 리퀘스트 그만 지켜봄", "Stop watching a pull request?", "풀 리퀘스트를 그만 지켜볼까요?"),
    ("write_pull_request_guides", "Started writing review guides", "리뷰 가이드 작성 시작함", "Start writing review guides?", "리뷰 가이드 작성을 시작할까요?"),
    ("read_pull_request_guide", "Read a review guide", "리뷰 가이드 읽음", "Read a review guide?", "리뷰 가이드를 읽을까요?"),
    ("list_issues", "Listed issues", "이슈 목록 확인함", "List issues?", "이슈 목록을 확인할까요?"),
    ("read_issue", "Read an issue", "이슈 읽음", "Read an issue?", "이슈를 읽을까요?"),
    ("create_issue", "Filed an issue", "이슈 등록함", "File an issue?", "이슈를 등록할까요?"),
    ("comment_on_issue", "Commented on an issue", "이슈에 댓글 남김", "Comment on an issue?", "이슈에 댓글을 남길까요?"),
    ("set_issue_state", "Changed an issue's state", "이슈 상태 바꿈", "Change an issue's state?", "이슈 상태를 바꿀까요?"),
    ("link_issue", "Linked an issue", "이슈 연결함", "Link an issue?", "이슈를 연결할까요?"),
    ("unlink_issue", "Unlinked an issue", "이슈 연결 해제함", "Unlink an issue?", "이슈 연결을 해제할까요?"),
    ("list_thread_issues", "Checked linked issues", "연결된 이슈 확인함", "Check linked issues?", "연결된 이슈를 확인할까요?"),
    ("pull_request_read", "Read a pull request", "풀 리퀘스트 읽음", "Read a pull request?", "풀 리퀘스트를 읽을까요?"),
    ("pull_request_list", "Listed pull requests", "풀 리퀘스트 목록 확인함", "List pull requests?", "풀 리퀘스트 목록을 확인할까요?"),
    ("pull_request_create", "Opened a pull request", "풀 리퀘스트 만듦", "Open a pull request?", "풀 리퀘스트를 만들까요?"),
    ("pull_request_update", "Updated a pull request", "풀 리퀘스트 수정함", "Update a pull request?", "풀 리퀘스트를 수정할까요?"),
    ("pull_request_respond", "Responded on a pull request", "풀 리퀘스트에 답함", "Respond on a pull request?", "풀 리퀘스트에 답할까요?"),
    ("pull_request_review", "Reviewed a pull request", "풀 리퀘스트 리뷰함", "Review a pull request?", "풀 리퀘스트를 리뷰할까요?"),
    ("ci_logs", "Read CI logs", "CI 로그 읽음", "Read CI logs?", "CI 로그를 읽을까요?"),
    ("ci_rerun", "Re-ran CI", "CI 다시 실행함", "Re-run CI?", "CI를 다시 실행할까요?"),
    ("pull_request_merge", "Merged a pull request", "풀 리퀘스트 머지함", "Merge a pull request?", "풀 리퀘스트를 머지할까요?"),
    ("orchestrator_capabilities", "Checked what agents it can delegate to", "위임할 수 있는 에이전트 확인함", "Check what agents it can delegate to?", "위임할 수 있는 에이전트를 확인할까요?"),
    ("delegate_task", "Delegated a task", "작업 위임함", "Delegate a task?", "작업을 위임할까요?"),
    ("task_status", "Checked a delegated task", "위임한 작업 확인함", "Check a delegated task?", "위임한 작업을 확인할까요?"),
    ("task_cancel", "Asked to cancel a delegated task", "위임한 작업 취소 요청함", "Cancel a delegated task?", "위임한 작업을 취소할까요?"),
    ("schedule_task", "Scheduled a task", "작업 예약함", "Schedule a task?", "작업을 예약할까요?"),
    ("list_scheduled_tasks", "Listed scheduled tasks", "예약 작업 목록 확인함", "List scheduled tasks?", "예약 작업 목록을 확인할까요?"),
    ("update_scheduled_task", "Updated a scheduled task", "예약 작업 수정함", "Update a scheduled task?", "예약 작업을 수정할까요?"),
    ("delete_scheduled_task", "Asked to delete a scheduled task", "예약 작업 삭제 요청함", "Delete a scheduled task?", "예약 작업을 삭제할까요?"),
    ("request_secret", "Asked for a secret", "비밀 정보 요청함", "Ask for a secret?", "비밀 정보를 요청할까요?"),
    ("create_threads", "Created threads", "스레드 만듦", "Create threads?", "스레드를 만들까요?"),
    ("tern_thread_start", "Started a thread", "스레드 시작함", "Start a thread?", "스레드를 시작할까요?"),
    ("tern_thread_list", "Listed threads", "스레드 목록 확인함", "List threads?", "스레드 목록을 확인할까요?"),
    ("tern_thread_read", "Read a thread", "스레드 읽음", "Read a thread?", "스레드를 읽을까요?"),
    ("tern_thread_send", "Sent to a thread", "스레드에 보냄", "Send to a thread?", "스레드에 보낼까요?"),
    ("tern_thread_wait", "Waited for a thread", "스레드 기다림", "Wait for a thread?", "스레드를 기다릴까요?"),
    ("tern_workflow_stop", "Asked to stop a workflow", "워크플로우 중지 요청함", "Stop a workflow?", "워크플로우를 중지할까요?"),
    ("tern_background_wait", "Updated background waits", "백그라운드 대기 갱신함", "Update background waits?", "백그라운드 대기를 갱신할까요?"),
    ("tern_thread_interrupt", "Asked to interrupt a thread", "스레드 중단 요청함", "Interrupt a thread?", "스레드를 중단할까요?"),
    ("tern_worktree_handoff", "Handed off the thread to a worktree", "스레드를 워크트리로 넘김", "Hand off the thread to a worktree?", "스레드를 워크트리로 넘길까요?"),
    ("tern_worktree_status", "Checked the thread's worktree", "스레드 워크트리 확인함", "Check the thread's worktree?", "스레드 워크트리를 확인할까요?"),
    ("preview_status", "Checked the preview browser", "미리보기 브라우저 확인함", "Check the preview browser?", "미리보기 브라우저를 확인할까요?"),
    ("preview_open", "Opened a page in the preview browser", "미리보기 브라우저에서 페이지 엶", "Open a page in the preview browser?", "미리보기 브라우저에서 페이지를 열까요?"),
    ("preview_navigate", "Navigated the preview browser", "미리보기 브라우저 이동함", "Navigate the preview browser?", "미리보기 브라우저를 이동할까요?"),
    ("preview_dialog", "Answered a preview browser dialog", "미리보기 브라우저 대화상자에 응답함", "Answer a preview browser dialog?", "미리보기 브라우저 대화상자에 응답할까요?"),
    ("preview_snapshot", "Took a snapshot of the preview page", "미리보기 페이지 스냅숏 찍음", "Take a snapshot of the preview page?", "미리보기 페이지 스냅숏을 찍을까요?"),
    ("preview_act", "Used the preview browser", "미리보기 브라우저 사용함", "Use the preview browser?", "미리보기 브라우저를 사용할까요?"),
    ("preview_click", "Clicked in the preview browser", "미리보기 브라우저에서 클릭함", "Click in the preview browser?", "미리보기 브라우저에서 클릭할까요?"),
    ("preview_press", "Pressed a key in the preview browser", "미리보기 브라우저에서 키 누름", "Press a key in the preview browser?", "미리보기 브라우저에서 키를 누를까요?"),
    ("preview_type", "Typed in the preview browser", "미리보기 브라우저에 입력함", "Type in the preview browser?", "미리보기 브라우저에 입력할까요?"),
    ("preview_hover", "Hovered in the preview browser", "미리보기 브라우저에서 포인터 올림", "Hover in the preview browser?", "미리보기 브라우저에서 포인터를 올릴까요?"),
    ("preview_select", "Chose an option in the preview browser", "미리보기 브라우저에서 옵션 고름", "Choose an option in the preview browser?", "미리보기 브라우저에서 옵션을 고를까요?"),
    ("preview_drag", "Dragged in the preview browser", "미리보기 브라우저에서 끌어 옮김", "Drag in the preview browser?", "미리보기 브라우저에서 끌어 옮길까요?"),
    ("preview_upload", "Uploaded files to the preview browser", "미리보기 브라우저에 파일 올림", "Upload files to the preview browser?", "미리보기 브라우저에 파일을 올릴까요?"),
    ("preview_scroll", "Scrolled the preview browser", "미리보기 브라우저 스크롤함", "Scroll the preview browser?", "미리보기 브라우저를 스크롤할까요?"),
    ("preview_resize", "Resized the preview browser", "미리보기 브라우저 크기 바꿈", "Resize the preview browser?", "미리보기 브라우저 크기를 바꿀까요?"),
    ("preview_evaluate", "Ran a script in the preview browser", "미리보기 브라우저에서 스크립트 실행함", "Run a script in the preview browser?", "미리보기 브라우저에서 스크립트를 실행할까요?"),
    ("preview_wait_for", "Waited for the preview page", "미리보기 페이지 기다림", "Wait for the preview page?", "미리보기 페이지를 기다릴까요?"),
    ("preview_set_appearance", "Set the preview browser's appearance", "미리보기 브라우저 모양 설정함", "Set the preview browser's appearance?", "미리보기 브라우저 모양을 설정할까요?"),
    ("preview_recording_start", "Started recording the preview browser", "미리보기 브라우저 녹화 시작함", "Start recording the preview browser?", "미리보기 브라우저 녹화를 시작할까요?"),
    ("preview_recording_stop", "Stopped recording the preview browser", "미리보기 브라우저 녹화 멈춤", "Stop recording the preview browser?", "미리보기 브라우저 녹화를 멈출까요?"),
    ("device_list", "Listed simulators and emulators", "시뮬레이터와 에뮬레이터 목록 확인함", "List simulators and emulators?", "시뮬레이터와 에뮬레이터 목록을 확인할까요?"),
    ("device_open", "Opened a device in the Device panel", "기기 패널에서 기기 엶", "Open a device in the Device panel?", "기기 패널에서 기기를 열까요?"),
    ("device_screenshot", "Took a screenshot of the device", "기기 스크린샷 찍음", "Take a screenshot of the device?", "기기 스크린샷을 찍을까요?"),
    ("device_close", "Closed a device", "기기 닫음", "Close a device?", "기기를 닫을까요?"),
    ("run_scheduled_task_now", "Asked to run a scheduled task", "예약 작업 실행 요청함", "Run a scheduled task?", "예약 작업을 실행할까요?"),
    ("tern_queue", "Managed queued messages", "대기 중인 메시지 관리함", "Manage queued messages?", "대기 중인 메시지를 관리할까요?"),
    ("tern_pending_request", "Handled pending questions", "대기 중인 질문 처리함", "Handle pending questions?", "대기 중인 질문을 처리할까요?"),
    ("tern_workflow", "Used workflow runs", "워크플로우 실행 사용함", "Use workflow runs?", "워크플로우 실행을 사용할까요?"),
    ("tern_submit_output", "Submitted the result", "결과 제출함", "Submit the result?", "결과를 제출할까요?"),
    ("tern_queue_list", "Listed queued messages", "대기 중인 메시지 목록 확인함", "List queued messages?", "대기 중인 메시지 목록을 확인할까요?"),
    ("tern_queue_read", "Read a queued message", "대기 중인 메시지 읽음", "Read a queued message?", "대기 중인 메시지를 읽을까요?"),
    ("tern_queue_edit", "Edited a queued message", "대기 중인 메시지 수정함", "Edit a queued message?", "대기 중인 메시지를 수정할까요?"),
    ("tern_queue_cancel", "Asked to cancel a queued run", "대기 중인 실행 취소 요청함", "Cancel a queued run?", "대기 중인 실행을 취소할까요?"),
    ("tern_queue_reorder", "Reordered a queued run", "대기 중인 실행 순서 바꿈", "Reorder a queued run?", "대기 중인 실행 순서를 바꿀까요?"),
    ("tern_queue_promote_to_steer", "Asked to steer with a queued message", "대기 중인 메시지로 방향 전환 요청함", "Steer with a queued message?", "대기 중인 메시지로 방향을 전환할까요?"),
    ("tern_pending_request_list", "Listed pending questions", "대기 중인 질문 목록 확인함", "List pending questions?", "대기 중인 질문 목록을 확인할까요?"),
    ("tern_pending_request_read", "Read pending questions", "대기 중인 질문 읽음", "Read pending questions?", "대기 중인 질문을 읽을까요?"),
    ("tern_pending_request_respond", "Answered pending questions", "대기 중인 질문에 답함", "Answer pending questions?", "대기 중인 질문에 답할까요?"),
    ("tern_thread_configuration", "Read the thread's settings", "스레드 설정 읽음", "Read the thread's settings?", "스레드 설정을 읽을까요?"),
    ("tern_thread_configure", "Changed the thread's model settings", "스레드 모델 설정 바꿈", "Change the thread's model settings?", "스레드 모델 설정을 바꿀까요?"),
    ("tern_thread_transfer", "Used thread transfers", "스레드 전달 사용함", "Use thread transfers?", "스레드 전달을 사용할까요?"),
    ("tern_thread_fork", "Asked to fork this thread", "스레드 분기 요청함", "Fork this thread?", "스레드를 분기할까요?"),
    ("tern_thread_merge_back", "Asked to merge a thread's context back", "스레드 맥락 병합 요청함", "Merge a thread's context back?", "스레드 맥락을 병합할까요?"),
    ("tern_thread_search", "Searched threads", "스레드 검색함", "Search threads?", "스레드를 검색할까요?"),
    ("tern_thread_transfers", "Read thread transfers", "스레드 전달 기록 읽음", "Read thread transfers?", "스레드 전달 기록을 읽을까요?"),
    ("tern_thread_organize", "Organized a thread", "스레드 정리함", "Organize a thread?", "스레드를 정리할까요?"),
    ("tern_thread_update", "Updated a thread", "스레드 정보 수정함", "Update a thread?", "스레드 정보를 수정할까요?"),
    ("tern_worktree_list", "Listed workspace branches", "작업 공간 브랜치 목록 확인함", "List workspace branches?", "작업 공간 브랜치 목록을 확인할까요?"),
    ("tern_preview_list", "Listed preview tabs", "미리보기 탭 목록 확인함", "List preview tabs?", "미리보기 탭 목록을 확인할까요?"),
    ("tern_preview_close", "Closed a preview tab", "미리보기 탭 닫음", "Close a preview tab?", "미리보기 탭을 닫을까요?"),
    ("tern_panel_open", "Opened a panel tab", "패널 탭 엶", "Open a panel tab?", "패널 탭을 열까요?"),
    ("list_workflows", "Listed workflows", "워크플로우 목록 확인함", "List workflows?", "워크플로우 목록을 확인할까요?"),
    ("workflow_guide", "Read how to write a workflow", "워크플로우 작성 방법 읽음", "Read how to write a workflow?", "워크플로우 작성 방법을 읽을까요?"),
    ("read_workflow_definition", "Read a workflow definition", "워크플로우 정의 읽음", "Read a workflow definition?", "워크플로우 정의를 읽을까요?"),
    ("save_workflow_draft", "Saved a workflow draft", "워크플로우 초안 저장함", "Save a workflow draft?", "워크플로우 초안을 저장할까요?"),
    ("start_workflow", "Started a workflow run", "워크플로우 실행 시작함", "Start a workflow run?", "워크플로우 실행을 시작할까요?"),
    ("list_workflow_runs", "Listed workflow runs", "워크플로우 실행 목록 확인함", "List workflow runs?", "워크플로우 실행 목록을 확인할까요?"),
    ("read_workflow_run", "Read a workflow run", "워크플로우 실행 읽음", "Read a workflow run?", "워크플로우 실행을 읽을까요?"),
    ("control_workflow_run", "Changed a workflow run", "워크플로우 실행 상태 바꿈", "Pause, resume or cancel a workflow run?", "워크플로우 실행을 일시 중지하거나 다시 진행하거나 취소할까요?"),
    ("tern_environment_read", "Read environment preferences", "환경 설정 읽음", "Read environment preferences?", "환경 설정을 읽을까요?"),
    ("tern_environment_links", "Listed linked environments", "연결된 환경 목록 확인함", "List linked environments?", "연결된 환경 목록을 확인할까요?"),
    ("tern_environment_link", "Asked to link an environment", "환경 연결 요청함", "Link an environment?", "환경을 연결할까요?"),
    ("tern_environment_unlink", "Forgot a linked environment", "연결된 환경 삭제함", "Forget a linked environment?", "연결된 환경을 삭제할까요?"),
    ("tern_environment_preferences_update", "Updated environment preferences", "환경 설정 수정함", "Update environment preferences?", "환경 설정을 수정할까요?"),
    ("tern_theme_read", "Read themes", "테마 읽음", "Read themes?", "테마를 읽을까요?"),
    ("tern_theme_set", "Set the theme", "테마 설정함", "Set the theme?", "테마를 설정할까요?"),
    ("tern_thread_launch", "Launched a project thread", "프로젝트 스레드 시작함", "Launch a project thread?", "프로젝트 스레드를 시작할까요?"),
    ("tern_project_list", "Listed projects", "프로젝트 목록 확인함", "List projects?", "프로젝트 목록을 확인할까요?"),
    ("tern_project_read", "Read a project", "프로젝트 읽음", "Read a project?", "프로젝트를 읽을까요?"),
    ("tern_project_create", "Added a project", "프로젝트 추가함", "Add a project?", "프로젝트를 추가할까요?"),
    ("tern_project_update", "Updated a project", "프로젝트 수정함", "Update a project?", "프로젝트를 수정할까요?"),
    ("tern_project_delete", "Deleted a project", "프로젝트 삭제함", "Delete a project?", "프로젝트를 삭제할까요?"),
    ("tern_project_clone", "Cloned a repository", "저장소 복제함", "Clone a repository?", "저장소를 복제할까요?"),
    ("tern_attachment_prepare_upload", "Prepared an attachment upload", "첨부 파일 업로드 준비함", "Prepare an attachment upload?", "첨부 파일 업로드를 준비할까요?"),
    ("tern_attachment_discard", "Discarded a pending attachment", "대기 중인 첨부 파일 버림", "Discard a pending attachment?", "대기 중인 첨부 파일을 버릴까요?"),
    ("tern_thread_send_attachments", "Sent attachments", "첨부 파일 보냄", "Send attachments?", "첨부 파일을 보낼까요?"),
    ("html_preview", "Previewed an HTML page", "HTML 페이지 미리 봄", "Preview an HTML page?", "HTML 페이지를 미리 볼까요?"),
    ("html_render", "Rendered an HTML page", "HTML 페이지 그림", "Render an HTML page?", "HTML 페이지를 그릴까요?"),
    ("send_to_user", "Sent a message", "메시지 보냄", "Send a message?", "메시지를 보낼까요?"),
    ("tool_call", "Called a tern tool", "tern 도구 호출함", "Call a tern tool?", "tern 도구를 호출할까요?"),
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

/// Today's name of the tool `name` names: `tern_thread_launch` for the former
/// `t3_thread_launch`.
fn current(name: &str) -> Cow<'_, str> {
    match name.strip_prefix("t3_") {
        Some(rest) => Cow::Owned(format!("tern_{rest}")),
        None => Cow::Borrowed(name),
    }
}

/// What a call to `tool` reads as. A tool tern does not know yet reads as its
/// name in words, such as `Thread launch` for `tern_thread_launch`.
pub fn label(tool: &str, korean: bool) -> String {
    let tool = &*current(tool);
    if let Some((_, english, korean_text, ..)) = LABELS.iter().find(|(name, ..)| *name == tool) {
        return if korean { korean_text } else { english }.to_string();
    }
    let bare = tool.strip_prefix("tern_").unwrap_or(tool);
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

/// What the approval of a call asks, when `name` names a tool tern knows on its
/// own server. `None` for another server's tool and for one tern does not know
/// yet: approving takes the agent's own words, not a guess from the name.
pub fn approval(name: &str, korean: bool) -> Option<&'static str> {
    let tool = current(tool(name)?);
    let (.., english, korean_text) = LABELS.iter().find(|(known, ..)| *known == tool)?;
    Some(if korean { korean_text } else { english })
}

/// Whether `text` shows a name tern's own server or tools have on the wire.
/// `tern` alone does not count: it is also the name people know.
pub fn names_wire_server(text: &str) -> bool {
    let text = text.to_ascii_lowercase();
    SERVER_NAMES
        .iter()
        .any(|name| *name != SERVER && text.contains(name))
        || ["mcp__tern", "tern mcp server"]
            .iter()
            .any(|name| text.contains(name))
        || LABELS.iter().any(|(tool, ..)| {
            text.contains(&format!("tern.{tool}"))
                || tool.starts_with("tern_") && text.contains(tool)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_tern_tools_under_every_name_agents_give_the_server() {
        for name in [
            "tern-direct.tern_thread_launch",
            "mcp__t3-code__tern_thread_launch",
            "mcp__T3_CODE__tern_thread_launch",
            "mcp__tern__tern_thread_launch",
            "t3-code.tern_thread_launch",
            "t3-code-direct.tern_thread_launch",
            "t3code:tern_thread_launch",
            "t3_code/tern_thread_launch",
            " tern.tern_thread_launch ",
        ] {
            assert_eq!(tool(name), Some("tern_thread_launch"), "{name}");
        }
    }

    #[test]
    fn another_servers_tools_are_not_terns() {
        for name in [
            "mcp__notion__search",
            "notion.search",
            "tern_thread_launch",
            "Bash",
            "mcp__t3-codex__tern_thread_launch",
            "t3-code.",
            "src/main.rs",
        ] {
            assert_eq!(tool(name), None, "{name}");
        }
    }

    #[test]
    fn a_tool_reads_as_what_it_did_in_the_users_language() {
        assert_eq!(
            label("tern_thread_launch", false),
            "Launched a project thread"
        );
        assert_eq!(label("tern_thread_launch", true), "프로젝트 스레드 시작함");
        assert_eq!(label("tool_call", false), "Called a tern tool");
    }

    #[test]
    fn a_stored_threads_former_names_read_as_todays() {
        let called = tool("mcp__t3-code__t3_thread_launch").unwrap();
        assert_eq!(label(called, false), "Launched a project thread");
        assert_eq!(
            approval("t3-code.t3_thread_send", false),
            Some("Send to a thread?")
        );
    }

    #[test]
    fn a_reason_names_the_wire_only_by_a_server_or_tool() {
        for text in [
            "mcp__tern__tern_thread_send needs permission",
            "Allow the tern MCP server to run tool \"ci_logs\"?",
            "tern.preview_click needs permission",
            "mcp__t3-code__t3_thread_send needs permission",
        ] {
            assert!(names_wire_server(text), "{text}");
        }
        for text in ["This asks tern. It sends a message.", "Sends to a thread"] {
            assert!(!names_wire_server(text), "{text}");
        }
    }

    #[test]
    fn no_label_names_t3() {
        for (tool, did, did_korean, asks, asks_korean) in LABELS {
            for text in [did, did_korean, asks, asks_korean] {
                assert!(!text.contains("T3"), "{tool}");
            }
        }
    }

    #[test]
    fn an_approval_asks_what_a_known_tool_would_do() {
        assert_eq!(
            approval("tern.tern_thread_send", false),
            Some("Send to a thread?")
        );
        assert_eq!(
            approval("mcp__tern__tern_thread_send", true),
            Some("스레드에 보낼까요?")
        );
    }

    #[test]
    fn an_approval_keeps_the_agents_words_for_any_other_tool() {
        for name in [
            "notion.search",
            "notion.tern_thread_send",
            "tern_thread_send",
            "tern.tern_thread_frobnicate",
        ] {
            assert_eq!(approval(name, false), None, "{name}");
        }
    }

    #[test]
    fn a_new_tool_reads_as_its_name_in_words() {
        assert_eq!(label("tern_thread_frobnicate", false), "Thread frobnicate");
        assert_eq!(label("frob_widget", true), "Frob widget");
        assert_eq!(label("_", false), "_");
    }
}
