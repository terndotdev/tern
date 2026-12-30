//! The browser tab's text, in English and Korean: its controls, the find
//! bar, the local servers, and why a page did not load. The English is
//! upstream's preview panel's. `docs/l10n.md` governs how it reads.

use gpui_kit::App;
use tern_l10n::{Locale, by_platform, mac_or};
use tern_preview::access::{Permission, Problem};
use tern_preview::address::AddressError;
use tern_preview::discovery::StopFailure;
use tern_preview::failure::Failure;
use tern_protocol::preview::StopLocalServerError;

/// The browser tab's text in the language the window shows.
pub fn t(cx: &App) -> &'static Text {
    tern_ui::text::pick(cx, &EN, &KO)
}

/// The browser tab's text in `locale`.
pub fn text(locale: Locale) -> &'static Text {
    tern_l10n::pick(locale, &EN, &KO)
}

pub struct Text {
    /// The tab with nothing loaded, and the launcher's row.
    pub browser: &'static str,
    pub open_link: &'static str,
    pub copy_link: &'static str,
    pub cut: &'static str,
    pub copy: &'static str,
    pub paste: &'static str,
    pub select_all: &'static str,
    pub back: &'static str,
    pub forward: &'static str,
    pub refresh: &'static str,
    pub stop: &'static str,
    pub address: &'static str,
    pub open_in_browser: &'static str,
    pub find_in_page: &'static str,
    pub previous_match: &'static str,
    pub next_match: &'static str,
    pub close_find: &'static str,
    pub no_preview: &'static str,
    pub resetting_certificates: &'static str,
    pub restart_after_clear: &'static str,
    pub clear_certificates_failed: &'static str,
    pub reset_storage_failed: &'static str,
    pub isolated_pages: &'static str,
    pub cannot_restore: &'static str,
    pub permission_hint: &'static str,
    pub no_preview_hint: &'static str,
    pub local_servers: &'static str,
    pub local_servers_hint: &'static str,
    /// A server whose process has no name.
    pub listening: &'static str,
    pub stop_server: &'static str,
    pub unreachable: &'static str,
    pub details: &'static str,
    pub hide_details: &'static str,
    pub try_heading: &'static str,
    pub try_connection: &'static str,
    pub try_dev_server: &'static str,
    pub try_proxy: &'static str,
    pub reload: &'static str,
    /// What an agent set the page's appearance to, beside its size.
    pub light_page: &'static str,
    pub dark_page: &'static str,
    /// Takes back the size and appearance an agent gave the page.
    pub reset_page: &'static str,
    /// Shows a page of the conversation over the whole window.
    pub page_full_screen: &'static str,
    /// A page that is on its way, for assistive technology.
    pub page_loading: &'static str,
    /// A page of the conversation that did not load.
    pub page_failed: &'static str,
    pub page_again: &'static str,
    pub close: &'static str,
    pub zoom_out: &'static str,
    pub zoom_reset: &'static str,
    pub zoom_in: &'static str,
    /// Over what a page asks, with its site.
    pub allow: &'static str,
    pub deny: &'static str,
    pub open_anyway: &'static str,
    pub kept_until_quit: &'static str,
    pub location: &'static str,
    pub clipboard: &'static str,
    pub camera: &'static str,
    pub microphone: &'static str,
    pub both: &'static str,
    pub expired: &'static str,
    pub wrong_name: &'static str,
    pub certificate_scope: &'static str,
    pub save_certificate_failed: &'static str,
    pub page_asks: &'static str,
    pub accept: &'static str,
    pub dismiss: &'static str,
    /// The system's panel for the files a page asks for did not open.
    pub files_failed: &'static str,
    /// A window or a tab the page asked for did not open.
    pub window_failed: &'static str,
    /// The tab has as many windows of its page as it may.
    pub too_many_windows: &'static str,
    pub unavailable: &'static str,
    pub unavailable_hint: &'static str,
    pub webview2_missing: &'static str,
    pub webview2_install: &'static str,
    refused: &'static str,
    host_not_found: &'static str,
    timed_out: &'static str,
    offline: &'static str,
    connection_lost: &'static str,
    certificate: &'static str,
    too_many_redirects: &'static str,
    file_missing: &'static str,
    page_crashed: &'static str,
    stop_not_found: &'static str,
    stop_shared_group: &'static str,
    stop_unsupported: &'static str,
    stop_signal_failed: &'static str,
    stop_failed: &'static str,
    address_unsupported: &'static str,
    address_files_elsewhere: &'static str,
    address_local_drive: &'static str,
    address_missing: &'static str,
    address_folder: &'static str,
    pub more: &'static str,
    pub clear_cookies: &'static str,
    pub clear_cache: &'static str,
    pub clear_sites_title: &'static str,
    pub clear_sites_body: &'static str,
    pub sites_cleared: &'static str,
    pub cache_cleared: &'static str,
    pub clear_sites_failed: &'static str,
    pub clear_cache_failed: &'static str,
    pub clear_waiting: &'static str,
    pub clear_retry: &'static str,
    pub setting_data: &'static str,
    pub setting_data_help: &'static str,
    pub setting_data_keywords: &'static str,
    pub setting_open_links: &'static str,
    pub setting_open_links_help: &'static str,
    pub setting_open_links_keywords: &'static str,
    pub open_links_in_tern: &'static str,
    pub open_links_in_default_browser: &'static str,
}

