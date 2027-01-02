//! The servers' text, in English and Korean: the connect form, what it says
//! about the local server, and the folder browser. `docs/l10n.md`
//! governs how it reads.

#[cfg(not(target_family = "wasm"))]
use tern_core::transport::ReachError;
use tern_l10n::{Locale, by_platform, mac_or};

#[cfg(not(target_family = "wasm"))]
use crate::pairing::PairingError;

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
    /// tern did not dial a server because its address is not encrypted.
    pub server_unencrypted: fn(&str) -> String,
    pub session_unreadable: fn(&str) -> String,
    pub session_remove_failed: fn(&str) -> String,
    /// Why pairing failed. Not in a browser, which leaves out `pairing`: a page
    /// exchanges its code by a request of its own (docs/web.md).
    #[cfg(not(target_family = "wasm"))]
    pub pairing_error: fn(&PairingError) -> String,
    /// The question before tern forgets a server, by its name.
    pub remove_server_title: &'static str,
    pub remove_server_body: fn(&str) -> String,
    pub remove: &'static str,
    /// The connect form's card for the local server while tern does not
    /// follow it.
    pub local_offer: &'static str,
    pub local_add: &'static str,
    /// Pairing from the connect form with the local server.
    pub local_pair_refused: &'static str,
    /// tern's server would not start, with why.
    pub own_not_started: fn(&str) -> String,
    /// tern's server keeps stopping, with how it last exited and where its
    /// log is.
    pub own_stopped: fn(&str, &str) -> String,
    /// No Node to run tern's server.
    pub own_no_node: &'static str,
    /// The start screen while the lack of Node holds tern to it.
    pub lock_title: &'static str,
    pub lock_help: &'static str,
    pub lock_download: &'static str,
    pub lock_download_url: &'static str,
    pub lock_settings: &'static str,
    pub lock_look_again: &'static str,
    /// Why most sections of the settings are off meanwhile.
    pub lock_other_settings: &'static str,
    pub add_project: &'static str,
    pub add_project_prompt: &'static str,
    /// The folder browser's button to the folder above.
    pub folder_up: &'static str,
    /// Shown in place of folders for a path the server cannot list.
    pub folder_path_hint: &'static str,
    pub no_folders: &'static str,
    pub loading_folders: &'static str,
    /// Why something of a server cannot be done, or listed.
    pub server_gone: &'static str,
    /// The Node setting under Local server.
    pub setting_node: &'static str,
    pub setting_node_help: &'static str,
    pub setting_node_keywords: &'static str,
    pub node_found: fn(&str, &str) -> String,
    pub node_too_old: fn(&str, &str) -> String,
    pub node_none: &'static str,
    pub node_choose_prompt: &'static str,

    // Words other features show too.
    pub cli_automatic: &'static str,
    pub cli_checking: &'static str,
    pub cli_failed: fn(&str, &str) -> String,
    pub cli_missing: &'static str,
    pub cli_not_executable: &'static str,
    pub choose_ellipsis: &'static str,
    pub reset_to_automatic: &'static str,
}

