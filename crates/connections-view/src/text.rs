//! The servers' text, in English and Korean: the connect form, what it says
//! about the server on this computer, and the folder browser. `docs/l10n.md`
//! governs how it reads.

use gpui_kit::App;
use tern_connections::pairing::PairingError;
use tern_l10n::Locale;

/// The servers' text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The servers' text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    pub connect_heading: &'static str,
    pub add_server_heading: &'static str,
    pub connect_help: &'static str,
    pub server_placeholder: &'static str,
    pub code_placeholder: &'static str,
    pub connect: &'static str,
    pub connecting: &'static str,
    pub cancel: &'static str,
    pub connected_but_unsaved: fn(&str) -> String,
    pub session_rejected: &'static str,
    pub server_session_rejected: fn(&str) -> String,
    pub session_unreadable: fn(&str) -> String,
    pub pairing_error: fn(&PairingError) -> String,
    /// The connect form's card for this computer's server while tern does not
    /// follow it.
    pub local_offer: &'static str,
    pub local_add: &'static str,
    /// Pairing from the connect form with a server on this computer.
    pub local_pair_refused: &'static str,
    /// tern's server would not start, with why.
    pub own_not_started: fn(&str) -> String,
    /// tern's server keeps stopping, with how it last exited.
    pub own_stopped: fn(&str, Option<&std::path::Path>) -> String,
    /// No Node to run tern's server.
    pub own_no_node: &'static str,
    pub add_project: &'static str,
    pub add_project_prompt: &'static str,
    /// The folder browser's button to the folder above.
    pub folder_up: &'static str,
    /// Shown in place of folders for a path the server cannot list.
    pub folder_path_hint: &'static str,
    pub no_folders: &'static str,
}

static EN: Text = Text {
    connect_heading: "Connect to a server",
    add_server_heading: "Add a server",
    connect_help: "Paste the pairing link from the server on the other machine. A server address and a code work too.",
    server_placeholder: "Server, such as 192.168.0.2:3773",
    code_placeholder: "Pairing link or code",
    connect: "Connect",
    connecting: "Connecting…",
    cancel: "Cancel",
    connected_but_unsaved: |error| format!("Connected, but could not save it: {error}"),
    session_rejected: "The server no longer accepts this session. Pair again.",
    server_session_rejected: |name| {
        format!("{name} no longer accepts this session, so it was removed. Pair again to use it.")
    },
    session_unreadable: |error| {
        format!(
            "Could not read the saved session from the credential store: {error}. Pair again to connect."
        )
    },
    pairing_error: PairingError::to_string,
    local_offer: "tern runs a server on this computer for you.",
    local_add: "Use this computer",
    local_pair_refused: "tern runs the server on this computer itself, so there's nothing to pair with here. Choose ‘Use this computer’, or pair with a server on another machine.",
    own_not_started: |reason| format!("tern's server on this computer didn't start: {reason}"),
    own_stopped: |status, path| {
        let mut text = format!("tern's local server keeps stopping ({status}).");
        if let Some(path) = path {
            text.push_str(&format!(" Log file: {}", path.display()));
        }
        text
    },
    own_no_node: "Node isn't installed or is too old. Install Node 24 or later, or choose it under ‘Local server’ in Settings",
    add_project: "Add project",
    add_project_prompt: "Add",
    folder_up: "Enclosing folder",
    folder_path_hint: "Type a path that starts with / or ~/.",
    no_folders: "No folders here.",
};

static KO: Text = Text {
    connect_heading: "서버에 연결",
    add_server_heading: "서버 추가",
    connect_help: "다른 컴퓨터의 서버에서 받은 페어링 링크를 붙여 넣으세요. 서버 주소와 코드로도 연결할 수 있어요.",
    server_placeholder: "서버 (예: 192.168.0.2:3773)",
    code_placeholder: "페어링 링크 또는 코드",
    connect: "연결",
    connecting: "연결 중…",
    cancel: "취소",
    connected_but_unsaved: |error| format!("연결했지만 저장하지 못했어요: {error}"),
    session_rejected: "서버가 이 세션을 거부했어요. 다시 페어링하세요.",
    server_session_rejected: |name| {
        format!(
            "“{name}” 서버가 세션을 거부해서 목록에서 제거했어요. 다시 쓰려면 다시 페어링하세요."
        )
    },
    session_unreadable: |error| {
        format!(
            "자격 증명 저장소에서 저장된 세션을 읽지 못했어요: {error}. 다시 페어링해서 연결하세요."
        )
    },
    pairing_error: |error| match error {
        PairingError::NoServer => "서버 주소를 입력하세요".to_owned(),
        PairingError::NoCode => "페어링 코드나 링크를 입력하세요".to_owned(),
        PairingError::BadServer(server) => format!("“{server}”은(는) 올바른 서버 주소가 아니에요"),
        PairingError::Expired => "페어링 코드가 틀렸거나 이미 쓰였거나 만료됐어요".to_owned(),
        PairingError::Refused(reason) => format!("서버가 페어링 코드를 거부했어요: {reason}"),
        PairingError::Unreachable(reason) => format!("서버에 연결할 수 없어요: {reason}"),
    },
    local_offer: "tern이 이 컴퓨터에서 서버를 실행해요.",
    local_add: "이 컴퓨터 사용",
    local_pair_refused: "이 컴퓨터의 서버는 tern이 직접 실행해서 페어링할 필요가 없어요. ‘이 컴퓨터 사용’을 누르거나 다른 컴퓨터의 서버와 페어링하세요.",
    own_not_started: |reason| format!("이 컴퓨터에서 tern 서버를 시작하지 못했어요: {reason}"),
    own_stopped: |status, path| {
        let mut text = format!("로컬 tern 서버가 계속 멈춰요({status}).");
        if let Some(path) = path {
            text.push_str(&format!(" 로그 위치: {}", path.display()));
        }
        text
    },
    own_no_node: "Node가 없거나 너무 오래된 버전이에요. Node 24 이상을 설치하거나 설정의 ‘로컬 서버’에서 위치를 선택하세요",
    add_project: "프로젝트 추가",
    add_project_prompt: "추가",
    folder_up: "상위 폴더",
    folder_path_hint: "/ 또는 ~/로 시작하는 경로를 입력하세요.",
    no_folders: "폴더가 없어요.",
};