impl Text {
    pub fn permission(&self, permission: Permission) -> &'static str {
        match permission {
            Permission::Location => self.location,
            Permission::ReadClipboard => self.clipboard,
            Permission::Camera => self.camera,
            Permission::Microphone => self.microphone,
            Permission::CameraAndMicrophone => self.both,
        }
    }

    pub fn certificate_problem(&self, problem: Problem) -> &'static str {
        match problem {
            Problem::Untrusted => self.certificate,
            Problem::Expired => self.expired,
            Problem::WrongName => self.wrong_name,
        }
    }

    /// Why a page did not load, as a sentence after its host.
    pub fn failure(&self, failure: &Failure) -> String {
        match failure {
            Failure::Refused => self.refused.into(),
            Failure::HostNotFound => self.host_not_found.into(),
            Failure::TimedOut => self.timed_out.into(),
            Failure::Offline => self.offline.into(),
            Failure::ConnectionLost => self.connection_lost.into(),
            Failure::Certificate => self.certificate.into(),
            Failure::TooManyRedirects => self.too_many_redirects.into(),
            Failure::FileMissing => self.file_missing.into(),
            Failure::Crashed => self.page_crashed.into(),
            Failure::Other(description) => description.clone(),
        }
    }

    /// Why a server did not stop. The server's own words name the app it
    /// runs in, so tern says it in its own.
    pub fn stop_failure(&self, failure: &StopFailure) -> String {
        match failure {
            StopFailure::Refused(StopLocalServerError::NotFound) => self.stop_not_found.into(),
            StopFailure::Refused(StopLocalServerError::SharedGroup) => {
                self.stop_shared_group.into()
            }
            StopFailure::Refused(StopLocalServerError::Unsupported) => self.stop_unsupported.into(),
            StopFailure::Refused(StopLocalServerError::SignalFailed) => {
                self.stop_signal_failed.into()
            }
            StopFailure::Failed(reason) => format!("{} {reason}", self.stop_failed),
        }
    }

    /// Why the address bar opened nothing, or nothing to say for an empty
    /// bar.
    pub fn address_error(&self, error: &AddressError) -> Option<String> {
        Some(match error {
            AddressError::Empty => return None,
            AddressError::Unsupported(scheme) if scheme.is_empty() => {
                self.address_unsupported.replace(" ({scheme}:)", "")
            }
            AddressError::Unsupported(scheme) => {
                self.address_unsupported.replace("{scheme}", scheme)
            }
            AddressError::FilesElsewhere => self.address_files_elsewhere.into(),
            AddressError::UnsupportedLocalPath => self.address_local_drive.into(),
            AddressError::Missing(path) => self
                .address_missing
                .replace("{path}", &path.to_string_lossy()),
            AddressError::Folder(path) => self
                .address_folder
                .replace("{path}", &path.to_string_lossy()),
        })
    }
}