static EN: Text = Text {
    connect_heading: "Connect to a server",
    add_server_heading: "Add a server",
    connect_help: "Paste the pairing link from the server on the other machine. A server address and a code work too.",
    server_placeholder: "Server, such as server.example.com",
    code_placeholder: "Pairing link or code",
    connect: "Connect",
    connecting: "Connecting…",
    cancel: "Cancel",
    connected_but_unsaved: |error| format!("Connected, but could not save it: {error}"),
    session_rejected: "The server no longer accepts this session. Pair again.",
    server_session_rejected: |name| {
        format!("{name} no longer accepts this session. Pair again to use it.")
    },
    server_unencrypted: |name| {
        format!(
            "tern didn't connect to {name} because its address isn't encrypted. Remove the server and pair again with an address that starts with wss:// or https://."
        )
    },
    session_unreadable: |error| format!("Could not read the saved session. {error}."),
    session_remove_failed: |error| format!("Could not remove the saved connection. {error}."),
    #[cfg(not(target_family = "wasm"))]
    pairing_error: PairingError::to_string,
    remove_server_title: "Remove server?",
    remove_server_body: |name| {
        format!(
            "tern forgets its session with {name} and stops connecting to it. Its projects and threads stay on the server. Pair again to use it."
        )
    },
    remove: "Remove",
    local_offer: mac_or(
        "tern runs a server on this Mac for you.",
        "tern runs a local server.",
    ),
    local_add: mac_or("Use this Mac", "Use this computer"),
    local_pair_refused: mac_or(
        "tern runs the server on this Mac itself, so there's nothing to pair with here. Choose ‘Use this Mac’, or pair with a server on another machine.",
        "You don't need to pair with the server on this computer. Choose ‘Use this computer’ to connect, or pair with a server on another machine.",
    ),
    own_not_started: |reason| {
        let computer = mac_or("this Mac", "this computer");
        format!("tern's server on {computer} didn't start: {reason}")
    },
    own_stopped: |status, log| {
        let computer = mac_or("this Mac", "this computer");
        format!("tern's server on {computer} keeps stopping ({status}). Its log is in {log}.")
    },
    own_no_node: "Node isn't installed or is too old. Install Node 18.14 or later, or choose it under ‘Local server’ in Settings",
    lock_title: "tern needs Node.js",
    lock_help: mac_or(
        "Starting tern's server on this Mac takes Node.js 18.14 or later. Install it, or choose where it is. tern checks again when you come back to it.",
        "Starting tern's server on this computer takes Node.js 18.14 or later. Install it, or choose where it is. tern checks again when you come back to it.",
    ),
    lock_download: "Download Node.js",
    lock_download_url: "https://nodejs.org/en/download",
    lock_settings: "Local server settings",
    lock_look_again: "Check again",
    lock_other_settings: "The rest of the settings open once tern finds Node.js 18.14 or later.",
    add_project: "Add project",
    add_project_prompt: "Add",
    folder_up: "Enclosing folder",
    folder_path_hint: "Type a full path, or one that starts with ~/.",
    no_folders: "No folders here.",
    loading_folders: "Loading folders…",
    server_gone: "The server was removed.\nAdd it again, then retry.",
    setting_node: "Node path",
    setting_node_help: by_platform(
        "The node command tern's server runs the agents with. Leave it empty to look on PATH, in Homebrew and in mise, nvm, Volta and fnm.",
        "The node command tern's server runs the agents with. Leave it empty to look on PATH, where Node.js installs itself and in mise, nvm, Volta and fnm.",
        "The node command tern's server runs the agents with. Leave it empty to look on PATH, in /usr/local/bin and in mise, nvm, Volta and fnm.",
    ),
    setting_node_keywords: "node nodejs path binary command local server tern-server bridge agents",
    node_found: |version, path| format!("Found Node {version} at {path}."),
    node_too_old: |version, path| {
        format!("Node {version} at {path} is too old. tern's own server needs Node 18.14 or later.")
    },
    node_none: "No node command found. Install Node 18.14 or later, or choose where it is.",
    node_choose_prompt: "Choose the node command",

    // Words other features show too.
    cli_automatic: "Automatic",
    cli_checking: "Checking…",
    cli_failed: |path, error| format!("Cannot run {path}: {error}"),
    cli_missing: "there is no file there",
    cli_not_executable: "it is not a program",
    choose_ellipsis: "Choose…",
    reset_to_automatic: "Reset to Automatic",
};

