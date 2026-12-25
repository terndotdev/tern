//! The section's text, in English and Korean. `docs/l10n.md` governs how it
//! reads.

use gpui_kit::App;
use tern_backup::Part;
use tern_protocol::backup::{BackupAgent, BackupErrorReason, BackupLeftOutReason, BackupSection};

/// The section's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

pub struct Text {
    pub title: &'static str,
    pub help: &'static str,
    pub keywords: &'static str,
    pub connect: &'static str,

    // The parts, on both sides.
    pub app: [&'static str; 2],
    pub server: [&'static str; 2],
    pub chats: [&'static str; 2],
    pub agents: &'static str,
    pub agents_help: &'static str,

    pub export: &'static str,
    pub export_help: &'static str,
    pub export_button: &'static str,
    pub exporting: &'static str,
    pub reading: &'static str,
    pub threads_running: fn(u32) -> String,
    /// The size, in units.
    pub exported: fn(&str) -> String,
    pub left_out: fn(usize) -> String,
    pub left_credential: &'static str,
    pub left_link: &'static str,
    pub left_large: &'static str,
    pub left_unreadable: &'static str,

    pub import: &'static str,
    pub import_help: &'static str,
    pub open: &'static str,
    pub open_prompt: &'static str,
    pub opening: &'static str,
    /// When the file was made and the version of tern that made it.
    pub made: fn(&str, &str) -> String,
    /// The projects and threads in the file.
    pub holds: fn(u32, u32) -> String,
    pub home: &'static str,
    pub projects: &'static str,
    pub projects_help: &'static str,
    pub projects_found: fn(usize) -> String,
    pub project_missing: &'static str,
    pub choose_folder: &'static str,
    pub after: &'static str,
    /// The projects and threads here now.
    pub here: fn(u32, u32) -> String,
    pub here_settings: &'static str,
    pub turned_off: fn(u32) -> String,
    pub sign_in: &'static str,
    pub enter_again: fn(usize) -> String,
    pub commands: fn(usize) -> String,
    pub replaces: fn(usize) -> String,
    pub show_more: fn(usize) -> String,
    pub show_less: &'static str,
    pub replaces_help: &'static str,
    pub agree: &'static str,
    /// Beside the button, since the box may be out of sight.
    pub agree_first: &'static str,
    pub import_button: &'static str,
    pub preparing: &'static str,
    pub confirm_title: &'static str,
    pub confirm_body: &'static str,
    pub confirm: &'static str,
    pub cancel: &'static str,
    pub staged: &'static str,
    pub restart: &'static str,

    pub last: &'static str,
    /// When it was taken in.
    pub last_done: fn(&str) -> String,
    pub last_failed: fn(&str) -> String,
    pub show_backup: &'static str,
    pub reveal: &'static str,

    // The dialog after the restart.
    pub done_title: &'static str,
    pub done_body: &'static str,
    pub failed_title: &'static str,
    pub failed_body: &'static str,
    pub stuck_title: &'static str,
    pub stuck_body: &'static str,
    pub ok: &'static str,

    pub lost: &'static str,
    pub other: &'static str,
    pub reasons: fn(BackupErrorReason) -> &'static str,
}

impl Text {
    /// A part's name and what is in it.
    pub fn part(&self, part: Part) -> [&'static str; 2] {
        match part {
            Part::Section(BackupSection::App) => self.app,
            Part::Section(BackupSection::Server) => self.server,
            Part::Section(BackupSection::Chats) => self.chats,
            Part::Agent(BackupAgent::Claude) => ["Claude Code", "`~/.claude`"],
            Part::Agent(BackupAgent::Codex) => ["Codex", "`~/.codex`"],
            Part::Agent(BackupAgent::Gemini) => ["Gemini CLI", "`~/.gemini`"],
        }
    }

    pub fn left(&self, reason: BackupLeftOutReason) -> &'static str {
        match reason {
            BackupLeftOutReason::Credential => self.left_credential,
            BackupLeftOutReason::Link => self.left_link,
            BackupLeftOutReason::TooLarge => self.left_large,
            BackupLeftOutReason::Unreadable => self.left_unreadable,
        }
    }
}

fn counted(count: u32, one: &str, many: &str) -> String {
    format!("{count} {}", if count == 1 { one } else { many })
}

pub static EN: Text = Text {
    title: "Backup and migration",
    help: "Move tern’s settings and conversations to another computer in one file.",
    keywords: "backup export import migrate migration move transfer computer restore",
    connect: "Available once tern is connected to this computer’s server.",

    app: [
        "App settings",
        "Themes, shortcuts, the servers you added and the list of Claude accounts",
    ],
    server: [
        "Server settings",
        "Agents, skills, hooks, MCP servers and workflows",
    ],
    chats: [
        "Projects and conversations",
        "Threads, attachments and automations",
    ],
    agents: "Agent CLI settings",
    agents_help: "Instructions, skills and settings each CLI keeps in the home folder, outside of tern.",

    export: "Export",
    export_help: "Sign-ins and tokens are never in the file, so you sign in again on the new computer. A key pasted into a conversation stays in it, so keep the file safe.",
    export_button: "Export…",
    exporting: "Exporting…",
    reading: "Looking at what there is to export…",
    threads_running: |count| {
        format!(
            "{} running. Conversations can be exported once {} done.",
            counted(count, "thread is", "threads are"),
            if count == 1 { "it is" } else { "they are" },
        )
    },
    exported: |size| format!("Saved the backup file ({size})."),
    left_out: |count| format!("Left out {}", counted(count as u32, "item", "items")),
    left_credential: "Holds a sign-in or a token",
    left_link: "Links to a place outside of the home folder",
    left_large: "Larger than 10 MB",
    left_unreadable: "Could not be read, or has a name other computers cannot use",

    import: "Import",
    import_help: "Open a backup file made on another computer. Nothing changes until you have seen what it brings.",
    open: "Open Backup File…",
    open_prompt: "Open",
    opening: "Checking the file…",
    made: |at, version| format!("Made with tern {version} ({at})"),
    holds: |projects, threads| {
        format!(
            "{} and {}",
            counted(projects, "project", "projects"),
            counted(threads, "thread", "threads")
        )
    },
    home: "Home folder",
    projects: "Project folders",
    projects_help: "tern did not find these on this computer. If one is somewhere else, choose its folder.",
    projects_found: |count| format!("{} found", counted(count as u32, "project", "projects")),
    project_missing: "No such folder",
    choose_folder: "Choose Folder…",
    after: "When you import",
    here: |projects, threads| {
        format!(
            "{} and {} on this computer move to a backup folder.",
            counted(projects, "project", "projects"),
            counted(threads, "thread", "threads")
        )
    },
    here_settings: "The settings on this computer move to a backup folder.",
    turned_off: |count| {
        format!(
            "{} turned off. Turn on the ones you want on this computer.",
            counted(
                count,
                "automation or workflow arrives",
                "automations and workflows arrive"
            )
        )
    },
    sign_in: "Every account and server needs signing in again.",
    enter_again: |count| {
        format!(
            "{} to enter again after importing",
            counted(count as u32, "item", "items")
        )
    },
    commands: |count| {
        format!(
            "{} that agents may run on this computer",
            counted(count as u32, "command", "commands")
        )
    },
    replaces: |count| {
        format!(
            "{} replaced",
            counted(
                count as u32,
                "file outside of tern is",
                "files outside of tern are"
            )
        )
    },
    show_more: |count| format!("Show {count} more"),
    show_less: "Show less",
    replaces_help: "The files there now move to the backup folder.",
    agree: "Replace these files with the ones in the backup",
    agree_first: "Check the replaced files at the bottom.",
    import_button: "Import and Restart…",
    preparing: "Preparing…",
    confirm_title: "Replace what is here with the backup?",
    confirm_body: "tern restarts to apply the backup. Nothing here is deleted: your current data moves to a backup folder.",
    confirm: "Import and Restart",
    cancel: "Cancel",
    staged: "Ready. Restart tern to apply the backup.",
    restart: "Restart",

    last: "Last import",
    last_done: |at| format!("Imported ({at})"),
    last_failed: |at| format!("Import failed ({at}). Nothing changed."),
    show_backup: "Show Backup Folder",
    reveal: if cfg!(target_os = "macos") {
        "Reveal in Finder"
    } else if cfg!(target_os = "windows") {
        "Show in File Explorer"
    } else {
        "Show in File Manager"
    },

    done_title: "Import finished",
    done_body: "Sign in to your agents again in ‘Providers’ in the settings. What was here before is in the backup folder.",
    failed_title: "Could not import the backup",
    failed_body: "Everything on this computer stayed as it was.",
    stuck_title: "The import is not finished",
    stuck_body: "Restart tern to finish it.",
    ok: "OK",

    lost: "tern lost the connection to this computer’s server. Try again.",
    other: "The server could not do this.",
    reasons: |reason| match reason {
        BackupErrorReason::NotAllowed => "Only the tern app on this computer can do this.",
        BackupErrorReason::Running => {
            "Threads are running. Try again once they are done or stopped."
        }
        BackupErrorReason::Nothing => "Choose at least one item.",
        BackupErrorReason::NotABackup => "This is not a tern backup file.",
        BackupErrorReason::OtherVersion => {
            "Another version of tern made this file. Update tern on both computers and export again."
        }
        BackupErrorReason::Damaged => {
            "The file is damaged. Copy it again, or export it again on the other computer."
        }
        BackupErrorReason::Unsafe => {
            "The file names a place tern does not write to, so it was not opened. Someone else may have changed it."
        }
        BackupErrorReason::Replaces => {
            "Files on this computer changed since you opened the backup file. Open it again."
        }
        BackupErrorReason::Folder => "This folder cannot be used. Choose another one.",
        BackupErrorReason::Expired => "Open the backup file again.",
        BackupErrorReason::Disk => "A file could not be read or written.",
    },
};

pub static KO: Text = Text {
    title: "백업 및 마이그레이션",
    help: "tern의 설정과 대화를 파일 하나에 담아 다른 컴퓨터로 옮겨요.",
    keywords: "백업 내보내기 가져오기 마이그레이션 이전 옮기기 복원 새 컴퓨터",
    connect: "이 컴퓨터의 서버에 연결되면 사용할 수 있어요.",

    app: ["앱 설정", "테마, 단축키, 추가한 서버, Claude 계정 목록"],
    server: ["서버 설정", "에이전트, 스킬, 훅, MCP 서버, 워크플로우"],
    chats: ["프로젝트와 대화", "스레드, 첨부 파일, 자동화"],
    agents: "에이전트 CLI 설정",
    agents_help: "각 CLI가 홈 폴더에 저장한 지침, 스킬, 설정이에요. tern 밖의 파일이에요.",

    export: "내보내기",
    export_help: "로그인 정보와 토큰은 파일에 담지 않아요. 새 컴퓨터에서 다시 로그인하세요. 대화에 붙여 넣은 키는 그대로 담기니 파일을 안전하게 보관하세요.",
    export_button: "내보내기…",
    exporting: "내보내는 중…",
    reading: "내보낼 항목을 확인하는 중…",
    threads_running: |count| {
        format!("스레드 {count}개가 실행 중이에요. 실행이 끝나면 대화를 내보낼 수 있어요.")
    },
    exported: |size| format!("백업 파일을 저장했어요 ({size})."),
    left_out: |count| format!("제외된 항목 {count}개"),
    left_credential: "로그인 정보나 토큰이 들어 있어요",
    left_link: "홈 폴더 밖으로 연결된 링크예요",
    left_large: "10 MB보다 커요",
    left_unreadable: "읽을 수 없거나 다른 컴퓨터에서 사용할 수 없는 이름이에요",

    import: "가져오기",
    import_help: "다른 컴퓨터에서 만든 백업 파일을 열어 보세요. 가져오기 전에 바뀌는 내용을 미리 확인할 수 있어요.",
    open: "백업 파일 열기…",
    open_prompt: "열기",
    opening: "파일을 확인하는 중…",
    made: |at, version| format!("tern {version}에서 만든 파일 ({at})"),
    holds: |projects, threads| format!("프로젝트 {projects}개, 스레드 {threads}개"),
    home: "홈 폴더",
    projects: "프로젝트 폴더",
    projects_help: "이 컴퓨터에서 찾지 못한 프로젝트예요. 다른 위치에 있으면 폴더를 선택하세요.",
    projects_found: |count| format!("찾은 프로젝트 {count}개"),
    project_missing: "폴더 없음",
    choose_folder: "폴더 선택…",
    after: "가져오면 바뀌는 내용",
    here: |projects, threads| {
        format!("기존 프로젝트 {projects}개와 스레드 {threads}개는 백업 폴더로 옮겨져요.")
    },
    here_settings: "기존 설정은 백업 폴더로 옮겨져요.",
    turned_off: |count| {
        format!(
            "자동화와 워크플로우 {count}개는 꺼진 상태로 가져와요. 이 컴퓨터에서 사용할 항목만 다시 켜세요."
        )
    },
    sign_in: "모든 계정과 서버에 다시 로그인해야 해요.",
    enter_again: |count| format!("가져온 뒤 다시 입력할 항목 {count}개"),
    commands: |count| format!("에이전트가 실행할 수 있는 명령 {count}개"),
    replaces: |count| format!("tern 밖에서 바뀌는 파일 {count}개"),
    show_more: |count| format!("{count}개 더 보기"),
    show_less: "접기",
    replaces_help: "기존 파일은 백업 폴더로 옮겨져요.",
    agree: "이 파일들을 백업 내용으로 바꾸기",
    agree_first: "바뀌는 파일을 맨 아래에서 확인하세요.",
    import_button: "가져오고 다시 시작…",
    preparing: "준비하는 중…",
    confirm_title: "기존 데이터를 백업 내용으로 바꿀까요?",
    confirm_body: "tern을 다시 시작하면서 가져와요. 기존 데이터는 삭제되지 않고 백업 폴더로 옮겨져요.",
    confirm: "가져오고 다시 시작",
    cancel: "취소",
    staged: "준비가 끝났어요. tern을 다시 시작하면 적용돼요.",
    restart: "다시 시작",

    last: "마지막으로 가져온 백업",
    last_done: |at| format!("{at}에 가져왔어요"),
    last_failed: |at| format!("{at} 가져오기에 실패했어요. 기존 데이터는 그대로예요."),
    show_backup: "백업 폴더 보기",
    reveal: if cfg!(target_os = "macos") {
        "Finder에서 보기"
    } else if cfg!(target_os = "windows") {
        "파일 탐색기에서 보기"
    } else {
        "파일 관리자에서 보기"
    },

    done_title: "백업을 가져왔어요",
    done_body: "설정의 ‘에이전트’에서 다시 로그인하세요. 기존 데이터는 백업 폴더에 보관되어 있어요.",
    failed_title: "백업을 가져오지 못했어요",
    failed_body: "기존 데이터는 그대로예요.",
    stuck_title: "가져오기가 아직 끝나지 않았어요",
    stuck_body: "tern을 다시 시작하면 이어서 완료돼요.",
    ok: "확인",

    lost: "이 컴퓨터의 서버와 연결이 끊겼어요. 다시 시도하세요.",
    other: "서버가 요청을 처리하지 못했어요.",
    reasons: |reason| match reason {
        BackupErrorReason::NotAllowed => "이 컴퓨터의 tern 앱에서만 사용할 수 있어요.",
        BackupErrorReason::Running => {
            "실행 중인 스레드가 있어요. 실행이 끝나거나 중지한 뒤 다시 시도하세요."
        }
        BackupErrorReason::Nothing => "항목을 하나 이상 선택하세요.",
        BackupErrorReason::NotABackup => "tern 백업 파일이 아니에요.",
        BackupErrorReason::OtherVersion => {
            "다른 버전의 tern에서 만든 파일이에요. 두 컴퓨터의 tern을 업데이트하고 다시 내보내세요."
        }
        BackupErrorReason::Damaged => {
            "파일이 손상됐어요. 파일을 다시 복사하거나 다른 컴퓨터에서 다시 내보내세요."
        }
        BackupErrorReason::Unsafe => {
            "허용되지 않은 경로가 포함되어 파일을 열지 않았어요. 변조된 파일일 수 있어요."
        }
        BackupErrorReason::Replaces => {
            "백업 파일을 연 뒤 이 컴퓨터의 파일이 변경됐어요. 백업 파일을 다시 열어 주세요."
        }
        BackupErrorReason::Folder => "이 폴더는 사용할 수 없어요. 다른 폴더를 선택하세요.",
        BackupErrorReason::Expired => "백업 파일을 다시 열어 주세요.",
        BackupErrorReason::Disk => "파일을 읽거나 저장하지 못했어요.",
    },
};