static EN: Text = Text {
    browser: "Browser",
    open_link: "Open Link",
    copy_link: "Copy Link Address",
    cut: "Cut",
    copy: "Copy",
    paste: "Paste",
    select_all: "Select All",
    back: "Back",
    forward: "Forward",
    refresh: "Refresh",
    stop: "Stop",
    address: "Search or enter URL",
    open_in_browser: "Open in system browser",
    find_in_page: "Find in page",
    previous_match: "Previous match",
    next_match: "Next match",
    close_find: "Close find",
    no_preview: "No preview yet",
    resetting_certificates: "Clearing certificate exceptions…",
    restart_after_clear: "Site data and saved exceptions were deleted. Restart tern before opening another browser tab so the previous connection cannot be reused.",
    clear_certificates_failed: "Couldn’t finish clearing certificate exceptions",
    reset_storage_failed: "Site data was cleared, but the certificate exceptions could not be deleted. Check the data folder and try again.",
    isolated_pages: by_platform(
        "",
        "",
        "While the exception is active, pages shown in a conversation cannot use HTTPS or WSS on this host.",
    ),
    cannot_restore: "The old page cannot be restored after clearing site data. Open the site again.",
    permission_hint: by_platform(
        "Location requests require macOS 27 or later. WebKit controls clipboard access.",
        "",
        "On Linux, pages with embedded sites cannot request access. Clipboard requests need WebKitGTK 2.42 or later.",
    ),
    no_preview_hint: "Type a URL above, or run a dev script. Local servers this thread starts will show up here automatically.",
    local_servers: "Local servers",
    local_servers_hint: "Select a live local server to open it in this browser tab.",
    listening: "Listening",
    stop_server: "Stop server",
    unreachable: "This site can’t be reached",
    details: "Details",
    hide_details: "Hide details",
    try_heading: "Try:",
    try_connection: "Checking your connection",
    try_dev_server: "Confirming the dev server is running",
    try_proxy: "Checking the proxy and the firewall",
    reload: "Reload",
    light_page: "Light mode",
    dark_page: "Dark mode",
    reset_page: "Reset",
    page_full_screen: "Open full screen",
    page_loading: "Loading page",
    page_failed: "Unable to load the page",
    page_again: "Try again",
    close: "Close",
    zoom_out: "Zoom out",
    zoom_reset: "Reset zoom",
    zoom_in: "Zoom in",
    allow: "Allow",
    deny: "Deny",
    open_anyway: "Open anyway",
    kept_until_quit: "Your choice lasts until you quit tern.",
    location: "Allow this site to use your location?",
    clipboard: "Allow this site to read your clipboard?",
    camera: "Allow this site to use your camera?",
    microphone: "Allow this site to use your microphone?",
    both: "Allow this site to use your camera and microphone?",
    expired: "The certificate has expired",
    wrong_name: "The certificate is for a different site",
    certificate_scope: "Only continue if you trust this site. Until you clear cookies, tern will accept this certificate on every port of this host.",
    save_certificate_failed: "Could not save the certificate exception. Check the data folder and reload.",
    page_asks: "{site} says",
    accept: "OK",
    dismiss: "Cancel",
    files_failed: mac_or(
        "The file picker couldn’t open. Try again.",
        "The file picker couldn’t open. Check that xdg-desktop-portal is installed and running.",
    ),
    window_failed: "The window or tab this page asked for couldn’t open. Try again.",
    too_many_windows: "This page has too many windows open. Close one and try again.",
    unavailable: "Preview isn’t available here yet",
    unavailable_hint: "This platform has no web view tern can show in the panel.",
    webview2_missing: "Install Microsoft Edge WebView2 Runtime and restart tern to use the preview.",
    webview2_install: "Download WebView2 Runtime",
    refused: "Connection refused",
    host_not_found: "DNS address could not be found",
    timed_out: "Connection timed out",
    offline: "No internet connection",
    connection_lost: "Connection was reset",
    certificate: "Certificate is not trusted",
    too_many_redirects: "Too many redirects",
    file_missing: "File not found",
    page_crashed: "The page stopped responding",
    stop_not_found: "This server is no longer running.",
    stop_shared_group: "This server shares a process group with tern, an agent, or a terminal shell, so it can’t be stopped on its own.",
    stop_unsupported: "Stopping servers is not supported on this server’s platform.",
    stop_signal_failed: "The server’s processes could not be signaled.",
    stop_failed: "The server could not be stopped.",
    address_unsupported: "A preview opens only web pages and files ({scheme}:).",
    address_files_elsewhere: mac_or(
        "Files open only when the server runs on this Mac.",
        "Files open only when the server runs on this computer.",
    ),
    address_local_drive: "Enter a file on a local Windows drive.",
    address_missing: "{path} doesn’t exist, or tern can’t read it.",
    address_folder: "{path} is a folder. Enter a file in it.",
    more: "More options",
    clear_cookies: "Clear cookies",
    clear_cache: "Clear cache",
    clear_sites_title: "Clear cookies and site data?",
    clear_sites_body: "This signs you out of websites in all tern browser tabs and removes their stored data and certificate exceptions. Open tabs will reload. Unsaved changes may be lost.",
    sites_cleared: "Cleared cookies, site data and certificate exceptions.",
    cache_cleared: "Cleared the browser cache.",
    clear_sites_failed: "Couldn’t clear cookies and site data",
    clear_cache_failed: "Couldn’t clear the browser cache",
    clear_waiting: "The browser hasn’t finished yet. If it doesn’t respond, restart tern and try again.",
    clear_retry: "Restart tern and try again.",
    setting_data: "Browser data",
    setting_data_help: "Clearing cookies removes site data and certificate exceptions from all tabs. Clearing the cache preserves both.",
    setting_data_keywords: "clear cookies cache certificates sign out storage localStorage IndexedDB service workers",
    setting_open_links: "Open links",
    setting_open_links_help: "Where web links open in conversations and on the Issues and Pull Requests pages. In tern, they open in a browser tab in the panel. Shift-click a link to open just that link the other way.",
    setting_open_links_keywords: "web url http https link browser default preview panel tab shift",
    open_links_in_tern: "In tern",
    open_links_in_default_browser: "In Default Browser",
};