static KO: Text = Text {
    connect_heading: "서버에 연결",
    add_server_heading: "서버 추가",
    connect_help: "다른 컴퓨터의 서버에서 받은 페어링 링크를 붙여 넣으세요. 서버 주소와 코드로도 연결할 수 있어요.",
    server_placeholder: "서버 (예: server.example.com)",
    code_placeholder: "페어링 링크 또는 코드",
    connect: "연결",
    connecting: "연결 중…",
    cancel: "취소",
    connected_but_unsaved: |error| format!("연결했지만 저장하지 못했어요: {error}"),
    session_rejected: "서버가 이 세션을 거부했어요. 다시 페어링하세요.",
    server_session_rejected: |name| {
        format!("“{name}” 서버가 세션을 거부했어요. 다시 페어링하세요.")
    },
    server_unencrypted: |name| {
        format!(
            "“{name}” 서버의 주소가 암호화되지 않아 연결하지 않았어요. 서버를 제거하고 wss:// 또는 https://로 시작하는 주소로 다시 페어링하세요."
        )
    },
    session_unreadable: |error| format!("저장된 세션을 읽지 못했어요. {error}."),
    session_remove_failed: |error| format!("저장된 연결을 삭제하지 못했어요. {error}."),
    #[cfg(not(target_family = "wasm"))]
    pairing_error: |error| {
        match error {
        PairingError::NoServer => "서버 주소를 입력하세요".to_owned(),
        PairingError::NoCode => "페어링 코드나 링크를 입력하세요".to_owned(),
        PairingError::BadServer(server) => format!("“{server}”은(는) 올바른 서버 주소가 아니에요"),
        PairingError::Expired => "페어링 코드가 틀렸거나 이미 쓰였거나 만료됐어요".to_owned(),
        PairingError::Refused(reason) => format!("서버가 페어링 코드를 거부했어요: {reason}"),
        PairingError::Limited(seconds) if *seconds <= 60 => {
            format!("페어링을 너무 많이 시도했어요. {seconds}초 뒤에 다시 시도하세요")
        }
        PairingError::Limited(seconds) => format!(
            "페어링을 너무 많이 시도했어요. {}분 뒤에 다시 시도하세요",
            seconds.div_ceil(60)
        ),
        PairingError::Unreachable(reason) => format!("서버에 연결할 수 없어요: {reason}"),
        PairingError::Reach(error) => match error {
            ReachError::Invalid(server) => {
                format!("“{server}”은(는) 올바른 서버 주소가 아니에요")
            }
            ReachError::Unencrypted(server) => format!(
                "“{server}”은(는) 암호화되지 않은 주소라 연결하지 않아요. wss:// 또는 https://로 시작하는 주소를 입력하세요"
            ),
            ReachError::NoTls => "서버가 HTTPS를 쓰지 않아요. 리버스 프록시 등으로 서버에 HTTPS를 설정하고 그 주소를 입력하세요".to_owned(),
            ReachError::Untrusted => "이 컴퓨터가 서버의 인증서를 신뢰하지 않아요. 인증서를 발급한 인증 기관을 이 컴퓨터의 신뢰하는 인증서에 추가하고 다시 시도하세요".to_owned(),
            ReachError::BadCertificate(reason) => format!("서버의 인증서가 올바르지 않아요: {reason}"),
            ReachError::NoAuthorities => "이 컴퓨터가 신뢰하는 인증서를 읽지 못했어요. 인증서가 설치되어 있는지 확인하고 tern을 다시 시작한 뒤 시도하세요".to_owned(),
        },
    }
    },
    remove_server_title: "서버를 제거할까요?",
    remove_server_body: |name| {
        format!(
            "“{name}” 서버의 세션을 지우고 더 이상 연결하지 않아요. 프로젝트와 스레드는 서버에 그대로 남아요. 다시 쓰려면 다시 페어링하세요."
        )
    },
    remove: "제거",
    local_offer: mac_or(
        "tern이 이 Mac에서 서버를 실행해요.",
        "tern이 이 컴퓨터에서 서버를 실행해요.",
    ),
    local_add: mac_or("이 Mac 사용", "이 컴퓨터 사용"),
    local_pair_refused: mac_or(
        "이 Mac의 서버는 tern이 직접 실행해서 페어링할 필요가 없어요. ‘이 Mac 사용’을 누르거나 다른 컴퓨터의 서버와 페어링하세요.",
        "이 컴퓨터의 서버는 페어링할 필요가 없어요. ‘이 컴퓨터 사용’을 누르거나 다른 컴퓨터의 서버와 페어링하세요.",
    ),
    own_not_started: |reason| {
        let computer = mac_or("이 Mac", "이 컴퓨터");
        format!("{computer}에서 tern 서버를 시작하지 못했어요: {reason}")
    },
    own_stopped: |status, log| {
        let computer = mac_or("이 Mac", "이 컴퓨터");
        format!("{computer}의 tern 서버가 계속 멈춰요({status}). 로그는 {log}에 있어요.")
    },
    own_no_node: "Node가 없거나 너무 오래된 버전이에요. Node 18.14 이상을 설치하거나 설정의 ‘로컬 서버’에서 위치를 선택하세요",
    lock_title: "Node.js가 필요해요",
    lock_help: mac_or(
        "이 Mac에서 tern 서버를 시작하려면 Node.js 18.14 이상이 필요해요. Node.js를 설치하거나 위치를 선택하세요. 설치한 뒤 tern으로 돌아오면 자동으로 다시 확인해요.",
        "이 컴퓨터에서 tern 서버를 시작하려면 Node.js 18.14 이상이 필요해요. Node.js를 설치하거나 위치를 선택하세요. 설치한 뒤 tern으로 돌아오면 자동으로 다시 확인해요.",
    ),
    lock_download: "Node.js 다운받기",
    lock_download_url: "https://nodejs.org/ko/download",
    lock_settings: "로컬 서버 설정",
    lock_look_again: "다시 확인",
    lock_other_settings: "나머지 설정은 tern이 Node.js 18.14 이상을 찾으면 열 수 있어요.",
    add_project: "프로젝트 추가",
    add_project_prompt: "추가",
    folder_up: "상위 폴더",
    folder_path_hint: "전체 경로나 ~/로 시작하는 경로를 입력하세요.",
    no_folders: "폴더가 없어요.",
    loading_folders: "폴더를 불러오는 중…",
    server_gone: "서버가 제거됐어요.\n서버를 다시 추가한 뒤 시도해 주세요.",
    setting_node: "Node 경로",
    setting_node_help: by_platform(
        "tern 서버가 에이전트를 실행할 때 쓰는 node 명령의 위치예요. 비워 두면 PATH와 Homebrew, mise, nvm, Volta, fnm에서 찾아요.",
        "tern 서버가 에이전트를 실행할 때 쓰는 node 명령의 위치예요. 비워 두면 PATH와 Node.js 기본 설치 위치, mise, nvm, Volta, fnm에서 찾아요.",
        "tern 서버가 에이전트를 실행할 때 쓰는 node 명령의 위치예요. 비워 두면 PATH와 /usr/local/bin, mise, nvm, Volta, fnm에서 찾아요.",
    ),
    setting_node_keywords: "node nodejs 경로 명령 실행 파일 로컬 서버 tern-server 에이전트",
    node_found: |version, path| format!("{path}에서 Node {version} 버전을 찾았어요."),
    node_too_old: |version, path| {
        format!(
            "{path}의 Node {version} 버전은 너무 오래됐어요. tern 자체 서버에는 Node 18.14 이상이 필요해요."
        )
    },
    node_none: "node 명령을 찾지 못했어요. Node 18.14 이상을 설치하거나 node 위치를 직접 선택하세요.",
    node_choose_prompt: "node 명령 선택",

    // Words other features show too.
    cli_automatic: "자동",
    cli_checking: "확인하는 중…",
    cli_failed: |path, error| format!("{path}을(를) 실행할 수 없어요: {error}"),
    cli_missing: "그 위치에 파일이 없어요",
    cli_not_executable: "실행할 수 있는 프로그램이 아니에요",
    choose_ellipsis: "선택…",
    reset_to_automatic: "자동으로 되돌리기",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_local_server_is_on_this_computer_as_its_system_calls_it() {
        for (locale, computer) in [
            (Locale::English, mac_or("this Mac", "this computer")),
            (Locale::Korean, mac_or("이 Mac", "이 컴퓨터")),
        ] {
            let t = text(locale);
            for line in [
                t.local_add.to_owned(),
                t.local_pair_refused.to_owned(),
                (t.own_not_started)("no port"),
                (t.own_stopped)("1", "server.log"),
                t.lock_help.to_owned(),
            ] {
                assert!(line.contains(computer), "{line}");
            }
            // Where tern looks for Node besides `PATH` on each system.
            assert!(t.setting_node_help.contains(by_platform(
                "Homebrew",
                "Node.js",
                "/usr/local/bin"
            )));
            for manager in ["mise", "nvm", "Volta", "fnm"] {
                assert!(t.setting_node_help.contains(manager), "{manager}");
            }
        }
    }
}