static KO: Text = Text {
    browser: "브라우저",
    open_link: "링크 열기",
    copy_link: "링크 주소 복사",
    cut: "잘라내기",
    copy: "복사",
    paste: "붙여넣기",
    select_all: "모두 선택",
    back: "뒤로",
    forward: "앞으로",
    refresh: "새로고침",
    stop: "중지",
    address: "검색어 또는 URL 입력",
    open_in_browser: "기본 브라우저에서 열기",
    find_in_page: "페이지에서 찾기",
    previous_match: "이전 결과",
    next_match: "다음 결과",
    close_find: "찾기 닫기",
    no_preview: "아직 미리보기가 없어요",
    resetting_certificates: "인증서 예외를 지우는 중이에요…",
    restart_after_clear: "사이트 데이터와 저장된 인증서 예외를 지웠어요. 이전 연결을 다시 사용하지 않도록 tern을 재시작한 후 브라우저 탭을 여세요.",
    clear_certificates_failed: "인증서 예외 초기화를 끝내지 못했어요",
    reset_storage_failed: "사이트 데이터를 지웠지만 인증서 예외는 지우지 못했어요. 데이터 폴더를 확인하고 다시 시도하세요.",
    isolated_pages: by_platform(
        "",
        "",
        "예외가 적용되는 동안 대화에 표시되는 페이지는 이 호스트의 HTTPS와 WSS를 사용할 수 없어요.",
    ),
    cannot_restore: "사이트 데이터를 지워서 이전 페이지를 복원할 수 없어요. 사이트를 다시 여세요.",
    permission_hint: by_platform(
        "위치 요청은 macOS 27 이상에서 지원해요. 클립보드 접근은 WebKit이 관리해요.",
        "",
        "Linux에서는 다른 사이트를 포함한 페이지의 권한 요청을 차단해요. 클립보드 요청은 WebKitGTK 2.42 이상에서 지원해요.",
    ),
    no_preview_hint: "위에 URL을 입력하거나 개발 스크립트를 실행하세요. 이 스레드가 시작한 로컬 서버가 여기에 자동으로 나타나요.",
    local_servers: "로컬 서버",
    local_servers_hint: "실행 중인 로컬 서버를 선택하면 이 브라우저 탭에서 열려요.",
    listening: "대기 중",
    stop_server: "서버 중지",
    unreachable: "사이트에 연결할 수 없어요",
    details: "자세히",
    hide_details: "간단히",
    try_heading: "확인해 보세요:",
    try_connection: "인터넷 연결",
    try_dev_server: "개발 서버가 실행 중인지",
    try_proxy: "프록시와 방화벽 설정",
    reload: "새로고침",
    light_page: "라이트 모드",
    dark_page: "다크 모드",
    reset_page: "원래대로",
    page_full_screen: "전체 화면으로 보기",
    page_loading: "페이지를 불러오는 중",
    page_failed: "페이지를 불러오지 못했어요",
    page_again: "다시 시도",
    close: "닫기",
    zoom_out: "축소",
    zoom_reset: "원래 크기로",
    zoom_in: "확대",
    allow: "허용",
    deny: "거부",
    open_anyway: "그래도 열기",
    kept_until_quit: "tern을 종료할 때까지 이 선택을 기억해요.",
    location: "이 사이트에서 내 위치를 사용하도록 허용할까요?",
    clipboard: "이 사이트에서 클립보드를 읽도록 허용할까요?",
    camera: "이 사이트에서 카메라를 사용하도록 허용할까요?",
    microphone: "이 사이트에서 마이크를 사용하도록 허용할까요?",
    both: "이 사이트에서 카메라와 마이크를 사용하도록 허용할까요?",
    expired: "인증서가 만료됐어요",
    wrong_name: "다른 사이트의 인증서예요",
    certificate_scope: "신뢰하는 사이트일 때만 여세요. 쿠키를 지울 때까지 이 호스트의 모든 포트에서 이 인증서를 허용해요.",
    save_certificate_failed: "인증서 예외를 저장하지 못했어요. 데이터 폴더를 확인하고 새로고침하세요.",
    page_asks: "{site} 내용:",
    accept: "확인",
    dismiss: "취소",
    files_failed: mac_or(
        "파일 선택 창을 열지 못했어요. 다시 시도하세요.",
        "파일 선택 창을 열지 못했어요. xdg-desktop-portal이 설치되어 실행 중인지 확인하세요.",
    ),
    window_failed: "이 페이지가 요청한 창이나 탭을 열지 못했어요. 다시 시도하세요.",
    too_many_windows: "이 페이지가 연 창이 너무 많아요. 창을 닫고 다시 시도하세요.",
    unavailable: "여기서는 아직 미리보기를 쓸 수 없어요",
    unavailable_hint: "이 플랫폼에는 패널에 띄울 수 있는 웹 뷰가 없어요.",
    webview2_missing: "미리보기를 사용하려면 Microsoft Edge WebView2 런타임을 설치하고 tern을 다시 시작하세요.",
    webview2_install: "WebView2 런타임 다운로드",
    refused: "연결이 거부됐어요",
    host_not_found: "DNS 주소를 찾을 수 없어요",
    timed_out: "연결 시간이 초과됐어요",
    offline: "인터넷에 연결되어 있지 않아요",
    connection_lost: "연결이 끊어졌어요",
    certificate: "인증서를 신뢰할 수 없어요",
    too_many_redirects: "리디렉션이 너무 많아요",
    file_missing: "파일을 찾을 수 없어요",
    page_crashed: "페이지가 응답하지 않아요",
    stop_not_found: "이 서버는 이미 종료됐어요.",
    stop_shared_group: "이 서버는 tern, 에이전트 또는 터미널 셸과 프로세스 그룹을 함께 써서 따로 중지할 수 없어요.",
    stop_unsupported: "이 서버의 플랫폼에서는 서버를 중지할 수 없어요.",
    stop_signal_failed: "서버 프로세스에 신호를 보내지 못했어요.",
    stop_failed: "서버를 중지하지 못했어요.",
    address_unsupported: "미리보기는 웹 페이지와 파일만 열 수 있어요 ({scheme}:).",
    address_files_elsewhere: mac_or(
        "파일은 서버가 이 Mac에서 실행될 때만 열 수 있어요.",
        "파일은 서버가 이 컴퓨터에서 실행될 때만 열 수 있어요.",
    ),
    address_local_drive: "Windows 로컬 드라이브의 파일 경로를 입력하세요.",
    address_missing: "{path} 파일이 없거나 tern이 읽을 수 없어요.",
    address_folder: "{path} 경로는 폴더예요. 폴더 안의 파일을 입력하세요.",
    more: "더보기",
    clear_cookies: "쿠키 지우기",
    clear_cache: "캐시 지우기",
    clear_sites_title: "쿠키와 사이트 데이터를 지울까요?",
    clear_sites_body: "모든 브라우저 탭에서 로그아웃되고 사이트가 저장한 데이터와 인증서 예외가 지워져요. 열린 탭을 모두 새로고침하므로 저장하지 않은 내용은 사라질 수 있어요.",
    sites_cleared: "쿠키와 사이트 데이터, 인증서 예외를 지웠어요.",
    cache_cleared: "브라우저 캐시를 지웠어요.",
    clear_sites_failed: "쿠키와 사이트 데이터를 지우지 못했어요",
    clear_cache_failed: "브라우저 캐시를 지우지 못했어요",
    clear_waiting: "브라우저가 아직 처리를 끝내지 못했어요. 계속 응답이 없으면 tern을 다시 시작하고 다시 시도하세요.",
    clear_retry: "tern을 다시 시작한 뒤 다시 시도하세요.",
    setting_data: "브라우저 데이터",
    setting_data_help: "쿠키를 지우면 모든 브라우저 탭의 사이트 데이터와 인증서 예외가 지워져요. 캐시만 지우면 둘 다 유지돼요.",
    setting_data_keywords: "쿠키 지우기 캐시 지우기 인증서 로그아웃 저장소 cookies cache localStorage IndexedDB 서비스 워커",
    setting_open_links: "링크 열기",
    setting_open_links_help: "대화와 이슈, 풀 리퀘스트 페이지에서 웹 링크를 어디에 열지 정해요. tern에서 열면 패널의 브라우저 탭에 열려요. Shift 키를 누른 채 링크를 클릭하면 그 링크만 반대쪽에서 열려요.",
    setting_open_links_keywords: "웹 URL 주소 링크 브라우저 기본 브라우저 미리 보기 패널 탭 web url link browser shift",
    open_links_in_tern: "tern에서",
    open_links_in_default_browser: "기본 브라우저에서",
};

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_file_elsewhere_is_told_from_this_computer() {
        for (locale, computer) in [
            (Locale::English, mac_or("this Mac", "this computer")),
            (Locale::Korean, mac_or("이 Mac", "이 컴퓨터")),
        ] {
            assert!(text(locale).address_files_elsewhere.contains(computer));
        }
    }
}
